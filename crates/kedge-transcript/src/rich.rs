//! Text with styles and links, as it's shown.
//!
//! It also knows what was written for each piece of it. So a selection can be copied as the
//! Markdown or the code that it came from, also if it starts or ends in the middle.

use std::ops::Range;

use kedge_highlight::{Kind, Span};

use crate::link::{self, Link, Target};

/// Columns between the stops for tabs in code.
const TAB: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub struck: bool,
    /// Code in a sentence.
    pub code: bool,
    pub link: bool,
    /// Nobody has written this. Kedge says it, for example where a link really leads.
    pub added: bool,
    /// What it is in its programming language.
    pub kind: Option<Kind>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rich {
    text: String,
    /// In order. What has no style isn't in here.
    styles: Vec<(Range<usize>, Style)>,
    links: Vec<Link>,
    source: String,
    /// In order, and without gaps in what's shown.
    pieces: Vec<Piece>,
    /// Outer ones come before the ones inside them.
    marks: Vec<Marks>,
}

/// Which text stands for which source. If both have the same length, they're the same.
#[derive(Clone, Debug, PartialEq)]
struct Piece {
    shown: Range<usize>,
    source: Range<usize>,
}

/// What surrounds a part of the text in its source, such as `**`.
#[derive(Clone, Debug, PartialEq)]
struct Marks {
    shown: Range<usize>,
    before: Range<usize>,
    after: Range<usize>,
}

impl Rich {
    /// Text that's shown as it is, except for tabs. Addresses in it become links.
    pub fn literal(text: &str) -> Self {
        Self::code(text, &[])
    }

    /// Code, or whatever else a program has written. `spans` are places in `text`.
    pub fn code(text: &str, spans: &[Span]) -> Self {
        let mut rich = Self {
            source: text.to_owned(),
            ..Self::default()
        };
        rich.show_all();
        for span in spans {
            let style = Style {
                kind: Some(span.kind),
                ..Style::default()
            };
            rich.styles.push((rich.shown(&span.range), style));
        }
        rich.find_addresses();
        rich
    }

    /// A sentence that Kedge has written, with code between backticks. Everything else is shown
    /// as it is.
    pub fn sentence(text: &str) -> Self {
        let mut writer = Writer::default();
        let mut marks = text.match_indices('`').map(|(at, _)| at);
        let mut at = 0;
        while let (Some(start), Some(end)) = (marks.next(), marks.next()) {
            writer.show(&text[at..start], at..start);
            writer.open(start..start + 1, |style| style.code = true);
            writer.show(&text[start + 1..end], start + 1..end);
            writer.close(end..end + 1);
            at = end + 1;
        }
        writer.show(&text[at..], at..text.len());
        writer.finish(text, 0..text.len())
    }

    /// A text that's a link as a whole.
    pub fn linked(text: &str, target: Target) -> Self {
        let mut rich = Self::literal(text);
        let shown = 0..rich.text.len();
        rich.restyle(shown.clone(), |style| style.link = true);
        rich.links = vec![Link {
            shown,
            target,
            title: String::new(),
        }];
        rich
    }

    /// Where a part of the source is shown.
    pub fn shown(&self, source: &Range<usize>) -> Range<usize> {
        let place = |at: usize| {
            let piece = self.pieces.partition_point(|piece| piece.source.end < at);
            let piece = self.pieces.get(piece);
            piece.map_or(self.text.len(), |piece| piece.shown_at(at))
        };
        place(source.start)..place(source.end)
    }

    /// Shows the source, with spaces instead of tabs.
    fn show_all(&mut self) {
        if !self.source.contains('\t') {
            self.text.clone_from(&self.source);
            if !self.source.is_empty() {
                self.pieces.push(Piece {
                    shown: 0..self.text.len(),
                    source: 0..self.source.len(),
                });
            }
            return;
        }
        let (mut at, mut column) = (0, 0);
        for part in self.source.split_inclusive('\t') {
            let (text, has_tab) = match part.strip_suffix('\t') {
                Some(text) => (text, true),
                None => (part, false),
            };
            column = match text.rsplit_once('\n') {
                Some((_, last)) => last.chars().count(),
                None => column + text.chars().count(),
            };
            let tab = if has_tab { TAB - column % TAB } else { 0 };
            for (length, shown) in [
                (text.len(), text),
                (part.len() - text.len(), &"    "[..tab]),
            ] {
                if length > 0 {
                    let start = self.text.len();
                    self.text.push_str(shown);
                    self.pieces.push(Piece {
                        shown: start..self.text.len(),
                        source: at..at + length,
                    });
                    at += length;
                }
            }
            column += tab;
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// In order, and they don't overlap. Everything else is ordinary text.
    pub fn styles(&self) -> &[(Range<usize>, Style)] {
        &self.styles
    }

    /// In order.
    pub fn links(&self) -> &[Link] {
        &self.links
    }

    pub fn link_at(&self, at: usize) -> Option<&Link> {
        self.links.iter().find(|link| link.shown.contains(&at))
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The style of the text at this place.
    pub fn style_at(&self, at: usize) -> Style {
        let index = self.styles.partition_point(|(range, _)| range.end <= at);
        match self.styles.get(index) {
            Some((range, style)) if range.contains(&at) => *style,
            _ => Style::default(),
        }
    }

    /// Whether all of this has the same meaning, so that it can be copied without any marks.
    fn is_uniform(&self, range: &Range<usize>) -> bool {
        self.marks.iter().all(|marks| {
            let is_outside = marks.shown.end <= range.start || range.end <= marks.shown.start;
            let is_around = marks.shown.start <= range.start && range.end <= marks.shown.end;
            is_outside || is_around
        })
    }

    /// What comes before the text in the source, such as the mark of a list item.
    pub fn lead(&self) -> &str {
        let text = self.pieces.first().map_or(0, |piece| piece.source.start);
        let marks = self.marks.first().filter(|marks| marks.shown.start == 0);
        let start = marks.map_or(text, |marks| marks.before.start.min(text));
        &self.source[..start]
    }

    /// What this part of the text is worth on its own: just its text, or Markdown if there's
    /// something in it that text can't express.
    pub fn copy(&self, range: Range<usize>) -> String {
        if self.is_uniform(&range) {
            self.plain(range)
        } else {
            self.markdown(range)
        }
    }

    /// The text, without anything that Kedge has added.
    pub fn plain(&self, range: Range<usize>) -> String {
        let pieces = self
            .pieces_in(&range)
            .filter(|(piece, _)| !piece.source.is_empty());
        pieces.map(|(_, part)| &self.text[part]).collect()
    }

    /// What was written for this part of the text, without marks.
    pub fn written(&self, range: Range<usize>) -> String {
        let mut written = String::new();
        for (piece, part) in self.pieces_in(&range) {
            written.push_str(&self.source[piece.source_of(&part)]);
        }
        written
    }

    /// The Markdown that shows this part of the text.
    pub fn markdown(&self, range: Range<usize>) -> String {
        let mut markdown = String::new();
        let mut open: Vec<&Marks> = Vec::new();
        let mut next = self.marks.iter().peekable();
        for (piece, part) in self.pieces_in(&range) {
            if piece.source.is_empty() {
                continue;
            }
            while let Some(marks) = open.pop_if(|marks| marks.shown.end <= part.start) {
                self.close(marks, &mut markdown);
            }
            let written = &self.source[piece.source_of(&part)];
            let text = written.trim_start_matches(' ');
            markdown.push_str(&written[..written.len() - text.len()]);
            while let Some(marks) = next.next_if(|marks| marks.shown.start <= part.start) {
                if part.start < marks.shown.end {
                    markdown.push_str(&self.source[marks.before.clone()]);
                    open.push(marks);
                }
            }
            markdown.push_str(text);
        }
        while let Some(marks) = open.pop() {
            self.close(marks, &mut markdown);
        }
        markdown
    }

    fn close(&self, marks: &Marks, markdown: &mut String) {
        // Marks don't count after a space.
        let end = markdown.trim_end_matches(' ').len();
        markdown.insert_str(end, &self.source[marks.after.clone()]);
    }

    /// All pieces that this touches, each with the part of the text that it touches.
    fn pieces_in(&self, range: &Range<usize>) -> impl Iterator<Item = (&Piece, Range<usize>)> {
        let Range { start, end } = *range;
        let first = self
            .pieces
            .partition_point(|piece| piece.shown.end <= start);
        let pieces = self.pieces[first..].iter();
        pieces
            .take_while(move |piece| piece.shown.start < end)
            .map(move |piece| {
                let part = piece.shown.start.max(start)..piece.shown.end.min(end);
                (piece, part)
            })
    }

    /// Makes links of all addresses that aren't in one already.
    fn find_addresses(&mut self) {
        for range in link::addresses(&self.text) {
            let is_free =
                |link: &Link| link.shown.end <= range.start || range.end <= link.shown.start;
            let target = link::target(&self.text[range.clone()]);
            let (Some(target), true) = (target, self.links.iter().all(is_free)) else {
                continue;
            };
            self.restyle(range.clone(), |style| style.link = true);
            self.links.push(Link {
                shown: range,
                target,
                title: String::new(),
            });
        }
    }

    /// Changes the style of a part of the text.
    fn restyle(&mut self, range: Range<usize>, change: impl Fn(&mut Style)) {
        let changed = |mut style: Style| {
            change(&mut style);
            style
        };
        let old = std::mem::take(&mut self.styles);
        let mut add = |range: Range<usize>, style: Style| {
            if range.start < range.end && style != Style::default() {
                self.styles.push((range, style));
            }
        };
        // Up to here, the range is done.
        let mut done = range.start;
        for (it, style) in old {
            add(it.start..it.end.min(range.start), style);
            if it.end > range.start {
                add(done..it.start.min(range.end), changed(Style::default()));
                add(done.max(it.start)..it.end.min(range.end), changed(style));
                done = done.max(it.end.min(range.end));
            }
            add(it.start.max(range.end)..it.end, style);
        }
        add(done..range.end, changed(Style::default()));
    }
}

impl Piece {
    fn is_same(&self) -> bool {
        self.shown.len() == self.source.len()
    }

    /// Where a place in the source is shown.
    fn shown_at(&self, source: usize) -> usize {
        if self.is_same() {
            self.shown.start + source.clamp(self.source.start, self.source.end) - self.source.start
        } else if source <= self.source.start {
            self.shown.start
        } else {
            self.shown.end
        }
    }

    /// The source of a part of this. A character that stands for several others can't be divided.
    fn source_of(&self, part: &Range<usize>) -> Range<usize> {
        if self.is_same() {
            let start = self.source.start;
            start + part.start - self.shown.start..start + part.end - self.shown.start
        } else {
            self.source.clone()
        }
    }
}

/// Puts a text together, piece by piece. All places in the source are places in a larger text.
#[derive(Default)]
pub struct Writer {
    rich: Rich,
    style: Style,
    /// Marks that aren't closed yet: their number, and the style before them.
    open: Vec<(usize, Style)>,
}

impl Writer {
    /// Where the next text will be shown.
    pub fn end(&self) -> usize {
        self.rich.text.len()
    }

    /// Shows a text that's written like this in the source.
    pub fn show(&mut self, text: &str, source: Range<usize>) {
        self.show_as(text, source, self.style);
    }

    fn show_as(&mut self, text: &str, source: Range<usize>, style: Style) {
        if text.is_empty() {
            return;
        }
        let start = self.end();
        if text.contains('\t') {
            self.rich.text.push_str(&text.replace('\t', " "));
        } else {
            self.rich.text.push_str(text);
        }
        let shown = start..self.end();
        if style != Style::default() {
            match self.rich.styles.last_mut() {
                Some((last, same)) if last.end == start && *same == style => last.end = shown.end,
                _ => self.rich.styles.push((shown.clone(), style)),
            }
        }
        self.rich.pieces.push(Piece { shown, source });
    }

    /// Shows something that nobody has written.
    pub fn add(&mut self, text: &str) {
        let end = self.rich.pieces.last().map_or(0, |piece| piece.source.end);
        let style = Style {
            added: true,
            ..self.style
        };
        self.show_as(text, end..end, style);
    }

    /// From here on, the text has another style. In the source, it starts with these marks.
    pub fn open(&mut self, marks: Range<usize>, change: impl FnOnce(&mut Style)) {
        let at = self.end();
        self.open.push((self.rich.marks.len(), self.style));
        self.rich.marks.push(Marks {
            shown: at..at,
            before: marks,
            after: 0..0,
        });
        change(&mut self.style);
    }

    /// Ends what was opened last. Returns the text in it.
    pub fn close(&mut self, marks: Range<usize>) -> Range<usize> {
        let end = self.end();
        let Some((index, style)) = self.open.pop() else {
            return end..end;
        };
        self.style = style;
        let it = &mut self.rich.marks[index];
        it.shown.end = end;
        it.after = marks;
        it.shown.clone()
    }

    pub fn link(&mut self, link: Link) {
        self.rich.links.push(link);
    }

    pub fn text(&self, range: Range<usize>) -> &str {
        &self.rich.text[range]
    }

    /// `text` is the larger text, and `range` is the part of it that this stands for.
    pub fn finish(mut self, text: &str, range: Range<usize>) -> Rich {
        let rich = &mut self.rich;
        rich.source = text[range.clone()].to_owned();
        let place = |at: usize| at.clamp(range.start, range.end) - range.start;
        for piece in &mut rich.pieces {
            piece.source = place(piece.source.start)..place(piece.source.end);
        }
        for marks in &mut rich.marks {
            marks.before = place(marks.before.start)..place(marks.before.end);
            marks.after = place(marks.after.start)..place(marks.after.end);
        }
        let end = rich.text.trim_end().len();
        rich.cut(end);
        rich.find_addresses();
        rich.links.sort_by_key(|link| link.shown.start);
        self.rich
    }
}

impl Rich {
    /// Shows nothing after this place.
    fn cut(&mut self, end: usize) {
        self.text.truncate(end);
        self.styles.retain_mut(|(range, _)| {
            range.end = range.end.min(end);
            range.start < range.end
        });
        self.pieces.retain_mut(|piece| {
            if piece.shown.end > end && piece.shown.start < end {
                piece.source = piece.source_of(&(piece.shown.start..end));
            }
            piece.shown.end = piece.shown.end.min(end);
            piece.shown.start < end
        });
        for marks in &mut self.marks {
            marks.shown.end = marks.shown.end.min(end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_become_spaces_but_are_copied_as_tabs() {
        let rich = Rich::literal("\ta\tb\nxyz\tü\t\tc");
        assert_eq!(rich.text(), "    a   b\nxyz ü       c");
        assert_eq!(rich.written(0..rich.text().len()), rich.source());
        // Half a tab is a tab.
        assert_eq!(rich.written(2..6), "\ta\t");
        assert_eq!(rich.written(4..5), "a");
    }

    #[test]
    fn code_keeps_its_colours_behind_tabs() {
        let span = |range, kind| Span { range, kind };
        let source = "\tif a {\n\t\treturn 1\n";
        let spans = [
            span(1..3, Kind::Keyword),
            span(10..16, Kind::Keyword),
            span(17..18, Kind::Number),
        ];
        let rich = Rich::code(source, &spans);
        let shown: Vec<&str> = rich
            .styles()
            .iter()
            .map(|(range, _)| &rich.text()[range.clone()])
            .collect();
        assert_eq!(shown, ["if", "return", "1"]);
        assert_eq!(rich.style_at(4).kind, Some(Kind::Keyword));
        assert_eq!(rich.style_at(6), Style::default());
    }

    #[test]
    fn styles_can_change_in_the_middle() {
        let mut rich = Rich::literal("0123456789");
        rich.restyle(2..8, |style| style.bold = true);
        rich.restyle(4..6, |style| style.italic = true);
        rich.restyle(0..3, |style| style.code = true);
        rich.restyle(7..10, |style| style.link = true);
        let shown: Vec<String> = rich
            .styles()
            .iter()
            .map(|(range, style)| {
                let marks = [
                    (style.bold, 'b'),
                    (style.italic, 'i'),
                    (style.code, 'c'),
                    (style.link, 'l'),
                ];
                let marks: String = marks.iter().filter(|it| it.0).map(|it| it.1).collect();
                format!("{}{marks}", &rich.text()[range.clone()])
            })
            .collect();
        assert_eq!(shown, ["01c", "2bc", "3b", "45bi", "6b", "7bl", "89l"]);
    }

    #[test]
    fn sentences_can_have_code() {
        let rich = Rich::sentence("`git push` is *final*, and so is `x");
        assert_eq!(rich.text(), "git push is *final*, and so is `x");
        assert!(rich.style_at(0).code && !rich.style_at(9).code);
        assert_eq!(rich.markdown(4..11), "`push` is");
        assert_eq!(Rich::sentence("a``b").text(), "ab");
    }

    #[test]
    fn addresses_in_outputs_are_links() {
        let rich = Rich::literal("Listening on http://localhost:3000/a.");
        assert_eq!(rich.links().len(), 1);
        assert_eq!(
            &rich.text()[rich.links()[0].shown.clone()],
            "http://localhost:3000/a"
        );
        assert!(rich.link_at(20).is_some() && rich.link_at(2).is_none());
    }
}
