//! What the user has selected, and what copying it gives.
//!
//! A selection knows rows by their keys, so it stays right while other rows come and go, and it
//! can be larger than what's visible.
//!
//! A part of a single text is copied as that text, and a part of some code as code. Everything
//! larger becomes Markdown, and as far as possible it's exactly what was written.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::{
    call::Detail,
    diff,
    document::{Content, Document, Key, Row},
    markdown::{Block, Code, Kind, Table},
    rich::Rich,
};

/// A place in the text of a row, in bytes. The cells of a table follow each other with one byte
/// between them, see [`Table::cells`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub key: Key,
    pub at: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Character,
    Word,
    /// A line of code, or a whole paragraph.
    Line,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    unit: Unit,
    /// Both ends of what was selected first, for example a whole word.
    start: (Place, Place),
    end: Place,
}

/// The same as rows and places in them, from the first to the last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selected {
    pub start: (usize, usize),
    pub end: (usize, usize),
}

impl Selection {
    pub fn new(document: &Document, place: Place, unit: Unit) -> Self {
        let around = around(document, place, unit);
        let place_at = |at| Place { at, ..place };
        Self {
            unit,
            start: (place_at(around.start), place_at(around.end)),
            end: place,
        }
    }

    pub fn all(document: &Document) -> Option<Self> {
        let rows = document.rows();
        let mut texts = rows.iter().filter(|row| length(&row.content) > 0);
        let first = texts.next()?;
        let last = texts.next_back().unwrap_or(first);
        let start = Place {
            key: first.key,
            at: 0,
        };
        Some(Self {
            unit: Unit::Character,
            start: (start, start),
            end: Place {
                key: last.key,
                at: length(&last.content),
            },
        })
    }

    /// The other end is here now.
    pub fn extend(&mut self, place: Place) {
        self.end = place;
    }

    /// `None` if it's empty, or if one of its ends isn't there any more.
    pub fn resolve(&self, document: &Document) -> Option<Selected> {
        let find = |place: Place| {
            let row = document.find(place.key)?;
            let length = length(&document.rows()[row].content);
            Some((row, place.at.min(length)))
        };
        let around = around(document, self.end, self.unit);
        let end = |at| find(Place { at, ..self.end });
        let (start, stop) = (find(self.start.0)?, find(self.start.1)?);
        let selected = Selected {
            start: start.min(end(around.start)?),
            end: stop.max(end(around.end)?),
        };
        (selected.start < selected.end).then_some(selected)
    }
}

impl Selected {
    /// The part of this row that's selected.
    pub fn part(&self, row: usize, content: &Content) -> Option<Range<usize>> {
        if row < self.start.0 || row > self.end.0 {
            return None;
        }
        let start = if row == self.start.0 { self.start.1 } else { 0 };
        let end = match row == self.end.0 {
            true => self.end.1,
            false => length(content),
        };
        (start < end).then_some(start..end)
    }

    pub fn copy(&self, document: &Document) -> String {
        let rows = (self.start.0..=self.end.0).map(|index| (index, &document.rows()[index]));
        let parts = rows.filter_map(|(index, row)| {
            let part = self.part(index, &row.content);
            // Some have no text of their own, but mean something in Markdown.
            let part = part.or_else(|| has_meaning(&row.content).then_some(0..0));
            Some((row, part?))
        });
        copy(&parts.collect::<Vec<Part>>())
    }
}

fn has_meaning(content: &Content) -> bool {
    match content {
        Content::Block { block, .. } => matches!(block.kind, Kind::Rule),
        Content::Detail(detail) => matches!(detail, Detail::Fold(_)),
        _ => false,
    }
}

/// How long the text of a row is.
pub fn length(content: &Content) -> usize {
    match content {
        Content::Block { block, .. } => match &block.kind {
            Kind::Table(table) => table.length(),
            _ => block.text().map_or(0, |text| text.text().len()),
        },
        content => content.text().map_or(0, |text| text.text().len()),
    }
}

/// What belongs together around a place.
fn around(document: &Document, place: Place, unit: Unit) -> Range<usize> {
    let nothing = place.at..place.at;
    let Some(row) = document.find(place.key) else {
        return nothing;
    };
    let content = &document.rows()[row].content;
    let (text, start) = match &**content {
        Content::Block { block, .. } if let Kind::Table(table) = &block.kind => {
            let mut cells = table.cells();
            let cell = cells.find(|cell| place.at <= cell.end());
            match cell {
                Some(cell) => (cell.text.text(), cell.start),
                None => return nothing,
            }
        }
        content => (content.text().map_or("", |text| text.text()), 0),
    };
    let at = place.at.saturating_sub(start).min(text.len());
    let range = match unit {
        Unit::Character => at..at,
        Unit::Word => word(text, at, is_code(content)),
        Unit::Line if is_code(content) => {
            let line = text[..at].rfind('\n').map_or(0, |end| end + 1);
            line..text[at..].find('\n').map_or(text.len(), |end| at + end)
        }
        Unit::Line => 0..text.len(),
    };
    start + range.start..start + range.end
}

fn is_code(content: &Content) -> bool {
    match content {
        Content::Block { block, .. } => matches!(block.kind, Kind::Code(_)),
        Content::Detail(detail) => matches!(detail, Detail::Code { .. } | Detail::Diff { .. }),
        Content::Prompt(_) => true,
        _ => false,
    }
}

fn word(text: &str, at: usize, is_code: bool) -> Range<usize> {
    let words = text.split_word_bound_indices();
    let words = words.map(|(start, word)| start..start + word.len());
    // At the end of a line, it's the word before.
    let is_end = text[at..].chars().next().is_none_or(|char| char == '\n');
    let mut found = words.filter(|word| {
        let is_inside = word.start <= at && at < word.end;
        is_inside || is_end && word.end == at
    });
    let Some(word) = found.next_back() else {
        return at..at;
    };
    if !is_code {
        return word;
    }
    // There, `a.b` are two words.
    let is_part = |char: char| char.is_alphanumeric() || char == '_';
    let before = &text[word.start..at];
    let start = at - (before.len() - before.trim_end_matches(is_part).len());
    let after = &text[at..word.end];
    let end = at + after.len() - after.trim_start_matches(is_part).len();
    match start < end {
        true => start..end,
        false => word,
    }
}

type Part<'a> = (&'a Row, Range<usize>);

fn copy(parts: &[Part]) -> String {
    let boxes = parts.chunk_by(|(before, _), (row, _)| is_same_box(before, row));
    let boxes: Vec<&[Part]> = boxes.collect();
    if let [parts] = &boxes[..] {
        return copy_alone(parts);
    }
    let mut markdown = String::new();
    let mut before = None;
    for parts in boxes {
        let text = copy_box(parts);
        if text.is_empty() {
            continue;
        }
        let content = &*parts[0].0.content;
        if let Some(before) = before {
            let is_close = is_close(before, content) && !text.starts_with("```");
            markdown.push_str(if is_close { "\n" } else { "\n\n" });
        }
        before = Some(content);
        markdown.push_str(&text);
    }
    markdown
}

/// Whether a row continues the one before it, as pieces of the same code do.
fn is_same_box(before: &Row, row: &Row) -> bool {
    match (&*before.content, &*row.content) {
        (Content::Prompt(_), Content::Prompt(prompt)) => !prompt.is_first,
        (Content::Block { .. }, Content::Block { block, .. }) => match &block.kind {
            Kind::Code(code) => !code.is_first,
            Kind::Table(table) => !table.is_first,
            _ => false,
        },
        (Content::Detail(_), Content::Detail(detail)) => match detail {
            Detail::Code { is_first, .. } | Detail::Diff { is_first, .. } => !is_first,
            Detail::Fold(_) => true,
            Detail::Caption(_) | Detail::Note(_) | Detail::Problem(_) => false,
        },
        _ => false,
    }
}

/// Whether there's no empty line between the two.
fn is_close(before: &Content, content: &Content) -> bool {
    match content {
        Content::Block { block, .. } => block.is_tight,
        Content::Line(_) => matches!(before, Content::Line(_)),
        _ => false,
    }
}

/// Something that isn't copied together with anything else.
fn copy_alone(parts: &[Part]) -> String {
    let [(row, part)] = parts else {
        return match &*parts[0].0.content {
            Content::Block { block, .. } if let Kind::Table(_) = &block.kind => copy_box(parts),
            _ => join_code(parts),
        };
    };
    match &*row.content {
        Content::Block { block, .. } => match &block.kind {
            Kind::Table(table) => {
                let mut cells = table.cells();
                let cell = cells.find(|cell| cell.start <= part.start && part.end <= cell.end());
                match cell {
                    Some(cell) => cell
                        .text
                        .copy(part.start - cell.start..part.end - cell.start),
                    None => copy_box(parts),
                }
            }
            Kind::Code(_) => join_code(parts),
            Kind::Text(text) | Kind::Heading(_, text) => text.copy(part.clone()),
            Kind::Rule => "---".to_owned(),
        },
        content if is_code(content) => join_code(parts),
        content => content
            .text()
            .map_or(String::new(), |text| text.copy(part.clone())),
    }
}

/// The lines of the same code, as they were written.
fn join_code(parts: &[Part]) -> String {
    let mut code = String::new();
    for (index, (row, part)) in parts.iter().enumerate() {
        let (text, continues) = match &*row.content {
            Content::Prompt(prompt) => (prompt.text.written(part.clone()), prompt.continues),
            Content::Block { block, .. } => match &block.kind {
                Kind::Code(it) => (it.text.written(part.clone()), it.continues),
                _ => continue,
            },
            Content::Detail(Detail::Code {
                text, continues, ..
            }) => (text.written(part.clone()), *continues),
            Content::Detail(Detail::Diff { piece, .. }) => {
                (piece.text.written(part.clone()), false)
            }
            Content::Detail(Detail::Fold(text)) => (format!("[{}]", text.text()), false),
            _ => continue,
        };
        if index > 0 && !continues {
            code.push('\n');
        }
        code.push_str(&text);
    }
    code
}

/// The Markdown of rows that belong together.
fn copy_box(parts: &[Part]) -> String {
    let (row, part) = &parts[0];
    match &*row.content {
        // What the user has written stands out from what the agent has.
        Content::Prompt(_) => {
            let lines = join_code(parts);
            let lines = lines.split('\n').map(|line| format!("> {line}"));
            lines.collect::<Vec<_>>().join("\n")
        }
        Content::Block { block, .. } => copy_block(block, parts),
        Content::Line(line) => {
            let text = match line.code {
                Some(code) if *part == (0..line.title.text().len()) => {
                    let (verb, code) = line.title.text().split_at(code);
                    format!("{verb}{}", in_backticks(code))
                }
                _ => line.title.plain(part.clone()),
            };
            // A list of the agent usually has another mark, so this isn't a part of it.
            match line.note.is_empty() {
                true => format!("* {text}"),
                false => format!("* {text} ({})", line.note),
            }
        }
        Content::Detail(Detail::Diff { .. }) => {
            let mut lines = Vec::new();
            for (row, part) in parts {
                if let Content::Detail(Detail::Diff { piece, .. }) = &*row.content {
                    lines.extend(diff_lines(piece, part));
                }
            }
            in_fence(&lines.join("\n"), "diff")
        }
        Content::Detail(Detail::Code { .. }) => in_fence(&join_code(parts), ""),
        content => content
            .text()
            .map_or(String::new(), |text| text.markdown(part.clone())),
    }
}

fn copy_block(block: &Block, parts: &[Part]) -> String {
    let part = &parts[0].1;
    match &block.kind {
        Kind::Rule => "---".to_owned(),
        Kind::Text(text) | Kind::Heading(_, text) => {
            if *part == (0..text.text().len()) {
                return text.source().to_owned();
            }
            let marks = if part.start == 0 { text.lead() } else { "" };
            format!("{marks}{}", text.markdown(part.clone()))
        }
        Kind::Code(code) => copy_code(code, parts),
        Kind::Table(table) => {
            let mut lines = vec![table.head.to_string()];
            for (row, part) in parts {
                let Content::Block { block, .. } = &*row.content else {
                    continue;
                };
                if let Kind::Table(table) = &block.kind {
                    lines.extend(table.touched(part).map(str::to_owned));
                }
            }
            lines.join("\n")
        }
    }
}

fn copy_code(code: &Code, parts: &[Part]) -> String {
    let text = join_code(parts);
    let fence = &code.fence;
    let opening = std::iter::once(&*fence.opening);
    let lines = opening.chain(text.split('\n')).chain([&*fence.closing]);
    let mut lines: Vec<String> = lines
        .map(|line| match line.is_empty() {
            true => String::new(),
            false => format!("{}{line}", fence.indent),
        })
        .collect();
    if text.is_empty() {
        lines.remove(1);
    }
    lines.join("\n")
}

/// The lines of a diff that this touches, with their signs.
fn diff_lines(piece: &diff::Piece, part: &Range<usize>) -> Vec<String> {
    let lines = piece
        .lines
        .iter()
        .filter(|line| line.range.start <= part.end && part.start <= line.range.end);
    let lines = lines.map(|line| {
        let text = piece.text.written(line.range.clone());
        format!("{}{text}", line.change.sign())
    });
    lines.collect()
}

fn in_backticks(code: &str) -> String {
    match code.contains('`') {
        true => format!("`` {code} ``"),
        false => format!("`{code}`"),
    }
}

/// Code between marks that don't occur in it.
fn in_fence(code: &str, name: &str) -> String {
    let lines = code.lines().map(|line| {
        let line = line.trim_start();
        line.len() - line.trim_start_matches('`').len()
    });
    let marks = "`".repeat(lines.max().unwrap_or(0).max(2) + 1);
    format!("{marks}{name}\n{code}\n{marks}")
}

/// A cell of a table, and where it starts in the text of the table.
pub struct Cell<'a> {
    pub row: usize,
    pub column: usize,
    pub start: usize,
    pub text: &'a Rich,
}

impl Cell<'_> {
    pub fn end(&self) -> usize {
        self.start + self.text.text().len()
    }
}

impl Table {
    /// All cells, row by row.
    pub fn cells(&self) -> impl Iterator<Item = Cell<'_>> {
        let mut start = 0;
        let rows = self.rows.iter().enumerate();
        let cells = rows.flat_map(|(row, cells)| {
            let cells = cells.iter().enumerate();
            cells.map(move |(column, text)| (row, column, text))
        });
        cells.map(move |(row, column, text)| {
            let cell = Cell {
                row,
                column,
                start,
                text,
            };
            start = cell.end() + 1;
            cell
        })
    }

    fn length(&self) -> usize {
        self.cells().last().map_or(0, |cell| cell.end())
    }

    /// The sources of all rows that this touches, except for the head.
    fn touched(&self, part: &Range<usize>) -> impl Iterator<Item = &str> {
        let is_touched = |cell: &Cell| cell.start <= part.end && part.start <= cell.end();
        let touched = self.cells().filter(is_touched).map(|cell| cell.row);
        let (first, last) = touched.fold((usize::MAX, 0), |(first, last), row| {
            (first.min(row), last.max(row))
        });
        let head = usize::from(self.is_first);
        let rows = self.source.iter().enumerate();
        rows.filter(move |(row, _)| (first..=last).contains(&(row + head)))
            .map(|(_, source)| source.as_str())
    }
}

#[cfg(test)]
mod tests;
