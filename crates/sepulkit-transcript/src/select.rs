//! What the user has selected, and what copying it gives.
//!
//! A selection knows rows by their keys, and it knows what they said when somebody chose them. So
//! it stays right while a reply grows and other rows come and go, and it can be larger than what's
//! visible.
//!
//! A part of a single text is copied as that text, and a part of some code as code. Everything
//! larger becomes Markdown, and as far as possible it's exactly what was written.

use std::{
    ops::{Range, RangeInclusive},
    sync::Arc,
};

use unicode_segmentation::UnicodeSegmentation;

use crate::{
    call::Detail,
    diff,
    document::{Content, Document, Key, Row},
    drawings::Subject,
    markdown::{Block, Code, Kind, Table},
    rich::Rich,
};

/// A place in the text of a row, in bytes. The cells of a table follow each other with one byte
/// between them, see [`Table::cells`].
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub key: Key,
    pub at: usize,
    /// What `at` is about. The row can say something else by now.
    pub content: Arc<Content>,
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

impl Place {
    pub fn new(row: &Row, at: usize) -> Self {
        Self {
            key: row.key,
            at,
            content: row.content.clone(),
        }
    }

    /// The row and the place in its text now. `None` if the row is gone, or if the text before the
    /// place is another one. `is_end` says that something ends there.
    fn now(&self, document: &Document, is_end: bool) -> Option<(usize, usize)> {
        let index = document.find(self.key)?;
        let content = &document.rows()[index].content;
        if Arc::ptr_eq(content, &self.content) {
            return Some((index, self.at));
        }
        let (number, old, start) = text_at(&self.content, self.at)?;
        let (new, new_start) = text(content, number)?;
        let at = new.moved(old, self.at.saturating_sub(start), is_end)?;
        Some((index, new_start + at))
    }
}

impl Selection {
    /// `None` if the place doesn't exist any more.
    pub fn new(document: &Document, place: Place, unit: Unit) -> Option<Self> {
        let (index, at) = place.now(document, false)?;
        let row = &document.rows()[index];
        let around = around(&row.content, at, unit);
        Some(Self {
            unit,
            start: (Place::new(row, around.start), Place::new(row, around.end)),
            end: Place::new(row, at),
        })
    }

    pub fn all(document: &Document) -> Option<Self> {
        let rows = document.rows();
        // Code that's only a picture at the moment is still text for whoever copies it.
        let is_code = |row: &Row| matches!(row.subject.as_deref(), Some(Subject::Code { .. }));
        let has_text = |row: &&Row| length(&row.content) > 0 || is_code(row);
        let mut texts = rows.iter().filter(has_text);
        let first = texts.next()?;
        let last = texts.next_back().unwrap_or(first);
        let start = Place::new(first, 0);
        Some(Self {
            unit: Unit::Character,
            start: (start.clone(), start),
            end: Place::new(last, length(&last.content)),
        })
    }

    /// The other end is here now.
    pub fn extend(&mut self, place: Place) {
        self.end = place;
    }

    /// `None` if it's empty, or if one of its ends isn't there any more.
    pub fn resolve(&self, document: &Document) -> Option<Selected> {
        let start = self.start.0.now(document, false)?;
        let stop = self.start.1.now(document, true)?;
        // It can be before the start, so nobody knows yet which of the two it is.
        let end = |is_end: bool| {
            let (index, at) = self.end.now(document, is_end)?;
            let around = around(&document.rows()[index].content, at, self.unit);
            Some((index, if is_end { around.end } else { around.start }))
        };
        let selected = Selected {
            start: start.min(end(false)?),
            end: stop.max(end(true)?),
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
        let (first, last) = (self.start.0, self.end.0);
        let mut chunks = Vec::new();
        let mut index = first;
        while index <= last {
            match document.written(index) {
                // Whoever wants more than a part of a drawing gets what the model has written there.
                Some((drawing, code)) if first < drawing.start || drawing.end <= last => {
                    index = drawing.end;
                    chunks.push(Chunk::Written(code));
                }
                _ => {
                    chunks.push(Chunk::Row(index));
                    index += 1;
                }
            }
        }
        let parts = chunks.iter().flat_map(|chunk| match chunk {
            Chunk::Row(index) => {
                let row = &document.rows()[*index];
                let part = self.part(*index, &row.content);
                // Some have no text of their own, but mean something in Markdown.
                let part = part.or_else(|| has_meaning(&row.content).then_some(0..0));
                Vec::from_iter(part.map(|part| (row, part)))
            }
            Chunk::Written(code) => {
                let rows = code.iter();
                rows.map(|row| (row, 0..length(&row.content))).collect()
            }
        });
        copy(&parts.collect::<Vec<Part>>())
    }
}

/// What a selection has.
enum Chunk {
    /// By its number.
    Row(usize),
    /// Code that's shown in another way.
    Written(Vec<Row>),
}

fn has_meaning(content: &Content) -> bool {
    match content {
        Content::Block { block, .. } => matches!(block.kind, Kind::Rule),
        Content::Detail(Detail::Fold(_)) => true,
        Content::Detail(Detail::Undo(offer)) => offer.edge.is_some_and(|edge| edge.has_gap),
        // It's an empty line between others.
        Content::Prompt(prompt) => prompt.text.is_empty() && !(prompt.is_first && prompt.is_last),
        _ => false,
    }
}

/// How long the text of a row is.
pub fn length(content: &Content) -> usize {
    match content {
        Content::View(view) => view.length(),
        Content::Block { block, .. } => match &block.kind {
            Kind::Table(table) => table.length(),
            _ => block.text().map_or(0, |text| text.text().len()),
        },
        content => content.text().map_or(0, |text| text.text().len()),
    }
}

/// All texts of a row, and where they start.
pub fn texts(content: &Content) -> Vec<(usize, &Rich)> {
    match content {
        Content::View(view) => {
            let texts = view.texts().iter();
            texts.map(|text| (text.start, &text.rich)).collect()
        }
        Content::Block { block, .. } if let Kind::Table(table) = &block.kind => {
            table.cells().map(|cell| (cell.start, cell.text)).collect()
        }
        content => content.text().map(|text| (0, text)).into_iter().collect(),
    }
}

/// One of the texts of a row, and where it starts. Only tables and views have several.
fn text(content: &Content, number: usize) -> Option<(&Rich, usize)> {
    if let Content::View(view) = content {
        let text = view.texts().get(number)?;
        return Some((&text.rich, text.start));
    }
    if let Content::Block { block, .. } = content
        && let Kind::Table(table) = &block.kind
    {
        let cell = table.cells().nth(number)?;
        return Some((cell.text, cell.start));
    }
    let text = content.text().filter(|_| number == 0)?;
    Some((text, 0))
}

/// The text at a place, with its number and its start.
fn text_at(content: &Content, at: usize) -> Option<(usize, &Rich, usize)> {
    if let Content::View(view) = content {
        let number = view.text_at(at)?;
        let text = &view.texts()[number];
        return Some((number, &text.rich, text.start));
    }
    if let Content::Block { block, .. } = content
        && let Kind::Table(table) = &block.kind
    {
        let mut cells = table.cells().enumerate();
        let (number, cell) = cells.find(|(_, cell)| at <= cell.end())?;
        return Some((number, cell.text, cell.start));
    }
    Some((0, content.text()?, 0))
}

/// What belongs together around a place.
fn around(content: &Content, at: usize, unit: Unit) -> Range<usize> {
    let Some((number, text, start)) = text_at(content, at) else {
        return at..at;
    };
    let is_code = match content {
        Content::View(view) => view.texts()[number].is_code,
        content => is_code(content),
    };
    let text = text.text();
    let at = text.floor_char_boundary(at.saturating_sub(start));
    let range = match unit {
        Unit::Character => at..at,
        Unit::Word => word(text, at, is_code),
        Unit::Line if is_code => {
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

/// All of a piece of code, of what a command has printed or of a diff, by its first row.
pub fn whole_box(document: &Document, first: usize) -> String {
    if let Some((_, code)) = document.written(first) {
        return whole_code(&code);
    }
    let last = document.end_of_box(first);
    whole(document, first..=last)
}

/// The last thing that the agent has said in a turn, without what it has done before that. `end` is a
/// row below it.
pub fn whole_answer(document: &Document, end: usize) -> String {
    let rows = document.rows();
    let is_said = |index: &usize| match &*rows[*index].content {
        Content::Block { is_thought, .. } => !is_thought,
        // An extension can draw code that's in there. What tools have drawn is something else.
        Content::Drawn(drawn) => drawn.shows_code.is_some(),
        Content::View(_) => document.written(*index).is_some(),
        _ => false,
    };
    let is_other_turn = |index: &usize| {
        let content = &*rows[*index].content;
        matches!(content, Content::Prompt(_) | Content::Footer(_))
    };
    let of_turn = (0..end).rev().take_while(|index| !is_other_turn(index));
    let mut said = of_turn
        .skip_while(|index| !is_said(index))
        .take_while(is_said);
    let Some(last) = said.next() else {
        return String::new();
    };
    let first = said.last().unwrap_or(last);
    whole(document, first..=last)
}

fn whole(document: &Document, rows: RangeInclusive<usize>) -> String {
    let (first, last) = rows.into_inner();
    let selected = Selected {
        start: (first, 0),
        end: (last, length(&document.rows()[last].content)),
    };
    selected.copy(document)
}

/// All of some code, by its rows.
fn whole_code(rows: &[Row]) -> String {
    let parts = rows.iter().map(|row| (row, 0..length(&row.content)));
    join_code(&parts.collect::<Vec<Part>>())
}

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
            _ => block.continues,
        },
        (Content::Detail(_), Content::Detail(detail)) => detail.goes_on() == Some(true),
        _ => false,
    }
}

/// Whether there's no empty line between the two.
fn is_close(before: &Content, content: &Content) -> bool {
    match content {
        Content::Block { block, .. } => block.is_tight,
        Content::Line(_) => matches!(before, Content::Line(_)),
        // They're rows of a list, or of a table.
        Content::View(_) => matches!(before, Content::View(_)),
        _ => false,
    }
}

/// Something that isn't copied together with anything else.
fn copy_alone(parts: &[Part]) -> String {
    let [(row, part)] = parts else {
        return match &*parts[0].0.content {
            Content::Block { block, .. } if !matches!(block.kind, Kind::Code(_)) => copy_box(parts),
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
        Content::View(view) => view.copy(part),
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
                (piece.text.written(part.clone()), piece.continues)
            }
            Content::Detail(Detail::Fold(text)) => (format!("[{}]", text.text()), false),
            // An empty line between two changes.
            Content::Detail(Detail::Undo(_)) => (String::new(), false),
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
        Content::Detail(Detail::Diff { .. } | Detail::Undo(_))
            if parts.len() > 1 || is_diff(row) =>
        {
            let mut lines = String::new();
            for (row, part) in parts {
                match &*row.content {
                    Content::Detail(Detail::Diff { piece, .. }) => {
                        add_diff_lines(piece, part, &mut lines);
                    }
                    Content::Detail(Detail::Undo(offer))
                        if offer.edge.is_some_and(|edge| edge.has_gap) =>
                    {
                        if !lines.is_empty() {
                            lines.push('\n');
                        }
                        lines.push_str(diff::Change::Gap.sign());
                    }
                    _ => {}
                }
            }
            in_fence(&lines, "diff")
        }
        Content::View(view) => view.copy(part),
        Content::Detail(Detail::Code { .. }) => in_fence(&join_code(parts), ""),
        Content::Detail(Detail::Want(_, text) | Detail::Change(text)) => {
            format!("- {}", text.markdown(part.clone()))
        }
        Content::Detail(Detail::Quote(text)) => format!("> {}", text.markdown(part.clone())),
        content => content
            .text()
            .map_or(String::new(), |text| text.markdown(part.clone())),
    }
}

fn is_diff(row: &Row) -> bool {
    matches!(&*row.content, Content::Detail(Detail::Diff { .. }))
}

fn copy_block(block: &Block, parts: &[Part]) -> String {
    match &block.kind {
        Kind::Rule => "---".to_owned(),
        Kind::Text(_) | Kind::Heading(..) => {
            let mut markdown = String::new();
            for (row, part) in parts {
                let Some(text) = row.content.text() else {
                    continue;
                };
                if *part == (0..text.text().len()) {
                    markdown.push_str(text.source());
                    continue;
                }
                if part.start == 0 {
                    markdown.push_str(text.lead());
                }
                markdown.push_str(&text.markdown(part.clone()));
                if part.end == text.text().len() {
                    markdown.push_str(text.tail());
                }
            }
            markdown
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

/// Adds the lines of a diff that this touches, with their signs.
fn add_diff_lines(piece: &diff::Piece, part: &Range<usize>, lines: &mut String) {
    for (index, line) in piece.lines.iter().enumerate() {
        if line.range.start > part.end || line.range.end < part.start {
            continue;
        }
        let continues = index == 0 && piece.continues && !lines.is_empty();
        if !continues {
            if !lines.is_empty() {
                lines.push('\n');
            }
            lines.push_str(line.change.sign());
        }
        lines.push_str(&piece.text.written(line.range.clone()));
    }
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

    pub fn length(&self) -> usize {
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
