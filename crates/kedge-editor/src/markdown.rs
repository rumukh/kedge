//! Live Markdown: what each character of the text means.
//!
//! The markup stays in the text, it's only marked as such. A key press doesn't parse everything
//! again, but only its section. A section starts at the left edge after an empty line, where
//! everything above is closed, except for code blocks that have no end yet.
//!
//! Three things differ from CommonMark, because they would make text jump while it's being typed:
//!
//! - A line of `-` or `=` below a text doesn't turn it into a heading. Otherwise every list that
//!   directly follows a text would do that for a moment.
//! - Indented text isn't code. Otherwise, half of a pasted function would be.
//! - Very long lines have no formatting after their first few thousand characters. They are never
//!   written by hand, and parsing them takes too long for a key press.

use std::{borrow::Cow, cell::Cell, cmp::Ordering, ops::Range};

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag};

use crate::text::{LineChange, Text};

/// What a line is, and how its characters look. The same text always gives the same result.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub kind: Kind,
    /// In how many quotes it is.
    pub quotes: u8,
    /// How many bytes at the start are indentation, quote signs and list markers. If the line
    /// doesn't fit into one row, the others start below the text after them.
    pub prefix: usize,
    /// Sorted, and without those that have no style.
    pub spans: Vec<Span>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Text,
    /// From 1 to 6.
    Heading(u8),
    /// Starts or ends a code block.
    Fence,
    /// Starts a code block that has no end yet.
    OpenFence,
    Code,
    Table,
}

impl Kind {
    pub fn is_code(self) -> bool {
        matches!(self, Self::Fence | Self::OpenFence | Self::Code)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    /// Bytes in the line.
    pub range: Range<usize>,
    pub style: Style,
}

/// Any number of these together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style(u8);

impl Style {
    /// Characters that format others, such as `**`.
    pub const MARKUP: Self = Self(1);
    pub const STRONG: Self = Self(2);
    pub const EMPHASIS: Self = Self(4);
    pub const STRIKETHROUGH: Self = Self(8);
    pub const CODE: Self = Self(16);
    pub const LINK: Self = Self(32);

    pub fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn add(&mut self, other: Self) {
        self.0 |= other.0;
    }

    fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }
}

#[derive(Clone, Debug)]
pub struct Markdown {
    sections: Vec<Section>,
    /// A section that was needed last, and its first line. The next line that somebody asks for is
    /// mostly close to it.
    last: Cell<(usize, usize)>,
}

#[derive(Clone, Debug)]
struct Section {
    /// In bytes, with the line end.
    len: usize,
    lines: Vec<Line>,
    /// A code block or a comment has no end yet, so everything below belongs to it as well.
    is_open: bool,
    /// The next section only starts there because this one would be too long.
    is_cut: bool,
}

impl Default for Markdown {
    fn default() -> Self {
        Self {
            sections: parse("", true),
            last: Cell::default(),
        }
    }
}

impl Markdown {
    #[cfg(test)]
    fn new(text: &str) -> Self {
        Self {
            sections: parse(text, true),
            last: Cell::default(),
        }
    }

    pub fn line(&self, line: usize) -> &Line {
        let (mut index, mut first) = self.last.get();
        while line < first {
            index -= 1;
            first -= self.sections[index].lines.len();
        }
        while line >= first + self.sections[index].lines.len() {
            first += self.sections[index].lines.len();
            index += 1;
        }
        self.last.set((index, first));
        &self.sections[index].lines[line - first]
    }

    #[cfg(test)]
    fn line_count(&self) -> usize {
        self.sections
            .iter()
            .map(|section| section.lines.len())
            .sum()
    }

    /// Call this after an edit replaced `range` with `new` bytes. Returns the lines that may look
    /// different now.
    pub fn update(
        &mut self,
        text: &Text,
        range: Range<usize>,
        new: usize,
        change: LineChange,
    ) -> Range<usize> {
        self.last.set((0, 0));
        // An edit at the edge of two sections can join them.
        let (mut first, mut start, mut first_line) = (0, 0, 0);
        while start + self.sections[first].len < range.start {
            start += self.sections[first].len;
            first_line += self.sections[first].lines.len();
            first += 1;
        }
        let (mut last, mut end) = (first, start + self.sections[first].len);
        while end <= range.end && last + 1 < self.sections.len() {
            last += 1;
            end += self.sections[last].len;
        }

        let parse = |from: usize, end: usize| {
            let end = end - range.len() + new;
            parse(&text.as_str()[from..end], end == text.len())
        };
        let mut parsed = parse(start, end);
        // Sometimes what's below belongs to it now. A code block without an end takes in
        // everything until a line ends it.
        let mut more = 1;
        while last + 1 < self.sections.len() {
            let below = end - range.len() + new;
            let is_cut = self.sections[last].is_cut;
            let bottom = parsed.last_mut().expect("there is always a section");
            bottom.is_cut = is_cut;
            if !bottom.is_open && (is_cut || ends_with_blank_line(&text.as_str()[..below])) {
                break;
            }
            let from = below - bottom.len;
            parsed.pop();
            for _ in 0..more {
                if last + 1 < self.sections.len() {
                    last += 1;
                    end += self.sections[last].len;
                }
            }
            more *= 2;
            parsed.extend(parse(from, end));
        }

        let old: Vec<Section> = self.sections.splice(first..=last, parsed).collect();
        let old: Vec<&Line> = old.iter().flat_map(|section| &section.lines).collect();
        let new_lines = self.sections[first..].iter().flat_map(|s| &s.lines);
        // Everything outside of the edited lines keeps its looks, unless they affected it.
        let same_before = (first_line..change.first)
            .zip(new_lines.clone().zip(&old))
            .take_while(|(_, (new, old))| new == *old)
            .count();
        let below_edit = change.first + change.old;
        let below: Vec<&Line> = new_lines
            .skip(change.first + change.new - first_line)
            .take((first_line + old.len()).saturating_sub(below_edit))
            .collect();
        let same_after = below
            .iter()
            .rev()
            .zip(old.iter().rev())
            .take_while(|(new, old)| new == old)
            .count();
        let from = (first_line + same_before).min(change.first);
        let to = change.first + change.new + below.len() - same_after;
        from..to
    }
}

const OPTIONS: Options = Options::ENABLE_STRIKETHROUGH
    .union(Options::ENABLE_TABLES)
    .union(Options::ENABLE_TASKLISTS);

/// Lines have no formatting after this many bytes.
const LONG_LINE: usize = 4_000;

/// Paragraphs and lists with more bytes are divided, so that a key press doesn't have to parse all
/// of them. What goes over such a border, like bold text over several lines, isn't found there.
const LONG_SECTION: usize = 16_000;

/// Parses whole sections. `is_end` tells whether there's nothing below them.
fn parse(text: &str, is_end: bool) -> Vec<Section> {
    let blocks = Blocks::parse(text);
    let mut sections = Vec::new();
    let mut start = 0;
    let end = Border {
        at: text.len(),
        is_cut: false,
    };
    let count = blocks.borders.len();
    let mut lines = blocks.lines.into_iter();
    for (index, border) in blocks.borders.into_iter().chain([end]).enumerate() {
        let is_last = index == count;
        let section = &text[start..border.at];
        // After the last line end, there's one more line.
        let line_count = section.matches('\n').count() + usize::from(is_last && is_end);
        sections.push(Section {
            len: section.len(),
            lines: lines.by_ref().take(line_count).collect(),
            is_open: is_last && blocks.is_open,
            is_cut: border.is_cut,
        });
        start = border.at;
    }
    sections
}

/// The result of parsing a text from beginning to end.
struct Blocks {
    lines: Vec<Line>,
    borders: Vec<Border>,
    is_open: bool,
}

/// Where one section ends and the next one starts.
#[derive(Clone, Copy)]
struct Border {
    at: usize,
    is_cut: bool,
}

/// What's needed while going through the events of the parser.
struct Walk<'a> {
    text: &'a str,
    starts: Vec<usize>,
    lines: Vec<Line>,
    /// For each byte. Everything is markup until an event says otherwise.
    styles: Vec<Style>,
    borders: Vec<Border>,
}

impl Blocks {
    fn parse(text: &str) -> Self {
        let mut masked = mask_long_lines(text);
        // `[a]` can be a link because of a line `[a]: address` in any other section. Nobody would
        // notice when that changes, so it's just a text.
        if masked.contains("]:") {
            masked = masked.replace("]:", "];").into();
        }
        let starts: Vec<usize> = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(at, _)| at + 1))
            .collect();
        let mut walk = Walk {
            text,
            lines: vec![Line::default(); starts.len()],
            starts,
            styles: vec![Style::MARKUP; text.len()],
            borders: Vec::new(),
        };

        let last_line = walk.lines.len() - 1;
        let mut depth = 0;
        let mut is_open = false;
        let mut events = Parser::new_ext(&masked, OPTIONS).into_offset_iter();
        while let Some((event, range)) = events.next() {
            if depth == 0 {
                walk.add_borders(&event, &range);
            }
            match event {
                Event::Start(tag) => {
                    if let Tag::CodeBlock(CodeBlockKind::Fenced(_)) = tag {
                        let has_end = walk.fenced_code(&range, &mut events);
                        is_open = depth == 0 && !has_end;
                        if is_open && text.ends_with('\n') {
                            // The user goes on in the empty line.
                            walk.lines[last_line].kind = Kind::Code;
                        }
                        continue;
                    }
                    is_open =
                        depth == 0 && tag == Tag::HtmlBlock && is_open_html(&text[range.clone()]);
                    depth += 1;
                    walk.start(&tag, range);
                }
                Event::End(_) => depth -= 1,
                Event::Text(_) | Event::Html(_) | Event::InlineHtml(_) => walk.show(range),
                Event::Code(_) => walk.inline_code(range),
                Event::TaskListMarker(_) => {
                    walk.lead(range.start, |c| matches!(c, '[' | 'x' | 'X' | ']'))
                }
                _ => {}
            }
        }
        walk.links();
        walk.finish(is_open)
    }
}

impl Walk<'_> {
    fn line_at(&self, position: usize) -> usize {
        self.starts.partition_point(|&start| start <= position) - 1
    }

    /// The lines that a range of bytes touches.
    fn lines_of(&self, range: &Range<usize>) -> Range<usize> {
        let last = range.end.saturating_sub(1).max(range.start);
        self.line_at(range.start)..self.line_at(last) + 1
    }

    fn style(&mut self, range: Range<usize>, style: Style) {
        for byte in &mut self.styles[range] {
            byte.add(style);
        }
    }

    /// These bytes aren't markup.
    fn show(&mut self, range: Range<usize>) {
        for byte in &mut self.styles[range] {
            byte.remove(Style::MARKUP);
        }
    }

    /// A block that isn't inside of another one. If there's nothing above that it could belong to,
    /// a section starts there.
    fn add_borders(&mut self, event: &Event, range: &Range<usize>) {
        let is_at_edge =
            |start: usize| self.text[start..].starts_with(|c: char| !c.is_whitespace());
        let line = self.line_at(range.start);
        let start = self.starts[line];
        let mut last = self.borders.last().map_or(0, |border| border.at);
        if line > 0 && is_at_edge(start) && ends_with_blank_line(&self.text[..start]) {
            last = start;
            self.borders.push(Border {
                at: start,
                is_cut: false,
            });
        }
        let can_be_cut = matches!(event, Event::Start(Tag::Paragraph | Tag::List(_)));
        if can_be_cut && range.end - last > LONG_SECTION {
            for line in self.lines_of(range).skip(1) {
                let start = self.starts[line];
                if start - last > LONG_SECTION / 2 && is_at_edge(start) {
                    last = start;
                    self.borders.push(Border {
                        at: start,
                        is_cut: true,
                    });
                }
            }
        }
    }

    fn start(&mut self, tag: &Tag, range: Range<usize>) {
        match tag {
            Tag::Heading { level, .. } => {
                // The other kind has its signs in the line below.
                if self.text[range.clone()].starts_with('#') {
                    let line = self.line_at(range.start);
                    self.lines[line].kind = Kind::Heading(match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    });
                    self.lead(range.start, |c| c == '#');
                }
            }
            Tag::BlockQuote(_) => {
                self.lead(range.start, |c| c == '>');
                for line in self.lines_of(&range) {
                    let quotes = &mut self.lines[line].quotes;
                    *quotes = quotes.saturating_add(1);
                }
            }
            Tag::Item => self.lead(range.start, |c| c.is_ascii_digit() || "-+*.)".contains(c)),
            Tag::CodeBlock(_) | Tag::HtmlBlock => self.show(range),
            Tag::Table(_) => {
                for line in self.lines_of(&range) {
                    self.lines[line].kind = Kind::Table;
                }
            }
            Tag::TableHead => self.style(range, Style::STRONG),
            Tag::Emphasis => self.style(range, Style::EMPHASIS),
            Tag::Strong => self.style(range, Style::STRONG),
            Tag::Strikethrough => self.style(range, Style::STRIKETHROUGH),
            Tag::Link { .. } | Tag::Image { .. } => self.style(range, Style::LINK),
            _ => {}
        }
    }

    /// The text of the line only starts after these signs and the space behind them.
    fn lead(&mut self, position: usize, is_sign: impl Fn(char) -> bool) {
        let line = self.line_at(position);
        let rest = self.text[position..].split('\n').next().unwrap_or_default();
        let after = rest.trim_start_matches(' ');
        let after = after.trim_start_matches(is_sign);
        let after = after.trim_start_matches([' ', '\t']);
        self.lines[line].prefix = position + rest.len() - after.len() - self.starts[line];
    }

    /// Goes through a code block. Returns whether it has an end.
    fn fenced_code<'e>(
        &mut self,
        range: &Range<usize>,
        events: &mut impl Iterator<Item = (Event<'e>, Range<usize>)>,
    ) -> bool {
        let lines = self.lines_of(range);
        for line in lines.clone() {
            self.lines[line].kind = Kind::Code;
        }
        let mut code_end = None;
        for (event, range) in events {
            match event {
                Event::End(_) => break,
                _ => {
                    self.show(range.clone());
                    code_end = Some(range.end);
                }
            }
        }
        // In a quote or a list, the block may also just stop, because the next line isn't in there
        // anymore.
        let last = lines.end - 1;
        let start = self.starts[last];
        let line = self.text[start..range.end].trim_end();
        let has_end = last > lines.start
            && code_end.is_none_or(|end| end <= start)
            && (line.ends_with("```") || line.ends_with("~~~"));
        if has_end {
            self.lines[lines.start].kind = Kind::Fence;
            self.lines[last].kind = Kind::Fence;
        } else {
            self.lines[lines.start].kind = Kind::OpenFence;
        }
        has_end
    }

    fn inline_code(&mut self, range: Range<usize>) {
        let code = &self.text[range.clone()];
        let signs = code.len() - code.trim_start_matches('`').len();
        self.style(range.clone(), Style::CODE);
        let (start, end) = (range.start + signs, range.end - signs);
        self.show(start..end.max(start));
    }

    /// Addresses without any markup.
    fn links(&mut self) {
        for (at, _) in self.text.match_indices("://") {
            let start = ["https", "http"]
                .into_iter()
                .find(|scheme| self.text[..at].ends_with(scheme))
                .map(|scheme| at - scheme.len());
            let Some(start) = start else {
                continue;
            };
            let kind = self.lines[self.line_at(start)].kind;
            let style = self.styles[start];
            if kind.is_code() || style.has(Style::CODE) || style.has(Style::LINK) {
                continue;
            }
            let end = at + "://".len() + address_len(&self.text[at + "://".len()..]);
            self.style(start..end, Style::LINK);
        }
    }

    fn finish(mut self, is_open: bool) -> Blocks {
        for (index, line) in self.lines.iter_mut().enumerate() {
            let start = self.starts[index];
            let end = match self.starts.get(index + 1) {
                Some(next) => next - 1,
                None => self.text.len(),
            };
            let text = &self.text[start..end];
            line.prefix = line.prefix.max(leading_len(text, line.quotes > 0));
            line.spans = spans(text, &self.styles[start..end]);
        }
        Blocks {
            lines: self.lines,
            borders: self.borders,
            is_open,
        }
    }
}

/// Whether the last line that ends in a text is empty.
fn ends_with_blank_line(text: &str) -> bool {
    let line = text.strip_suffix('\n').unwrap_or(text);
    let line = &line[line.rfind('\n').map_or(0, |at| at + 1)..];
    line.bytes().all(|byte| matches!(byte, b' ' | b'\t'))
}

/// Indentation and quote signs.
fn leading_len(line: &str, is_quote: bool) -> usize {
    let is_leading = |c: char| c == ' ' || c == '\t' || is_quote && c == '>';
    line.len() - line.trim_start_matches(is_leading).len()
}

fn spans(line: &str, styles: &[Style]) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let mut start = 0;
    while start < styles.len() {
        let mut style = styles[start];
        let len = styles[start..]
            .iter()
            .position(|other| *other != style)
            .unwrap_or(styles.len() - start);
        let range = start..start + len;
        start = range.end;
        // It doesn't matter how spaces look, and fewer spans are less work.
        if line[range.clone()].trim().is_empty() {
            style.remove(Style::MARKUP);
        }
        match spans.last_mut() {
            Some(last) if last.range.end == range.start && last.style == style => {
                last.range.end = range.end;
            }
            _ if style == Style::default() => {}
            _ => spans.push(Span { range, style }),
        }
    }
    spans
}

/// How much of a text belongs to a web address. Punctuation at its end mostly doesn't.
fn address_len(text: &str) -> usize {
    let end = text
        .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`' | '\u{fffc}'))
        .unwrap_or(text.len());
    let mut address = &text[..end];
    loop {
        let shorter = address.trim_end_matches(['.', ',', ':', ';', '!', '?', '\'', '*', '_', '~']);
        let shorter = match shorter.strip_suffix(')') {
            Some(inside) if inside.matches('(').count() <= inside.matches(')').count() => inside,
            _ => shorter,
        };
        if shorter.len() == address.len() {
            return address.len();
        }
        address = shorter;
    }
}

/// Some kinds of HTML only end with a certain text, everything else ends with an empty line.
fn is_open_html(block: &str) -> bool {
    let block = block.trim_start().to_ascii_lowercase();
    let ends = [
        ("<!--", "-->"),
        ("<?", "?>"),
        ("<![cdata[", "]]>"),
        ("<!", ">"),
        ("<script", "</script>"),
        ("<pre", "</pre>"),
        ("<style", "</style>"),
        ("<textarea", "</textarea>"),
    ];
    let end = ends.iter().find(|(start, _)| block.starts_with(start));
    end.is_some_and(|(_, end)| !block.contains(end))
}

/// Replaces the rest of long lines with something that's quick to parse.
fn mask_long_lines(text: &str) -> Cow<'_, str> {
    if !text.split('\n').any(|line| line.len() > LONG_LINE) {
        return Cow::Borrowed(text);
    }
    let mut masked = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let content = line.trim_end_matches('\n');
        match content.len().cmp(&LONG_LINE) {
            Ordering::Greater => {
                let mut kept = LONG_LINE;
                while !content.is_char_boundary(kept) {
                    kept -= 1;
                }
                masked.push_str(&content[..kept]);
                masked.extend(std::iter::repeat_n('x', content.len() - kept));
                masked.push_str(&line[content.len()..]);
            }
            _ => masked.push_str(line),
        }
    }
    Cow::Owned(masked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Random, rounds};

    /// Shows the styles below the text: `m` is markup, and a capital letter is a style of the text.
    fn show(text: &str) -> String {
        let markdown = Markdown::new(text);
        let mut shown = String::new();
        for (index, line) in text.split('\n').enumerate() {
            let info = markdown.line(index);
            let kind = match info.kind {
                Kind::Text => String::new(),
                Kind::Heading(level) => format!("h{level}"),
                Kind::Fence => "fence".into(),
                Kind::OpenFence => "open".into(),
                Kind::Code => "code".into(),
                Kind::Table => "table".into(),
            };
            let quotes = ">".repeat(info.quotes.into());
            let styles = line.char_indices().map(|(at, _)| {
                let span = info.spans.iter().find(|span| span.range.contains(&at));
                let style = span.map_or(Style::default(), |span| span.style);
                [
                    (Style::MARKUP, 'm'),
                    (Style::CODE, 'C'),
                    (Style::LINK, 'L'),
                    (Style::STRIKETHROUGH, 'D'),
                    (Style::STRONG, 'S'),
                    (Style::EMPHASIS, 'E'),
                ]
                .into_iter()
                .find_map(|(wanted, letter)| style.has(wanted).then_some(letter))
                .unwrap_or('.')
            });
            let styles: String = styles.collect();
            shown += &format!("{line}\n{styles} {kind}{quotes} {}\n", info.prefix);
        }
        shown
    }

    #[track_caller]
    fn check(text: &str, expected: &str) {
        let expected: Vec<&str> = expected.trim().lines().map(str::trim).collect();
        let shown = show(text);
        let shown: Vec<&str> = shown.lines().map(str::trim).collect();
        assert_eq!(shown, expected, "\n{}", show(text));
    }

    #[test]
    fn inline_formatting() {
        check(
            r"a **b *c*** ~~d~~ `e*f*` \*g",
            r"
            a **b *c*** ~~d~~ `e*f*` \*g
            ..mmSSmSmmm.mmDmm.mCCCCm.m..  0
            ",
        );
        check(
            "[text](https://a.b/c_d_e) ![i](j) <https://k>",
            "
            [text](https://a.b/c_d_e) ![i](j) <https://k>
            mLLLLmmmmmmmmmmmmmmmmmmmm.mmLmmmm.mLLLLLLLLLm  0
            ",
        );
    }

    #[test]
    fn bold_text_can_go_over_several_lines() {
        check(
            "**a\nb** c",
            "
            **a
            mmS  0
            b** c
            Smm..  0
            ",
        );
    }

    #[test]
    fn unfinished_markup_is_just_text() {
        for text in [
            "**a",
            "*",
            "`a",
            "[a](",
            "~~",
            "**a*b",
            "a * b * c",
            "snake_case_name",
        ] {
            let markdown = Markdown::new(text);
            let styled = markdown.line(0).spans.iter();
            let styled = styled.filter(|span| span.style.0 & !Style::EMPHASIS.0 & !1 != 0);
            assert_eq!(styled.count(), 0, "{}", show(text));
        }
    }

    #[test]
    fn addresses_need_no_markup() {
        check(
            "See https://a.b/c_d_(e), or (http://f.g/h). `https://i` x://y",
            "
            See https://a.b/c_d_(e), or (http://f.g/h). `https://i` x://y
            ....LLLLLLLLLLLLLLLLLLL......LLLLLLLLLLLL...mCCCCCCCCCm......  0
            ",
        );
    }

    #[test]
    fn blocks() {
        check(
            "# Title\ntext\n\n## `b` c\n> quote\nstill in it\n>> deeper\n\n---",
            "
            # Title
            mm..... h1 2
            text
            ....  0

              0
            ## `b` c
            mmmmCm.. h2 3
            > quote
            mm..... > 2
            still in it
            ........... > 0
            >> deeper
            mmm...... >> 3

              0
            ---
            mmm  0
            ",
        );
    }

    #[test]
    fn lists() {
        check(
            "- a\n  more\n  1. b\n- [x] **c**\n-\n* - d",
            "
            - a
            mm.  2
            more
            ......  2
            1. b
            mmmmm.  5
            - [x] **c**
            mmmmmmmmSmm  6
            -
            m  1
            * - d
            mmmm.  4
            ",
        );
    }

    #[test]
    fn code_blocks() {
        check(
            "```rust\nfn a() {}\n\n  *b*\n```\n*c*",
            "
            ```rust
            mmmmmmm fence 0
            fn a() {}
            ......... code 0

            code 0
            *b*
            ..... code 2
            ```
            mmm fence 0
            *c*
            mEm  0
            ",
        );
        check(
            "- ```\n  a\n\nb\n~~~\nc\n```",
            "
            - ```
            mmmmm open 2
            a
            ... code 2

              code 0
            b
            .  0
            ~~~
            mmm open 0
            c
            . code 0
            ```
            ... code 0
            ",
        );
    }

    #[test]
    fn tables() {
        check(
            "|a|`b`|\n|-|---|\n|c|d|",
            "
            |a|`b`|
            mSmmCmm table 0
            |-|---|
            mmmmmmm table 0
            |c|d|
            m.m.m table 0
            ",
        );
    }

    #[test]
    fn what_would_jump_while_typing_is_left_out() {
        // The start of a list below a text, which CommonMark takes for a heading.
        for text in ["To do:\n-", "To do:\n- ", "To do:\n==="] {
            assert_eq!(Markdown::new(text).line(0).kind, Kind::Text);
            assert!(Markdown::new(text).line(0).spans.is_empty());
        }
        assert_eq!(Markdown::new("a\n\n    b *c*").line(2).kind, Kind::Text);
    }

    #[test]
    fn the_empty_line_at_the_end_of_an_open_code_block_belongs_to_it() {
        for text in ["```\n", "```\na\n", "```\n\n"] {
            let last = text.matches('\n').count();
            assert_eq!(Markdown::new(text).line(last).kind, Kind::Code, "{text:?}");
        }
        assert_eq!(Markdown::new("```\n```\n").line(2).kind, Kind::Text);
        assert_eq!(Markdown::new("- ```\n").line(1).kind, Kind::Text);
    }

    #[test]
    fn a_code_block_without_an_end_is_open() {
        for (text, line, is_open) in [
            ("```\na", 0, true),
            ("a\n\n```", 2, true),
            ("```", 0, true),
            ("```\na\n```", 0, false),
            ("```\na\n```", 2, false),
            ("```\n```\n```\na", 0, false),
            ("```\n```\n```\na", 2, true),
            ("- ```\n  a", 0, true),
            ("a", 0, false),
        ] {
            let kind = Markdown::new(text).line(line).kind;
            assert_eq!(kind == Kind::OpenFence, is_open, "{text:?} {line}");
        }
    }

    /// Without sections, as a reference.
    fn parse_at_once(text: &str) -> Vec<Line> {
        Blocks::parse(text).lines
    }

    #[test]
    fn sections_dont_change_the_result() {
        let mut random = Random::new(3);
        for _ in 0..rounds(20_000) {
            let text = random.text(24);
            let lines: Vec<Line> = parse(&text, true)
                .into_iter()
                .flat_map(|s| s.lines)
                .collect();
            assert_eq!(lines, parse_at_once(&text), "{text:?}");
            for section in Markdown::new(&text).sections {
                assert!(!section.lines.is_empty());
            }
        }
    }

    #[test]
    fn edits_give_the_same_result_as_parsing_everything() {
        let mut random = Random::new(4);
        for round in 0..rounds(400) {
            let mut text = Text::default();
            let mut markdown = Markdown::default();
            let mut looks = parse_at_once("");
            for step in 0..60 {
                let range = random.range_in(text.as_str());
                let new = random.text(6);
                let before = text.as_str().to_owned();
                let change = text.replace(range.clone(), &new);
                let changed = markdown.update(&text, range.clone(), new.len(), change);

                let expected = parse_at_once(text.as_str());
                let count = markdown.line_count();
                let lines: Vec<Line> = (0..count).map(|line| markdown.line(line).clone()).collect();
                assert_eq!(
                    lines, expected,
                    "round {round}, step {step}: {before:?} {range:?} {new:?}"
                );

                // Whoever only looks at the changed lines sees everything.
                assert!(changed.start <= change.first && change.first + change.new <= changed.end);
                looks.splice(
                    change.first..change.first + change.old,
                    lines[change.first..change.first + change.new].to_vec(),
                );
                looks[changed.clone()].clone_from_slice(&lines[changed]);
                assert_eq!(looks, lines, "{before:?} {range:?} {new:?}");
            }
        }
    }

    #[test]
    fn long_texts_are_divided_without_losing_their_formatting() {
        let list = "- one **item** of `many`\n".repeat(5_000);
        let markdown = Markdown::new(&list);
        assert!(markdown.sections.iter().all(|s| s.len <= LONG_SECTION));
        assert_eq!(markdown.line(0), markdown.line(4_999));

        let code = format!("```\n{}```\n", "let a = [1];\n".repeat(5_000));
        assert_eq!(Markdown::new(&code).line(4_000).kind, Kind::Code);
    }

    #[test]
    fn long_lines_end_without_formatting() {
        let line = "**é** ".repeat(5_000);
        let markdown = Markdown::new(&line);
        let last = markdown.line(0).spans.last().unwrap();
        assert!(last.range.end <= LONG_LINE + 8, "{last:?}");
        assert_eq!(markdown.line(0).spans[1].style, Style::STRONG);
    }
}
