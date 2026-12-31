//! Markdown that's written bit by bit, as blocks to show.
//!
//! The text is split into segments at places where nothing that follows can change what came
//! before. Only the last segment is parsed again when more text arrives. So a long reply doesn't
//! get slower as it grows, and what's done stays exactly as it is.
//!
//! What's still being written is shown as if its marks were complete. So `**bo` is bold at once,
//! and a line that could still become anything, such as `-`, waits until that's clear.
//!
//! Some things are different from what a browser would show, because agents write for people who
//! read along, and because nothing may be hidden:
//!
//! - A line end is a line end.
//! - HTML is shown as it's written, except for `<br>`.
//! - Pictures are links, unless the host has found them. Then they can take the place of the link.
//! - Links by reference (`[text][1]`) and their definitions are shown as they're written.

use std::{ops::Range, sync::Arc};

use sepulkit_highlight::{Language, State};

use crate::{code, rich::Rich, safe};

mod build;
mod lines;
pub mod prompt;
mod unfinished;

pub use build::breadth;
pub(crate) use build::widths;
use lines::Start;

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub kind: Kind,
    /// Everything it's in, from the outside to the inside.
    pub nest: Vec<Nest>,
    /// How many of these contain the block before it, too.
    pub shared: usize,
    /// If a list item starts with it. There can be several, as in `- 1. text`.
    pub markers: Vec<Marker>,
    /// There's no empty line before it.
    pub is_tight: bool,
    /// It's the next part of a text that has several blocks, because it's too long, or because there
    /// are images in it.
    pub continues: bool,
    /// The images that it names.
    pub images: Vec<Named>,
    /// There's nothing else in it than those.
    pub is_images: bool,
}

/// An image that a text names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    /// As the parser has understood it. That's how the host finds it, too.
    pub address: String,
    /// What it shows, in words. It can be empty.
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Text(Rich),
    Heading(u8, Rich),
    Code(Code),
    Table(Table),
    Rule,
}

/// A block of code, or a piece of a long one.
#[derive(Clone, Debug, PartialEq)]
pub struct Code {
    pub fence: Arc<Fence>,
    pub text: Rich,
    /// Its first line started in the piece before.
    pub continues: bool,
    pub is_first: bool,
    pub is_last: bool,
}

/// What surrounds a block of code.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fence {
    /// What's behind the backticks. The first word is usually a language.
    pub info: String,
    /// The line before the code, and the line after it.
    pub opening: String,
    pub closing: String,
    /// What each line starts with, because the code is in a list or a quote.
    pub indent: String,
}

/// A table, or some rows of a long one.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub columns: Arc<[Column]>,
    /// If this has the first row, that's the head.
    pub rows: Vec<Vec<Rich>>,
    pub is_first: bool,
    pub is_last: bool,
    /// The head and the line below it, as they were written.
    pub head: Arc<str>,
    /// The other rows, one for each line.
    pub source: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Column {
    pub alignment: Alignment,
    /// The width of its longest word and of its longest line, as a multiple of the font's size.
    pub least: f32,
    pub most: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alignment {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Nest {
    Quote,
    List,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Marker {
    Bullet,
    /// With what follows it, which is `.` or `)`.
    Number(u64, char),
    Task {
        is_done: bool,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Markdown {
    /// As it arrived.
    raw: String,
    source: String,
    /// The end of the last whole line, in `raw` and in `source`. Before that, the source doesn't
    /// change any more.
    solid: (usize, usize),
    is_complete: bool,
    /// Where the first line starts that no segment has taken yet.
    next: usize,
    open: Open,
    /// The number of the last list item, if the last segment was one.
    number: Option<(u64, char)>,
    blocks: Vec<Arc<Block>>,
    /// How many blocks belong to segments that are done.
    closed: usize,
}

/// The segment that isn't done.
#[derive(Clone, Debug, Default)]
enum Open {
    #[default]
    Nothing,
    Text {
        start: usize,
        kind: Segment,
        /// The last line was empty.
        is_after_gap: bool,
    },
    /// Code that isn't in a list or a quote. Its pieces are done one by one.
    Code {
        fence: Arc<Fence>,
        language: Option<Language>,
        is_tight: bool,
        is_first: bool,
        /// Where the last piece starts, and what the code before it means for its colours.
        start: usize,
        state: State,
        continues: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Segment {
    Plain,
    /// Code without backticks.
    Indented,
    /// What belongs to the item is indented by at least this much.
    Item(usize),
    /// Code whose backticks are indented.
    Fenced {
        mark: u8,
        length: usize,
    },
}

impl Markdown {
    /// If it's not complete, there will be more, see [`Self::update`].
    pub fn new(text: &str, is_complete: bool) -> Self {
        let mut markdown = Self::default();
        markdown.grow(text, is_complete);
        markdown
    }

    pub fn blocks(&self) -> &[Arc<Block>] {
        &self.blocks
    }

    /// Only its blocks, for whoever adds nothing to it.
    pub fn as_it_is(&self) -> Self {
        Self {
            blocks: self.blocks.clone(),
            closed: self.blocks.len(),
            is_complete: true,
            ..Self::default()
        }
    }

    /// How many of them are complete, so that nothing in them changes any more.
    pub fn done(&self) -> usize {
        self.closed
    }

    /// Takes over the whole text, which has usually become longer. Returns the first block that
    /// may be different, or `None` if nothing is. Blocks that aren't different stay the same
    /// objects.
    pub fn update(&mut self, text: &str, is_complete: bool) -> Option<usize> {
        if text == self.raw && is_complete == self.is_complete {
            return None;
        }
        if self.is_complete || !text.starts_with(&self.raw) {
            let old = std::mem::take(self);
            self.grow(text, is_complete);
            keep_same(&old.blocks, &mut self.blocks);
            return Some(0);
        }
        let start = self.closed;
        let old = self.blocks.split_off(start);
        self.grow(text, is_complete);
        keep_same(&old, &mut self.blocks[start..]);
        Some(start)
    }

    fn grow(&mut self, text: &str, is_complete: bool) {
        self.raw.push_str(&text[self.raw.len()..]);
        self.is_complete = is_complete;
        self.source.truncate(self.solid.1);
        let end = self.raw.rfind('\n').map_or(0, |end| end + 1);
        self.source
            .push_str(&safe::text(&self.raw[self.solid.0..end]));
        self.solid = (end, self.source.len());
        let mut rest = &self.raw[end..];
        if !is_complete {
            rest = safe::clear_part(rest);
        }
        self.source.push_str(&safe::text(rest));

        while let Some(end) = self.source[self.next..].find('\n') {
            let line = self.next..self.next + end;
            self.next = line.end + 1;
            self.take_line(line);
        }
        let end = self.source.len();
        if !is_complete {
            self.show_open();
        } else {
            if self.next < end {
                let last = self.next..end;
                self.next = end;
                self.take_line(last);
            }
            self.close(end);
        }
    }

    /// Looks at a whole line, without its end.
    fn take_line(&mut self, range: Range<usize>) {
        let line = &self.source[range.clone()];
        let is_empty = line.trim().is_empty();
        if let Open::Code { fence, .. } = &self.open {
            let mark = fence.closing.as_bytes()[0];
            if lines::ends_fence(line, mark, fence.closing.len()) {
                self.close_code(range.start.saturating_sub(1));
            }
            return;
        }
        let start = lines::start(line);
        let begins = match &mut self.open {
            Open::Text {
                kind: Segment::Fenced { mark, length },
                ..
            } => {
                if lines::ends_fence(line, *mark, *length) {
                    self.close_text(range.end);
                }
                return;
            }
            Open::Text { is_after_gap, .. } if is_empty => {
                *is_after_gap = true;
                return;
            }
            _ if is_empty => return,
            Open::Text {
                kind, is_after_gap, ..
            } => {
                let was_gap = std::mem::take(is_after_gap);
                let indent = lines::indent(line);
                match kind {
                    Segment::Item(content) => {
                        indent < *content && (was_gap || start != Start::Nothing)
                    }
                    Segment::Indented => indent < 4,
                    _ => was_gap || start.interrupts(),
                }
            }
            _ => true,
        };
        if !begins {
            return;
        }
        self.close(range.start);
        let is_tight = is_tight(&self.source[..range.start]);
        let line = &self.source[range.clone()];
        self.open = match start {
            Start::Fence {
                length, indent: 0, ..
            } => {
                let (marks, info) = line.trim_end().split_at(length);
                let fence = Fence::new(info, line.trim_end(), marks, String::new());
                let language = Language::named(info);
                Open::Code {
                    fence: Arc::new(fence),
                    language,
                    is_tight,
                    is_first: true,
                    start: range.end + 1,
                    state: State::default(),
                    continues: false,
                }
            }
            start => Open::Text {
                start: range.start,
                kind: match start {
                    Start::Fence { mark, length, .. } => Segment::Fenced { mark, length },
                    Start::Item { content, .. } => Segment::Item(content),
                    _ if lines::indent(line) >= 4 => Segment::Indented,
                    _ => Segment::Plain,
                },
                is_after_gap: false,
            },
        };
    }

    /// Whatever is open ends here.
    fn close(&mut self, end: usize) {
        match self.open {
            Open::Nothing => {}
            Open::Text { .. } => self.close_text(end),
            // Its last line has an end.
            Open::Code { .. } => self.close_code(self.source[..end].trim_suffix('\n').len()),
        }
    }

    fn close_text(&mut self, end: usize) {
        if let Open::Text { start, .. } = std::mem::take(&mut self.open) {
            let text = self.source[start..end].trim_end();
            let is_tight = is_tight(&self.source[..start]);
            let built = build::build(text, text.len(), is_tight, self.number);
            self.number = built.number;
            self.blocks.extend(built.blocks.into_iter().map(Arc::new));
            self.closed = self.blocks.len();
        }
    }

    fn close_code(&mut self, end: usize) {
        self.show_code(end);
        self.open = Open::Nothing;
        self.number = None;
        self.closed = self.blocks.len();
    }

    /// Shows as much of the open segment as is clear.
    fn show_open(&mut self) {
        // Nobody has looked at the last line yet, because it isn't whole. It may also start
        // something new.
        let start = match self.open {
            Open::Nothing => self.next,
            Open::Text { start, .. } => start,
            Open::Code { .. } => {
                let last = &self.source[self.next..];
                let end = match lines::may_end_fence(last) {
                    true => self.next.saturating_sub(1),
                    false => self.source.trim_suffix('\n').len(),
                };
                return self.show_code(end);
            }
        };
        let text = &self.source[start..];
        let is_tight = is_tight(&self.source[..start]);
        let built = unfinished::build(text, is_tight, self.number);
        self.blocks.extend(built.blocks.into_iter().map(Arc::new));
    }

    /// Shows the open block of code up to here, which is where its last line ends. All its pieces
    /// but the last one are done.
    fn show_code(&mut self, end: usize) {
        let Open::Code {
            fence,
            language,
            is_tight,
            is_first,
            start,
            state,
            continues,
        } = &mut self.open
        else {
            return;
        };
        // Before the first line of code, the end is before the start.
        let text = self.source.get(*start..end).unwrap_or_default();
        let cuts = code::cut(text, *language, *state, *continues);
        let last = cuts.len() - 1;
        let from = *start;
        for (index, cut) in cuts.into_iter().enumerate() {
            self.blocks.push(Arc::new(Block {
                is_tight: *is_tight || !*is_first,
                continues: false,
                nest: Vec::new(),
                shared: 0,
                markers: Vec::new(),
                images: Vec::new(),
                is_images: false,
                kind: Kind::Code(Code {
                    fence: fence.clone(),
                    text: cut.piece.text,
                    continues: cut.piece.continues,
                    is_first: *is_first,
                    is_last: index == last,
                }),
            }));
            if index < last {
                self.closed = self.blocks.len();
                *is_first = false;
            }
            *start = from + cut.range.start;
            *state = cut.state;
            *continues = cut.piece.continues;
        }
    }
}

/// Whether what follows this text belongs closely to it.
fn is_tight(before: &str) -> bool {
    let Some(before) = before.strip_suffix('\n') else {
        return false;
    };
    let last = before.rsplit('\n').next().unwrap_or_default();
    // An empty line in a quote is empty, too.
    !last.trim_matches([' ', '\t', '>']).is_empty()
}

/// Uses the old object for each block that hasn't changed.
fn keep_same(old: &[Arc<Block>], new: &mut [Arc<Block>]) {
    for (old, new) in old.iter().zip(new) {
        if old == new {
            new.clone_from(old);
        }
    }
}

impl Fence {
    fn new(info: &str, opening: &str, closing: &str, indent: String) -> Self {
        Self {
            info: info.trim().to_owned(),
            opening: opening.to_owned(),
            closing: closing.to_owned(),
            indent,
        }
    }

    /// The first word behind the backticks, in lower case.
    pub fn language(&self) -> String {
        let first = self.info.split_whitespace().next();
        first.unwrap_or_default().to_lowercase()
    }
}

impl Block {
    /// The text of everything but tables.
    pub fn text(&self) -> Option<&Rich> {
        match &self.kind {
            Kind::Text(text) | Kind::Heading(_, text) | Kind::Code(Code { text, .. }) => Some(text),
            Kind::Table(_) | Kind::Rule => None,
        }
    }
}

#[cfg(test)]
mod tests;
