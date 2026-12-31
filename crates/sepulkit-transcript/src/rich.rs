//! Text with styles and links, as it's shown.
//!
//! It also knows what was written for each piece of it. So a selection can be copied as the
//! Markdown or the code that it came from, also if it starts or ends in the middle.

use std::ops::Range;

use sepulkit_highlight::{Kind, Span};

use crate::{
    link::{self, Link, Target},
    sentence::{self, Part},
};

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
    /// Nobody has written this. Sepulkit says it, for example where a link really leads.
    pub added: bool,
    /// The other way round: Sepulkit says the rest, and somebody else this.
    pub quoted: bool,
    /// It's only there to give something else a style, such as `**`.
    pub quiet: bool,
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

    /// A line that somebody can click as a whole. So there are no links in it.
    pub fn title(text: &str) -> Self {
        let mut rich = Self {
            source: text.to_owned(),
            ..Self::default()
        };
        rich.show_all();
        rich
    }

    /// Code, or whatever else a program has written. `spans` are places in `text`.
    pub fn code(text: &str, spans: &[Span]) -> Self {
        let mut rich = Self::title(text);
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

    /// A sentence that Sepulkit has written, with code between backticks, and with the words of others
    /// between quotation marks. Everything else is shown as it is.
    pub fn sentence(text: &str) -> Self {
        Self::of_parts(text, sentence::parts(text))
    }

    /// The same for a text whose parts are known.
    pub fn of_parts(text: &str, parts: Vec<(Part, Range<usize>)>) -> Self {
        let mut writer = Writer::default();
        for (part, Range { start, end }) in parts {
            match part {
                Part::Plain => writer.show(&text[start..end], start..end),
                Part::Code => {
                    writer.open(start..start + 1, |style| style.code = true);
                    writer.show(&text[start + 1..end - 1], start + 1..end - 1);
                    writer.close(end - 1..end);
                }
                // Its marks are a part of it.
                Part::Quote => {
                    writer.open(start..start, |style| style.quoted = true);
                    writer.show(&text[start..end], start..end);
                    writer.close(end..end);
                }
            }
        }
        writer.finish(text, 0..text.len())
    }

    /// If the styles say what everything is in Markdown, this gives it the looks that it stands
    /// for. The marks stay, but become quiet.
    pub fn format(&mut self) {
        for (range, style) in std::mem::take(&mut self.styles) {
            let text = &self.text[range.clone()];
            let mut inside = Style {
                kind: None,
                ..style
            };
            let marks: &[char] = match style.kind {
                Some(Kind::Strong) => &['*', '_'],
                Some(Kind::Emphasis) => &['*', '_'],
                Some(Kind::Heading) => &['#'],
                Some(Kind::Code) => &['`'],
                _ => &[],
            };
            match style.kind {
                Some(Kind::Strong | Kind::Heading) => inside.bold = true,
                Some(Kind::Emphasis) => inside.italic = true,
                Some(Kind::Code) => inside.code = true,
                // Of a list or a quote.
                Some(Kind::Attribute) => inside.quiet = true,
                _ => {}
            }
            // Code has a colour behind it, together with its marks.
            let quiet = Style {
                quiet: true,
                code: style.kind == Some(Kind::Code),
                ..Style::default()
            };
            let start = range.end - text.trim_start_matches(marks).len();
            let end = range.start + text.trim_end_matches(marks).len();
            let end = end.max(start);
            for (part, style) in [
                (range.start..start, quiet),
                (start..end, inside),
                (end..range.end, quiet),
            ] {
                if !part.is_empty() && style != Style::default() {
                    self.styles.push((part, style));
                }
            }
        }
    }

    /// Gives a part of the text no other style than this.
    pub fn make_quiet(&mut self, range: Range<usize>) {
        self.restyle(std::slice::from_ref(&range), |style| {
            *style = Style {
                quiet: true,
                ..Style::default()
            }
        });
    }

    /// A text that's a link as a whole.
    pub fn linked(text: &str, target: Target) -> Self {
        let mut rich = Self::title(text);
        let shown = 0..rich.text.len();
        rich.restyle(std::slice::from_ref(&shown), |style| style.link = true);
        rich.links = vec![Link {
            shown,
            target,
            title: String::new(),
        }];
        rich
    }

    /// Where a part of the source is shown.
    pub fn shown(&self, source: &Range<usize>) -> Range<usize> {
        self.shown_at(source.start)..self.shown_at(source.end)
    }

    fn shown_at(&self, source: usize) -> usize {
        let piece = self
            .pieces
            .partition_point(|piece| piece.source.end < source);
        let piece = self.pieces.get(piece);
        piece.map_or(self.text.len(), |piece| piece.shown_at(source))
    }

    /// Where a place in an older version of this text is now. `None` if what was written before it
    /// isn't the same any more. `is_end` says that it belongs to what's before it. That makes a
    /// difference if there are marks at this place, which aren't shown.
    pub fn moved(&self, old: &Self, at: usize, is_end: bool) -> Option<usize> {
        let piece = old.pieces.partition_point(|piece| match is_end {
            true => piece.shown.end < at,
            false => piece.shown.end <= at,
        });
        let source = match old.pieces.get(piece) {
            None => old.pieces.last().map_or(0, |piece| piece.source.end),
            Some(piece) if at <= piece.shown.start => piece.source.start,
            Some(piece) if is_end => piece.source_of(&(piece.shown.start..at)).end,
            Some(piece) => piece.source_of(&(at..piece.shown.end)).start,
        };
        let is_same = self.source.as_bytes().get(..source) == old.source.as_bytes().get(..source);
        is_same.then(|| self.shown_at(source))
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
        // What Sepulkit has added has no source.
        let mut pieces = self.pieces.iter();
        let text = pieces.find(|piece| !piece.source.is_empty());
        let text = text.map(|piece| piece.source.start);
        let marks = self.marks.first().filter(|marks| marks.shown.start == 0);
        let marks = marks.map(|marks| marks.before.start);
        let start = text.into_iter().chain(marks).min();
        &self.source[..start.unwrap_or_default()]
    }

    /// What comes after the text in the source, if this is a part of a longer one.
    pub fn tail(&self) -> &str {
        let end = self.pieces.last().map_or(0, |piece| piece.source.end);
        &self.source[end..]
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

    /// The text, without anything that Sepulkit has added.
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
        let first = self.first_piece(range.start);
        let before = first.checked_sub(1).map(|index| &self.pieces[index]);
        // Up to here, the source belongs to pieces that come before.
        let mut done = before.map_or(0, |piece| piece.source.end);
        for (piece, part) in self.pieces_in(&range) {
            let marks = self.source.get(done..piece.source.start);
            // Without its backslash, a character could be a mark.
            let is_escaped =
                marks.is_some_and(|marks| marks.ends_with('\\')) && part.start == piece.shown.start;
            done = piece.source.end;
            while let Some(marks) = open.pop_if(|marks| marks.shown.end <= part.start) {
                self.close(marks, &mut markdown);
            }
            // It's empty for what Sepulkit has added, but its marks count, as in `[](address)`.
            let written = &self.source[piece.source_of(&part)];
            let mut text = written;
            while let Some(marks) = next.next_if(|marks| marks.shown.start <= part.start) {
                if part.start < marks.shown.end {
                    // Marks don't count before a space, but in code, that belongs to it.
                    if !self.is_code(marks) {
                        let rest = text.trim_start_matches(' ');
                        markdown.push_str(&text[..text.len() - rest.len()]);
                        text = rest;
                    }
                    markdown.push_str(&self.source[marks.before.clone()]);
                    open.push(marks);
                }
            }
            if is_escaped {
                markdown.push('\\');
            }
            markdown.push_str(text);
        }
        while let Some(marks) = open.pop() {
            self.close(marks, &mut markdown);
        }
        markdown
    }

    fn close(&self, marks: &Marks, markdown: &mut String) {
        // Marks don't count after a space, either.
        let end = match self.is_code(marks) {
            true => markdown.len(),
            false => markdown.trim_end_matches(' ').len(),
        };
        markdown.insert_str(end, &self.source[marks.after.clone()]);
    }

    fn is_code(&self, marks: &Marks) -> bool {
        self.source[marks.before.clone()].starts_with('`')
    }

    /// The number of the piece with this place in the text.
    fn first_piece(&self, at: usize) -> usize {
        self.pieces.partition_point(|piece| piece.shown.end <= at)
    }

    /// All pieces that this touches, each with the part of the text that it touches.
    fn pieces_in(&self, range: &Range<usize>) -> impl Iterator<Item = (&Piece, Range<usize>)> {
        let Range { start, end } = *range;
        let pieces = self.pieces[self.first_piece(start)..].iter();
        pieces
            .take_while(move |piece| piece.shown.start < end)
            .map(move |piece| {
                let part = piece.shown.start.max(start)..piece.shown.end.min(end);
                (piece, part)
            })
    }

    /// Makes links of all addresses that aren't in one already.
    fn find_addresses(&mut self) {
        self.links.sort_by_key(|link| link.shown.start);
        let mut others = self.links.iter().map(|link| link.shown.clone()).peekable();
        let mut found = link::addresses(&self.text);
        found.retain(|(range, _)| {
            while others.next_if(|other| other.end <= range.start).is_some() {}
            others.peek().is_none_or(|other| range.end <= other.start)
        });
        if found.is_empty() {
            return;
        }
        let ranges: Vec<Range<usize>> = found.iter().map(|(range, _)| range.clone()).collect();
        self.restyle(&ranges, |style| style.link = true);
        self.links
            .extend(found.into_iter().map(|(shown, target)| Link {
                shown,
                target,
                title: String::new(),
            }));
        self.links.sort_by_key(|link| link.shown.start);
    }

    /// Changes the style of some parts of the text. They're in order and don't overlap.
    fn restyle(&mut self, ranges: &[Range<usize>], change: impl Fn(&mut Style)) {
        let changed = |mut style: Style| {
            change(&mut style);
            style
        };
        let plain = changed(Style::default());
        let old = std::mem::take(&mut self.styles);
        let mut add = |range: Range<usize>, style: Style| {
            if range.start < range.end && style != Style::default() {
                self.styles.push((range, style));
            }
        };
        let mut ranges = ranges.iter().cloned().peekable();
        for (it, style) in old {
            // Up to here, the text of this style is done.
            let mut done = it.start;
            while let Some(range) = ranges.peek_mut()
                && range.start < it.end
            {
                add(range.start..range.end.min(it.start), plain);
                let start = range.start.max(it.start);
                let end = range.end.clamp(start, it.end);
                add(done..start, style);
                add(start..end, changed(style));
                done = end;
                if range.end > it.end {
                    range.start = it.end;
                    break;
                }
                ranges.next();
            }
            add(done..it.end, style);
        }
        for range in ranges {
            add(range, plain);
        }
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
        self.rich
    }
}

impl Rich {
    /// Divides a text at about this place, and returns the second part. What's marked across it
    /// keeps its style, but loses its marks. This only takes time for the second part.
    pub fn split_off(&mut self, at: usize) -> Self {
        let first = self.first_piece(at);
        let (at, source) = match self.pieces.get(first) {
            Some(piece) if piece.is_same() && piece.shown.start < at => {
                (at, piece.source.start + at - piece.shown.start)
            }
            // A character that stands for several others can't be divided.
            Some(piece) => {
                let at = piece.shown.start;
                let marks = self.first_marks(at);
                let start = self.marks.get(marks).map(|marks| marks.before.start);
                let start = start.unwrap_or(piece.source.start);
                (at, start.min(piece.source.start))
            }
            None => return Self::default(),
        };
        let shift = |range: &mut Range<usize>, by: usize| {
            *range = range.start.max(by) - by..range.end.max(by) - by;
        };

        let first = self.styles.partition_point(|(range, _)| range.end <= at);
        let mut styles = self.styles.split_off(first);
        if let Some((range, style)) = styles.first().filter(|(range, _)| range.start < at) {
            self.styles.push((range.start..at, *style));
        }
        styles.iter_mut().for_each(|(range, _)| shift(range, at));

        let first = self.links.partition_point(|link| link.shown.end <= at);
        let mut links = self.links.split_off(first);
        if let Some(link) = links.first().filter(|link| link.shown.start < at) {
            let shown = link.shown.start..at;
            self.links.push(Link {
                shown,
                ..link.clone()
            });
        }
        links.iter_mut().for_each(|link| shift(&mut link.shown, at));

        let mut pieces = self.pieces.split_off(self.first_piece(at));
        if let Some(piece) = pieces.first().filter(|piece| piece.shown.start < at) {
            self.pieces.push(Piece {
                shown: piece.shown.start..at,
                source: piece.source.start..source,
            });
        }
        for piece in &mut pieces {
            shift(&mut piece.shown, at);
            shift(&mut piece.source, source);
        }

        let mut marks = self.marks.split_off(self.first_marks(at));
        self.marks.retain(|marks| marks.shown.end <= at);
        for marks in &mut marks {
            shift(&mut marks.shown, at);
            shift(&mut marks.before, source);
            shift(&mut marks.after, source);
        }
        Self {
            text: self.text.split_off(at),
            styles,
            links,
            source: self.source.split_off(source),
            pieces,
            marks,
        }
    }

    /// The number of the first marks that begin at this place in the text or later.
    fn first_marks(&self, at: usize) -> usize {
        self.marks.partition_point(|marks| marks.shown.start < at)
    }

    /// Shows nothing after this place.
    pub fn cut(&mut self, end: usize) {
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
        let mut rich = Rich::literal("0123456789-");
        rich.restyle(&[1..3, 5..8], |style| style.bold = true);
        rich.restyle(&[2..6, 9..10], |style| style.italic = true);
        rich.restyle(&[0..1, 7..9, 9..11], |style| style.code = true);
        let shown: Vec<String> = rich
            .styles()
            .iter()
            .map(|(range, style)| {
                let marks = [(style.bold, 'b'), (style.italic, 'i'), (style.code, 'c')];
                let marks: String = marks.iter().filter(|it| it.0).map(|it| it.1).collect();
                format!("{}{marks}", &rich.text()[range.clone()])
            })
            .collect();
        let expected = [
            "0c", "1b", "2bi", "34i", "5bi", "6b", "7bc", "8c", "9ic", "-c",
        ];
        assert_eq!(shown, expected);
    }

    /// What's cut in the middle keeps its look, and both sources together are the old one.
    #[test]
    fn a_text_can_be_divided_anywhere() {
        let written = "See `code`, \tа https://a.b/c and `more code`.";
        let whole = Rich::sentence(written);
        for at in (0..=whole.text().len()).filter(|&at| whole.text().is_char_boundary(at)) {
            let mut first = whole.clone();
            let second = first.split_off(at);
            assert_eq!(format!("{}{}", first.text(), second.text()), whole.text());
            assert_eq!(format!("{}{}", first.source(), second.source()), written);
            for (index, _) in whole.text().char_indices() {
                let (part, index) = match index.checked_sub(first.text().len()) {
                    Some(index) => (&second, index),
                    None => (&first, index),
                };
                let place = index
                    + if part == &second {
                        first.text().len()
                    } else {
                        0
                    };
                assert_eq!(part.style_at(index), whole.style_at(place), "{at} {index}");
                let target = |rich: &Rich, at| rich.link_at(at).map(|link| link.target.clone());
                assert_eq!(target(part, index), target(&whole, place), "{at} {index}");
            }
            for part in [&first, &second] {
                let all = 0..part.text().len();
                let written = part.written(all.clone());
                assert_eq!(written.replace('\t', " "), part.plain(all.clone()));
                // Marks that are left are complete.
                assert_eq!(part.markdown(all).matches('`').count() % 2, 0);
            }
        }
    }

    #[test]
    fn sentences_can_have_code() {
        let rich = Rich::sentence("`git push` is *final*, and so is `x");
        assert_eq!(rich.text(), "git push is *final*, and so is `x");
        assert!(rich.style_at(0).code && !rich.style_at(9).code);
        assert_eq!(rich.markdown(4..11), "`push` is");
        assert_eq!(Rich::sentence("a``b").text(), "ab");
    }

    /// The words of an author, up to the end of the quote, whatever is in there.
    #[test]
    fn quotes_in_sentences_look_different() {
        let text = "It asks: \"Yes?'' Sepulkit says `so`. ''\", and `x`.";
        let rich = Rich::sentence(text);
        assert_eq!(rich.text(), text.replace("`x`", "x"));
        let quoted = |at: &usize| rich.style_at(*at).quoted;
        let quoted: Vec<usize> = (0..rich.text().len()).filter(quoted).collect();
        let end = text.rfind('"').unwrap();
        assert_eq!(quoted, (9..=end).collect::<Vec<_>>());
        assert_eq!(rich.markdown(0..rich.text().len()), text);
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
        // Many of them take no longer than any other text.
        let many = "http://a.b\n".repeat(20_000);
        let rich = Rich::literal(&many);
        assert_eq!((rich.links().len(), rich.styles().len()), (20_000, 20_000));
    }
}
