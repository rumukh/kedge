//! Makes blocks from what the parser finds.

use std::{borrow::Cow, ops::Range, sync::Arc};

use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};
use sepulkit_highlight::Language;

use super::{
    Alignment, Block, Code, Column, Fence, Kind, Marker, Named, Nest, Table,
    lines::{self, run},
};
use crate::{
    code,
    link::{self, Link},
    recording::Recording,
    rich::{Rich, Style, Writer},
    safe,
};

/// A row of a table can be tall, so a piece of one has fewer rows than a piece of code has lines.
const MOST_ROWS: usize = 16;

/// The same goes for one with many columns, because each cell has to be laid out.
const MOST_CELLS: usize = 400;

/// A table with more columns than this is shown as it's written. Every row has a cell for each of
/// them, even if nothing is written there. So a short text would take minutes to draw.
const MOST_COLUMNS: usize = 50;

/// Rows after this don't change how wide the columns are. Otherwise, a long table that's being
/// written would never come to rest.
const ROWS_THAT_COUNT: usize = 20;

/// How much is shown of something that isn't a place on the web, in characters.
const LONGEST_ADDRESS: usize = 40;

/// Lists and quotes deeper inside of others than this are shown as if they weren't. Nobody would
/// see a difference, but drawing thousands of them inside of each other needs too much memory.
const DEEPEST: usize = 16;

/// A line that starts with more marks of lists and quotes than this isn't meant as Markdown. The
/// parser would look at all of them again for each line that follows.
const MOST_MARKS: usize = 100;

/// How far to look beside a link for more of the same word, in bytes.
const BESIDE: usize = 100;

/// A text with more bytes than this has several blocks. Otherwise, all of it would have to be laid
/// out again for every word that's added.
const LONG_TEXT: usize = 6_000;

#[derive(Debug, Default)]
pub struct Built {
    pub blocks: Vec<Block>,
    /// The number of the last item, if everything is in a list with numbers.
    pub number: Option<(u64, char)>,
    /// If the last block is text: where that starts.
    pub last_text: Option<usize>,
}

/// Builds the blocks of a segment. Only the part up to `real` was written, and the rest makes
/// sure that its marks count. `is_tight` is about its first block, and `number` is the one of the
/// list item before it.
pub fn build(text: &str, real: usize, is_tight: bool, number: Option<(u64, char)>) -> Built {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut builder = Builder {
        text,
        real,
        is_tight,
        previous: number,
        built: Built::default(),
        nest: Vec::new(),
        shared: 0,
        lists: Vec::new(),
        markers: Vec::new(),
        leaf: None,
        code: None,
        table: None,
        links: Vec::new(),
        images: Vec::new(),
        literal: 0,
        covered: 0,
    };
    if text
        .lines()
        .any(|line| lines::depth(line, MOST_MARKS) == MOST_MARKS)
    {
        builder.start_text(None, &(0..text.len()));
        builder.show(text, 0..text.len());
        builder.end_text(Some(text.len()));
        return builder.built;
    }
    let parsed = for_parser(text);
    for (event, range) in Parser::new_ext(&parsed, options).into_offset_iter() {
        builder.take(event, range);
    }
    builder.built
}

/// What the parser shouldn't see, and what it sees instead. Control characters don't get this far,
/// so there are no others of these.
const HIDDEN: [(char, char); 4] = [
    (':', '\u{1}'),
    ('_', '\u{2}'),
    ('*', '\u{3}'),
    ('~', '\u{4}'),
];

/// The text without what the parser would misunderstand. Everything stays at its place.
pub fn for_parser(text: &str) -> Cow<'_, str> {
    let has_address = text.contains("://") && text.contains(['_', '*', '~']);
    if !has_address && !text.contains("]:") {
        return Cow::Borrowed(text);
    }
    let mut parsed = text.to_owned();
    // In `/__init__.py`, nothing is bold.
    for range in link::bare_addresses(text) {
        let mut hidden = text[range.clone()].to_owned();
        for (mark, other) in &HIDDEN[1..] {
            hidden = hidden.replace(*mark, other.encode_utf8(&mut [0]));
        }
        parsed.replace_range(range, &hidden);
    }
    hide_definitions(text, &mut parsed);
    Cow::Owned(parsed)
}

/// `[text]: address` defines a link, and the parser wouldn't say anything about it. So nobody
/// would know that it's there. This hides what makes it a definition.
fn hide_definitions(text: &str, parsed: &mut String) {
    if !text.contains("]:") {
        return;
    }
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        // It can be in lists and quotes, too.
        let mark = line.trim_start_matches(|it: char| " \t>-*+.)0123456789".contains(it));
        if mark.starts_with('[') {
            let label = start + line.len() - mark.len() + 1;
            let mut is_escaped = false;
            let end = text[label..].find(|char| {
                let is_end = matches!(char, '[' | ']') && !is_escaped;
                is_escaped = char == '\\' && !is_escaped;
                is_end
            });
            if let Some(end) = end.map(|end| label + end)
                && text[end..].starts_with("]:")
            {
                parsed.replace_range(end + 1..end + 2, HIDDEN[0].1.encode_utf8(&mut [0]));
            }
        }
        start += line.len();
    }
}

/// What was really written.
fn written<'a>(text: &'a str) -> Cow<'a, str> {
    if !text.contains(HIDDEN.map(|(_, other)| other)) {
        return Cow::Borrowed(text);
    }
    let real = |char| {
        let hidden = HIDDEN.iter().find(|(_, other)| *other == char);
        hidden.map_or(char, |(real, _)| *real)
    };
    Cow::Owned(text.chars().map(real).collect())
}

struct Builder<'a> {
    text: &'a str,
    real: usize,
    is_tight: bool,
    previous: Option<(u64, char)>,
    built: Built,
    nest: Vec<Nest>,
    /// How many of these contain the last block.
    shared: usize,
    /// The number of the last item of each list that this is in.
    lists: Vec<Option<(u64, char)>>,
    /// Markers of items that nothing is shown of yet.
    markers: Vec<Marker>,
    leaf: Option<Leaf>,
    code: Option<OpenCode>,
    table: Option<OpenTable>,
    /// Links that aren't complete.
    links: Vec<OpenLink>,
    /// The images of the block that's being put together, and where its text names them.
    images: Vec<(Range<usize>, Named)>,
    /// More than zero in something that's shown as it's written.
    literal: usize,
    /// How far the text of the last events goes.
    covered: usize,
}

/// Text that's being put together.
struct Leaf {
    writer: Writer,
    heading: Option<u8>,
    start: usize,
    /// The first thing in it that isn't a mark of a list or a heading.
    text: usize,
}

struct OpenLink {
    /// Where it starts in what's shown.
    start: usize,
    address: String,
    title: String,
    /// See [`Named::address`], if it's an image.
    image: Option<String>,
}

/// What comes before the name of an image or a recording with this address.
fn what(address: &str) -> &'static str {
    match Recording::named(address) {
        Some(_) => "Recording: ",
        None => "Image: ",
    }
}

struct OpenCode {
    text: String,
    fence: Fence,
    start: usize,
}

struct OpenTable {
    alignments: Vec<Alignment>,
    start: usize,
    /// Each with its place.
    rows: Vec<(Vec<Rich>, Range<usize>)>,
    row: Vec<Rich>,
    cell: Option<(Writer, Range<usize>)>,
}

impl Builder<'_> {
    fn take(&mut self, event: Event, range: Range<usize>) {
        if self.literal > 0 {
            match &event {
                Event::Start(_) => self.literal += 1,
                Event::End(_) => self.literal -= 1,
                _ => {}
            }
            return;
        }
        match event {
            Event::Start(tag) => self.start(tag, range),
            Event::End(tag) => self.end(tag, range),
            Event::Text(text) => match &mut self.code {
                Some(code) => code.text.push_str(&written(&text)),
                // A code such as `&#x202E;` can stand for anything.
                None => self.show(&safe::text(&written(&text)), range),
            },
            Event::Code(text) => self.code(&written(&text), range),
            Event::Html(html) => self.show(&written(&html), range),
            Event::InlineHtml(html) => match is_line_break(&html) {
                true => self.show("\n", range),
                false => self.show(&written(&html), range),
            },
            Event::SoftBreak | Event::HardBreak => self.show("\n", range),
            Event::Rule => {
                self.end_text(None);
                self.block(Kind::Rule, range.start);
            }
            Event::TaskListMarker(is_done) => {
                let marker = Marker::Task { is_done };
                // The text of the item may have started.
                self.markers.pop();
                self.markers.push(marker);
            }
            // These would have to be turned on.
            Event::InlineMath(_) | Event::DisplayMath(_) | Event::FootnoteReference(_) => {}
        }
    }

    fn start(&mut self, tag: Tag, range: Range<usize>) {
        match tag {
            Tag::Paragraph | Tag::HtmlBlock => self.start_text(None, &range),
            Tag::Heading { level, .. } => self.start_text(Some(level as u8), &range),
            Tag::BlockQuote(_) => {
                self.end_text(None);
                self.nest.push(Nest::Quote);
            }
            Tag::List(first) => {
                self.end_text(None);
                let is_first = self.built.blocks.is_empty() && self.nest.is_empty();
                let before = self.previous.filter(|_| is_first);
                self.lists.push(first.and(before));
            }
            Tag::Item => {
                self.end_text(None);
                let marker = self.marker(range.start);
                self.markers.push(marker);
                self.nest.push(Nest::List);
            }
            Tag::CodeBlock(kind) => {
                self.end_text(None);
                self.start_code(&kind, range);
            }
            Tag::Table(alignments) if alignments.len() > MOST_COLUMNS => {
                self.start_text(None, &range);
                let end = range.end;
                self.show_literally(range);
                self.end_text(Some(end));
            }
            Tag::Table(alignments) => {
                self.end_text(None);
                self.table = Some(OpenTable {
                    alignments: alignments.into_iter().map(alignment).collect(),
                    start: range.start,
                    rows: Vec::new(),
                    row: Vec::new(),
                    cell: None,
                });
            }
            Tag::TableCell => {
                self.end_cell(None);
                if let Some(table) = &mut self.table {
                    self.built.last_text = Some(range.start);
                    self.covered = range.start;
                    table.cell = Some((Writer::default(), range));
                }
            }
            Tag::Emphasis => self.open(range.start, 1, |style| style.italic = true),
            Tag::Strong => self.open(range.start, 2, |style| style.bold = true),
            Tag::Strikethrough => {
                let marks = run(&self.text[range.start..], b'~');
                self.open(range.start, marks, |style| style.struck = true);
            }
            Tag::Link {
                link_type: kind @ (LinkType::Inline | LinkType::Autolink | LinkType::Email),
                dest_url,
                title,
                ..
            } => {
                let address = match kind {
                    LinkType::Email => format!("mailto:{dest_url}"),
                    _ => self.address(&dest_url, &range),
                };
                // An address that isn't complete yet leads nowhere.
                let is_unfinished = range.end > self.real;
                if is_unfinished || link::target(&address).is_some() {
                    self.open(range.start, 1, |style| style.link = true);
                    self.remember_link(&address, &title, None);
                } else {
                    self.show_literally(range);
                }
            }
            Tag::Image {
                link_type: LinkType::Inline,
                dest_url,
                title,
                ..
            } => {
                let address = self.address(&dest_url, &range);
                let leads_somewhere = link::target(&address).is_some();
                self.open(range.start, 2, |style| style.link = leads_somewhere);
                let image = written(&dest_url).into_owned();
                let what = what(&image);
                self.remember_link(&address, &title, Some(image));
                self.writer(range.start).add(what);
            }
            Tag::Link { .. } | Tag::Image { .. } => self.show_literally(range),
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd, range: Range<usize>) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::HtmlBlock => {
                self.end_text(Some(range.end));
            }
            TagEnd::BlockQuote(_) => {
                self.end_text(None);
                self.leave();
            }
            TagEnd::List(_) => {
                let last = self.lists.pop().flatten();
                if self.lists.is_empty() {
                    self.built.number = last;
                }
            }
            TagEnd::Item => {
                self.end_text(None);
                if !self.markers.is_empty() {
                    self.block(Kind::Text(Rich::default()), range.start);
                }
                self.leave();
            }
            TagEnd::CodeBlock => self.end_code(),
            TagEnd::TableHead | TagEnd::TableRow => {
                self.end_cell(Some(range.end));
                if let Some(table) = &mut self.table {
                    table.rows.push((std::mem::take(&mut table.row), range));
                }
            }
            TagEnd::Table => self.end_table(),
            TagEnd::Emphasis => self.close(&range, 1),
            TagEnd::Strong => self.close(&range, 2),
            TagEnd::Strikethrough => {
                let marks = run(&self.text[range.start..], b'~');
                self.close(&range, marks);
            }
            TagEnd::Link | TagEnd::Image => self.end_link(range),
            _ => {}
        }
    }

    /// The text that this belongs to.
    fn writer(&mut self, at: usize) -> &mut Writer {
        if let Some(OpenTable {
            cell: Some((writer, _)),
            ..
        }) = &mut self.table
        {
            return writer;
        }
        let whole = self.text;
        let leaf = self.leaf.get_or_insert_with(|| Leaf {
            writer: Writer::default(),
            heading: None,
            start: line_start(whole, at),
            text: at,
        });
        &mut leaf.writer
    }

    fn show(&mut self, text: &str, range: Range<usize>) {
        // Marks that don't close anything are text, but nobody has written these.
        let added = range.end - range.end.min(self.real).max(range.start);
        let text = text.get(..text.len().saturating_sub(added)).unwrap_or(text);
        self.writer(range.start)
            .show(text, range.start..range.end - added);
        self.covered = range.end;
    }

    fn show_literally(&mut self, range: Range<usize>) {
        let text = self.text[range.start..range.end.min(self.real)].to_owned();
        self.show(&text, range);
        self.literal = 1;
    }

    fn open(&mut self, at: usize, marks: usize, change: impl FnOnce(&mut crate::rich::Style)) {
        self.writer(at).open(at..at + marks, change);
        self.covered = at + marks;
    }

    fn close(&mut self, range: &Range<usize>, marks: usize) {
        self.writer(range.start).close(range.end - marks..range.end);
        self.covered = range.end;
    }

    /// Code within a sentence.
    fn code(&mut self, code: &str, range: Range<usize>) {
        let marks = run(&self.text[range.start..], b'`');
        let mut inside = range.start + marks..range.end - marks;
        let written = &self.text[inside.clone()];
        // One space on each side doesn't count, unless there's nothing else.
        let spaces = [' ', '\n'];
        if written.starts_with(spaces) && written.ends_with(spaces) && !written.trim().is_empty() {
            inside = inside.start + 1..inside.end - 1;
        }
        let parts = parts(code, &self.text[inside.clone()]);
        let writer = self.writer(range.start);
        writer.open(range.start..inside.start, |style| style.code = true);
        for (text, source) in parts {
            writer.show(text, inside.start + source.start..inside.start + source.end);
        }
        writer.close(inside.end..range.end);
        self.covered = range.end;
    }

    /// The address of a link, with all backslashes if it's the path of a file in Windows. In
    /// Markdown, the one in `\.github` would only say that the full stop isn't a mark.
    fn address(&self, parsed: &str, range: &Range<usize>) -> String {
        let link = &self.text[range.start..range.end.min(self.real)];
        let is_path = |written: &&str| {
            let mut parts = written.split('\\').skip(1);
            let is_folder = |part: &str| part.starts_with(char::is_alphanumeric);
            !written.contains('/') && (link::is_drive(written) || parts.any(is_folder))
        };
        let is_same = |written: &&str| {
            let mut plain = String::new();
            let mut chars = written.chars().peekable();
            while let Some(char) = chars.next() {
                let is_mark = |it: &char| it.is_ascii_punctuation();
                plain.push(match char {
                    '\\' => chars.next_if(is_mark).unwrap_or(char),
                    _ => char,
                });
            }
            plain == parsed
        };
        // It's the last one, unless the title has another.
        let addresses = link.rmatch_indices("](").take(3).filter_map(|(at, marks)| {
            let rest = link[at + marks.len()..].trim_start().strip_suffix(')')?;
            match rest.strip_prefix('<') {
                Some(rest) => rest.split('>').next(),
                None => rest.split_whitespace().next(),
            }
        });
        let path = addresses.filter(is_path).find(is_same);
        path.unwrap_or(&written(parsed)).to_owned()
    }

    fn remember_link(&mut self, address: &str, title: &str, image: Option<String>) {
        let start = self.writer(self.covered).end();
        self.links.push(OpenLink {
            start,
            address: address.to_owned(),
            title: safe::title(&written(title)),
            image,
        });
    }

    fn end_link(&mut self, range: Range<usize>) {
        let marks = self.covered..range.end;
        let is_unfinished = range.end > self.real;
        let Some(link) = self.links.pop() else {
            return;
        };
        let OpenLink {
            start,
            address,
            title,
            image,
        } = link;
        let what = image.as_deref().map_or("", what);
        let after = &self.text[range.end.min(self.real)..self.real];
        let writer = self.writer(range.start);
        let image = image.filter(|_| !is_unfinished).map(|address| {
            let text = writer.text(start..writer.end());
            let text = text.strip_prefix(what).unwrap_or(text).trim().to_owned();
            Named { address, text }
        });
        match link::target(&address) {
            _ if is_unfinished => {}
            Some(target) => {
                let text = writer.text(0..writer.end());
                let words = text[start..].strip_prefix(what);
                if words.unwrap_or(&text[start..]).trim().is_empty() {
                    writer.add(&target.short());
                } else if let Some(real) = match word(text, start, after) {
                    Some(word) => link::surprise(&word, &target),
                    None => Some(target.place()),
                } {
                    writer.add(&format!(" ({real})"));
                }
                let shown = start..writer.end();
                match self.links.last_mut() {
                    // A picture in a link leads to where the link does. That says where the
                    // picture is.
                    Some(outer) => {
                        let all = [&outer.title, &target.short(), &title];
                        let all: Vec<&str> = all.iter().map(|it| it.as_str()).collect();
                        let all = all.into_iter().filter(|it| !it.is_empty());
                        // There can be many of them.
                        outer.title = safe::title(&all.collect::<Vec<_>>().join(" – "));
                    }
                    None => self.writer(range.start).link(Link {
                        shown,
                        target,
                        title,
                    }),
                }
            }
            // Only pictures get here. They can be in the address itself.
            None => {
                let address = safe::line(&address);
                let short = safe::short(&address, LONGEST_ADDRESS);
                let title = match title.is_empty() {
                    true => title,
                    false => format!(" – {title}"),
                };
                writer.add(&format!(" ({short}{title})"));
            }
        }
        let shown = start..self.writer(range.start).end();
        self.images.extend(image.map(|image| (shown, image)));
        self.writer(range.start).close(marks);
        self.covered = range.end;
    }

    fn start_text(&mut self, heading: Option<u8>, range: &Range<usize>) {
        self.end_text(None);
        let marks = match heading {
            Some(_) => {
                let text = &self.text[range.start..];
                let marks = run(text, b'#');
                marks + run(&text[marks..], b' ')
            }
            None => 0,
        };
        self.leaf = Some(Leaf {
            writer: Writer::default(),
            heading,
            start: line_start(self.text, range.start),
            text: range.start + marks,
        });
        self.covered = range.start;
    }

    fn end_text(&mut self, end: Option<usize>) {
        let Some(leaf) = self.leaf.take() else {
            return;
        };
        let end = end.unwrap_or(self.covered).min(self.real).max(leaf.start);
        let end = leaf.start + self.text[leaf.start..end].trim_end().len();
        let mut text = leaf.writer.finish(self.text, leaf.start..end);
        let images = std::mem::take(&mut self.images);
        match leaf.heading {
            // Nobody writes such a long title, and only a text can be divided.
            Some(level) if !text.is_empty() && text.text().len() <= LONG_TEXT => {
                let block = self.block(Kind::Heading(level, text), leaf.start);
                block.images = images.into_iter().map(|(_, image)| image).collect();
            }
            _ => {
                if text.is_empty() {
                    // A heading without a text, for example.
                    text = Rich::literal(self.text[leaf.start..end].trim());
                }
                self.add_text(text, images, leaf.start);
            }
        }
        self.built.last_text = Some(leaf.text);
    }

    /// Adds a text, which is usually a single block. Lines with nothing but images are blocks of
    /// their own, because the images may take their place.
    fn add_text(&mut self, mut text: Rich, images: Vec<(Range<usize>, Named)>, start: usize) {
        let sections = sections(text.text(), &images);
        let mut images: Vec<Named> = images.into_iter().map(|(_, image)| image).collect();
        // From the last to the first.
        let mut parts = Vec::new();
        for section in sections.into_iter().rev() {
            let mut rest = match section.start {
                0 => std::mem::take(&mut text),
                start => text.split_off(start),
            };
            text.cut(text.text().trim_suffix('\n').len());
            // Other blocks have theirs below all of the text.
            let mut images = images.split_off(images.len() - section.images);
            let ends = match section.is_images {
                true => Vec::new(),
                false => ends(rest.text()),
            };
            for end in ends.into_iter().rev() {
                // One of the two is empty if something at this place can't be divided.
                let part = rest.split_off(end);
                if !part.is_empty() {
                    parts.push((part, std::mem::take(&mut images), false));
                }
                rest.cut(rest.text().trim_suffix('\n').len());
            }
            if !rest.is_empty() || parts.is_empty() {
                parts.push((rest, images, section.is_images));
            }
        }
        for (index, (part, images, is_images)) in parts.into_iter().rev().enumerate() {
            let block = self.block(Kind::Text(part), start);
            (block.images, block.is_images) = (images, is_images);
            if index > 0 {
                (block.continues, block.is_tight) = (true, true);
            }
        }
    }

    /// A list item or a quote ends.
    fn leave(&mut self) {
        self.nest.pop();
        self.shared = self.shared.min(self.nest.len());
    }

    fn block(&mut self, kind: Kind, start: usize) -> &mut Block {
        let start = line_start(self.text, start);
        let is_tight = match start {
            0 => self.is_tight,
            _ => super::is_tight(&self.text[..start]),
        };
        let shared = std::mem::replace(&mut self.shared, self.nest.len());
        self.built.blocks.push(Block {
            kind,
            nest: self.nest[..self.nest.len().min(DEEPEST)].to_vec(),
            shared: shared.min(DEEPEST),
            markers: std::mem::take(&mut self.markers),
            is_tight,
            continues: false,
            images: Vec::new(),
            is_images: false,
        });
        self.built.last_text = None;
        self.built.blocks.last_mut().expect("it was added")
    }

    fn marker(&mut self, at: usize) -> Marker {
        let text = self.text[at..].trim_start();
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        let Some(last) = self.lists.last_mut() else {
            return Marker::Bullet;
        };
        let (Ok(written), Some(end)) = (text[..digits].parse(), text[digits..].chars().next())
        else {
            *last = None;
            return Marker::Bullet;
        };
        // Many write `1.` for every item and leave the counting to others.
        let number = match *last {
            Some((before, same)) if same == end => u64::max(before + 1, written),
            _ => written,
        };
        *last = Some((number, end));
        Marker::Number(number, end)
    }

    fn start_code(&mut self, kind: &CodeBlockKind, range: Range<usize>) {
        let start = line_start(self.text, range.start);
        let indent = self.text[start..range.start]
            .chars()
            .map(|char| match char {
                ' ' | '\t' | '>' => char,
                _ => ' ',
            })
            .collect();
        let fence = match kind {
            CodeBlockKind::Fenced(info) => {
                let line = self.text[range.start..].lines().next().unwrap_or_default();
                let mark = line.as_bytes().first().copied().unwrap_or(b'`');
                let marks = &line[..run(line, mark)];
                // A code such as `&#x202E;` can stand for anything.
                Fence::new(&safe::line(&written(info)), line.trim_end(), marks, indent)
            }
            CodeBlockKind::Indented => Fence::new("", "```", "```", indent),
        };
        self.code = Some(OpenCode {
            text: String::new(),
            fence,
            start: range.start,
        });
    }

    fn end_code(&mut self) {
        let Some(code) = self.code.take() else {
            return;
        };
        let language = Language::named(&code.fence.info);
        let fence = Arc::new(code.fence);
        let pieces = code::pieces(&code.text, language);
        let last = pieces.len() - 1;
        for (index, piece) in pieces.into_iter().enumerate() {
            let kind = Kind::Code(Code {
                fence: fence.clone(),
                text: piece.text,
                continues: piece.continues,
                is_first: index == 0,
                is_last: index == last,
            });
            let block = self.block(kind, code.start);
            block.is_tight |= index > 0;
        }
    }

    /// `row` is where the row ends, if this is its last cell.
    fn end_cell(&mut self, row: Option<usize>) {
        let covered = self.covered;
        let Some(table) = &mut self.table else {
            return;
        };
        let Some((mut writer, range)) = table.cell.take() else {
            return;
        };
        let mut end = range.end.max(covered).min(self.real).max(range.start);
        if let Some(row) = row {
            // The parser drops cells without a column.
            let rest = end..row.min(self.real).max(end);
            let text = self.text[rest.clone()].trim_matches([' ', '|', '\t', '\n']);
            if !text.is_empty() {
                writer.add(" | ");
                writer.show(text, rest.clone());
                end = rest.end;
            }
        }
        table.row.push(writer.finish(self.text, range.start..end));
    }

    fn end_table(&mut self) {
        let Some(table) = self.table.take() else {
            return;
        };
        let (whole, real) = (self.text, self.real);
        let lines = |range: &Range<usize>| {
            let start = line_start(whole, range.start);
            let end = range.end.min(real).max(start);
            whole[start..end].trim_end().to_owned()
        };
        let columns: Arc<[Column]> = table
            .alignments
            .iter()
            .enumerate()
            .map(|(index, &alignment)| {
                let rows = table.rows.iter().take(ROWS_THAT_COUNT);
                let widths = rows.filter_map(|(row, _)| row.get(index).map(widths));
                let widths = widths.reduce(|a, b| (a.0.max(b.0), a.1.max(b.1)));
                let (least, most) = widths.unwrap_or_default();
                Column {
                    alignment,
                    least,
                    most,
                }
            })
            .collect();
        // The head, and the line below it.
        let start = line_start(self.text, table.start);
        let head = self.text[start..self.real].lines().take(2);
        let head: Arc<str> = head.collect::<Vec<_>>().join("\n").into();
        let last_text = self.built.last_text;
        let most = (MOST_CELLS / columns.len().max(1)).clamp(1, MOST_ROWS);
        let mut rows = table.rows.into_iter().peekable();
        let mut is_first = true;
        while rows.peek().is_some() {
            let part: Vec<_> = rows.by_ref().take(most).collect();
            let skip = usize::from(is_first);
            let source = part.iter().skip(skip).map(|(_, range)| lines(range));
            let kind = Kind::Table(Table {
                columns: columns.clone(),
                source: source.collect(),
                rows: part.into_iter().map(|(row, _)| row).collect(),
                is_first,
                is_last: rows.peek().is_none(),
                head: head.clone(),
            });
            let block = self.block(kind, table.start);
            block.is_tight |= !is_first;
            is_first = false;
        }
        // They're below all of it.
        let images = std::mem::take(&mut self.images).into_iter();
        if let Some(block) = self.built.blocks.last_mut() {
            block.images.extend(images.map(|(_, image)| image));
        }
        self.built.last_text = last_text;
    }
}

/// Some lines of a text.
struct Section {
    start: usize,
    /// How many images they name.
    images: usize,
    /// They have nothing but images.
    is_images: bool,
}

/// Divides a text into lines with nothing but images and everything else.
fn sections(text: &str, images: &[(Range<usize>, Named)]) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    let mut images = images.iter().map(|(shown, _)| shown).peekable();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let end = start + line.len();
        let (mut count, mut done, mut has_words) = (0, start, false);
        while let Some(shown) = images.next_if(|shown| shown.start < end) {
            has_words |= !text[done..shown.start.max(done)].trim().is_empty();
            done = shown.end.clamp(done, end);
            count += 1;
        }
        has_words |= !text[done..end].trim().is_empty();
        let is_images = count > 0 && !has_words;
        match sections.last_mut() {
            Some(last) if last.is_images == is_images => last.images += count,
            _ => sections.push(Section {
                start,
                images: count,
                is_images,
            }),
        }
        start = end;
    }
    if sections.is_empty() {
        sections.push(Section {
            start: 0,
            images: images.count(),
            is_images: false,
        });
    }
    sections
}

/// Where a text has to be divided so that no block is too long.
fn ends(text: &str) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut start = 0;
    while text.len() - start > LONG_TEXT {
        let near = &text[start..text.floor_char_boundary(start + LONG_TEXT)];
        // Where a line ends anyway, nobody notices it.
        let mut places = [near.rfind('\n'), near.rfind(' ')].into_iter().flatten();
        let place = places.find(|place| *place > LONG_TEXT / 2);
        start += place.map_or(near.len(), |place| place + 1);
        ends.push(start);
    }
    ends
}

/// Which part of the source each part of some code comes from. The parser makes spaces of its line
/// ends, and leaves out what belongs to a list or a quote around it.
fn parts<'a>(code: &'a str, source: &str) -> Vec<(&'a str, Range<usize>)> {
    if code.len() == source.len() {
        return vec![(code, 0..source.len())];
    }
    let mut parts = Vec::new();
    let (mut at, mut from) = (0, 0);
    while at < code.len() {
        let (rest, written) = (&code[at..], &source[from..]);
        let both = rest.bytes().zip(written.bytes());
        let same = rest.floor_char_boundary(both.take_while(|(a, b)| a == b).count());
        let (shown, length) = if same > 0 {
            (same, same)
        } else if let (Some(line), Some(written)) =
            (rest.strip_prefix(' '), written.strip_prefix('\n'))
        {
            // Some of its indentation can be a part of the code.
            let indent = |line: &str| line.len() - line.trim_start_matches([' ', '\t', '>']).len();
            (1, 1 + indent(written).saturating_sub(indent(line)))
        } else if written.starts_with('\\') {
            // In a table, `\|` is a `|`.
            (0, 1)
        } else {
            (rest.len(), written.len())
        };
        if shown > 0 {
            parts.push((&rest[..shown], from..from + length));
        }
        (at, from) = (at + shown, from + length);
    }
    parts
}

/// A link in a text, together with everything beside it that looks like a part of the same word.
/// It goes from `start` to the end, and `after` is what's written there. `None` if nobody can say
/// yet what that is.
fn word(text: &str, start: usize, after: &str) -> Option<String> {
    let before = &text[text.ceil_char_boundary(start.saturating_sub(BESIDE))..start];
    let before = before
        .rsplit(char::is_whitespace)
        .next()
        .unwrap_or_default();
    // Marks aren't shown.
    let after =
        after[..after.floor_char_boundary(BESIDE)].replace(['\\', '*', '_', '~', '`', '['], "");
    let is_end = |it: char| !it.is_alphanumeric() && !matches!(it, '.' | '-' | '&');
    let after = after.split(is_end).next().unwrap_or_default();
    // A code such as `&#46;` can stand for anything.
    (!after.contains('&')).then(|| format!("{before}{}{after}", &text[start..]))
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |end| end + 1)
}

fn is_line_break(html: &str) -> bool {
    let name = html.trim_start_matches('<').trim_end_matches(['>', '/']);
    name.trim().eq_ignore_ascii_case("br")
}

fn alignment(alignment: pulldown_cmark::Alignment) -> Alignment {
    match alignment {
        pulldown_cmark::Alignment::Center => Alignment::Center,
        pulldown_cmark::Alignment::Right => Alignment::Right,
        pulldown_cmark::Alignment::None | pulldown_cmark::Alignment::Left => Alignment::Left,
    }
}

/// About how wide the longest word and the longest line are, as a multiple of the font's size.
pub fn widths(text: &Rich) -> (f32, f32) {
    let (mut least, mut most) = (0.0_f32, 0.0_f32);
    let (mut word, mut line) = (0.0, 0.0);
    for (at, char) in text.text().char_indices() {
        if char == '\n' {
            (word, line) = (0.0, 0.0);
            continue;
        }
        let width = styled_width(char, text.style_at(at));
        line += width;
        word = if char == ' ' { 0.0 } else { word + width };
        least = least.max(word);
        most = most.max(line);
    }
    (least, most)
}

fn styled_width(char: char, style: Style) -> f32 {
    let width = width(char);
    if style.code {
        width.max(0.55)
    } else if style.bold {
        width * 1.07
    } else {
        width
    }
}

/// How much wider a font is than the widths in [`Column`], or 1 if it isn't. `measure` knows how
/// wide a character is in the font for this style, as a multiple of the font's size.
pub fn breadth(style: Style, measure: impl Fn(char) -> Option<f32>) -> f32 {
    let samples = ["0123456789", "etaoinshrdlucm", "ETAOINSHRDLUCM"];
    let ratios = samples.iter().filter_map(|sample| {
        let real = sample.chars().map(&measure).sum::<Option<f32>>()?;
        let expected = sample.chars().map(|char| styled_width(char, style));
        Some(real / expected.sum::<f32>())
    });
    ratios.fold(1.0, f32::max)
}

fn width(char: char) -> f32 {
    match char {
        'i' | 'j' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' => 0.26,
        ' ' | 'f' | 't' | 'r' | '(' | ')' | '[' | ']' | '/' | '-' => 0.36,
        'm' | 'w' | 'M' | 'W' | '@' | '%' => 0.88,
        'A'..='Z' => 0.66,
        '\0'..'\u{300}' => 0.55,
        '\u{400}'..='\u{52F}' => 0.6,
        // Most of what's left is as wide as it's high.
        _ => 1.0,
    }
}
