//! What extensions draw: panels, what the user sees of their tools, and blocks of code.
//!
//! An extension describes a tree of [`Part`]s. A [`Sheet`] has the same as rows. Lists, Markdown and
//! code are divided, so that only what's visible has to be drawn. What's side by side stays together
//! in a [`View`].
//!
//! Making a sheet takes a while, because all texts go through [`safe`], code gets its colours and
//! pictures are decoded. So it's better done on another thread than the one of the window.

use std::{
    collections::{BTreeMap, HashMap},
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    sync::{Arc, LazyLock},
};

use sepulkit_highlight::Language;
use sepulkit_link::extensions::parts::{self, Column as Head};
pub use sepulkit_link::extensions::parts::{Align, Lines, Part, Style, Tone};

use crate::{
    call::{Detail, Role, open_file},
    code, diff,
    document::{Content, Frame, Gap, Key, Row, block_gap},
    link::{self, Link, Target},
    markdown::{self, Alignment, Block, Column, Markdown},
    rich::{Rich, Writer},
    safe,
    spot::Spot,
    words,
};

mod board;
mod drawing;
mod picture;

pub use board::{Board, Cell};
pub use drawing::{Drawing, Form, Paint, Shape};
pub use picture::Picture;
use picture::Pictures;

/// Nobody looks at more rows of a list than this, and each of them needs some memory.
const MOST_ROWS: usize = 100_000;

/// The same for a list that's beside something else, because that's drawn as a whole.
const MOST_ROWS_BESIDE: usize = 30;

/// Parts that are drawn together, as one row.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub root: Node,
    /// From the first to the last.
    texts: Vec<Text>,
    /// The rows of lists that the user can choose, by the numbers in [`Node::Entry`].
    pub entries: Vec<Entry>,
    /// Buttons, checkboxes, choices and fields, by the numbers in [`Node::Control`]. A board is here,
    /// too, if the user can do something with it.
    pub controls: Vec<Part>,
    /// By the numbers in [`Node::Board`].
    pub boards: Vec<Arc<Board>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Column {
        gap: Gap,
        children: Vec<Node>,
    },
    Row {
        gap: Gap,
        children: Vec<Node>,
    },
    Spacer,
    /// By its number in the view.
    Text {
        text: usize,
        tone: Tone,
        style: Style,
    },
    /// Of Markdown. `start` is where its text starts in the one of the row.
    Block {
        gap: Gap,
        block: Arc<Block>,
        start: usize,
    },
    Code {
        text: usize,
    },
    Diff {
        piece: diff::Piece,
        start: usize,
    },
    Picture {
        picture: Arc<Picture>,
        label: String,
    },
    Drawing(Arc<Drawing>),
    /// By its number in the view.
    Board(usize),
    /// By its number in the view.
    Control(usize),
    /// A row of a table.
    Cells {
        columns: Arc<[Column]>,
        cells: Vec<Option<Node>>,
        is_head: bool,
    },
    /// By its number in the view.
    Entry {
        entry: usize,
        inside: Box<Node>,
    },
    /// A row of a list that isn't here yet.
    Missing,
}

/// A row of a list that the user can choose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub list: Arc<str>,
    pub key: String,
}

/// One of several texts in a row.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    /// Where it starts in the text of the row. There's one byte between two of them.
    pub start: usize,
    pub rich: Rich,
    pub is_code: bool,
    /// What separates it from the one before it when both are copied.
    separator: &'static str,
}

/// Everything that an extension draws in one place, as rows.
#[derive(Clone, Debug, Default)]
pub struct Sheet {
    rows: Vec<Piece>,
    pub lists: Vec<List>,
    /// Everything that the user can do something with, by its ID: the row that it's in, and its
    /// number in there.
    controls: HashMap<String, (usize, usize)>,
    /// The boards where the user can go from cell to cell, by their IDs, from the first to the last.
    boards: Vec<String>,
    /// How many rows of lists aren't here yet.
    missing: usize,
    pictures: Pictures,
}

#[derive(Clone, Debug)]
struct Piece {
    /// It stays the same as long as the extension keeps its IDs.
    place: u64,
    gap: Gap,
    content: Arc<Content>,
}

/// Where the rows of a list are in a [`Sheet`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct List {
    pub id: Arc<str>,
    pub rows: Range<usize>,
}

impl Sheet {
    /// The user can do something in there, and rows of lists can be missing. `old` is what was there
    /// before, so that not everything has to be made again.
    pub fn live(part: Part, old: Option<&Self>) -> Self {
        Self::new(part, true, old)
    }

    /// It never changes, and it's only there to look at.
    pub fn still(part: Part) -> Self {
        Self::new(part, false, None)
    }

    fn new(part: Part, is_live: bool, old: Option<&Self>) -> Self {
        let mut divider = Divider {
            sheet: Self::default(),
            old,
            is_live,
        };
        divider.divide(part, 0, Gap::None);
        divider.sheet
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// For a [`Document`](crate::document::Document) that has nothing else.
    pub fn rows(&self) -> Vec<Row> {
        let rows = self.pieces().map(|(place, gap, content)| Row {
            key: Key::of_part(place),
            gap,
            level: 0,
            frame: Frame::None,
            subject: None,
            is_wanted: false,
            content,
        });
        rows.collect()
    }

    /// Where each row is, the space above it, and what's in it.
    pub(crate) fn pieces(&self) -> impl Iterator<Item = (u64, Gap, Arc<Content>)> {
        let rows = self.rows.iter();
        rows.map(|piece| (piece.place, piece.gap, piece.content.clone()))
    }

    /// About how much memory it needs.
    pub(crate) fn memory(&self) -> usize {
        let rows = self.rows.iter().map(|piece| {
            let text = match &*piece.content {
                Content::View(view) => view.length(),
                content => content.text().map_or(0, |text| text.text().len()),
            };
            // Text comes with its styles, and with what was written instead of it.
            1_000 + 3 * text
        });
        rows.sum::<usize>() + self.pictures.memory()
    }

    /// A button, a checkbox, a choice or a field, and the row that it's in.
    pub fn control(&self, id: &str) -> Option<(Key, &Part)> {
        let (row, number) = self.controls.get(id)?;
        let piece = self.rows.get(*row)?;
        let Content::View(view) = &*piece.content else {
            return None;
        };
        let key = Key::of_part(piece.place);
        Some((key, view.controls.get(*number)?))
    }

    /// The IDs of the boards where the user can go from cell to cell, from the first to the last.
    pub fn boards(&self) -> &[String] {
        &self.boards
    }

    /// Whether all rows of all lists are here.
    pub fn is_complete(&self) -> bool {
        self.missing == 0
    }

    /// The rows of lists in this part of the sheet, by the numbers that they have in their lists.
    pub fn listed(&self, rows: &Range<usize>) -> BTreeMap<String, Vec<u32>> {
        let lists = self.lists.iter().filter_map(|list| {
            let start = list.rows.start.max(rows.start);
            let end = list.rows.end.min(rows.end);
            let number = |row: usize| (row - list.rows.start) as u32;
            let listed: Vec<u32> = (start..end).map(number).collect();
            (!listed.is_empty()).then(|| (list.id.to_string(), listed))
        });
        lists.collect()
    }

    /// Which rows of lists are missing in this part of the sheet, by the numbers that they have in
    /// their lists.
    pub fn missing(&self, rows: &Range<usize>) -> Vec<(Arc<str>, Vec<u32>)> {
        let lists = self.lists.iter().filter_map(|list| {
            let start = list.rows.start.max(rows.start);
            let end = list.rows.end.min(rows.end);
            let is_missing = |row: &usize| Arc::ptr_eq(&self.rows[*row].content, &MISSING);
            let missing = (start..end).filter(is_missing);
            let missing: Vec<u32> = missing.map(|row| (row - list.rows.start) as u32).collect();
            (!missing.is_empty()).then(|| (list.id.clone(), missing))
        });
        lists.collect()
    }
}

/// All rows that are missing are this one.
pub(crate) static MISSING: LazyLock<Arc<Content>> = LazyLock::new(|| {
    let view = View {
        root: Node::Missing,
        texts: Vec::new(),
        entries: Vec::new(),
        controls: Vec::new(),
        boards: Vec::new(),
    };
    Arc::new(Content::View(view))
});

// --- Dividing

struct Divider<'a> {
    sheet: Sheet,
    old: Option<&'a Sheet>,
    is_live: bool,
}

/// A list or a table.
struct Listed {
    id: String,
    /// Empty for a list.
    heads: Vec<Head>,
    total: u32,
    rows: Vec<ListedRow>,
    empty: Option<String>,
    is_selectable: bool,
}

struct ListedRow {
    index: u32,
    key: String,
    cells: Vec<Option<Part>>,
}

impl Listed {
    fn read(part: Part) -> Option<Self> {
        let mut listed = match part {
            Part::List {
                id,
                total,
                rows,
                empty,
                selectable,
            } => Self {
                id,
                heads: Vec::new(),
                total,
                rows: rows
                    .into_iter()
                    .map(|row| ListedRow {
                        index: row.index,
                        key: row.key,
                        cells: vec![row.content],
                    })
                    .collect(),
                empty,
                is_selectable: selectable,
            },
            Part::Table {
                id,
                columns,
                total,
                rows,
                empty,
                selectable,
            } => Self {
                id,
                heads: columns,
                total,
                rows: rows
                    .into_iter()
                    .map(|row| ListedRow {
                        index: row.index,
                        key: row.key,
                        cells: row.cells,
                    })
                    .collect(),
                empty,
                is_selectable: selectable,
            },
            _ => return None,
        };
        listed.rows.sort_by_key(|row| row.index);
        Some(listed)
    }
}

/// Where something is. `what` tells it apart from its neighbours.
fn inside(place: u64, what: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    (place, what).hash(&mut hasher);
    hasher.finish()
}

impl Divider<'_> {
    fn add(&mut self, place: u64, gap: Gap, content: Content) {
        if let Content::View(view) = &content {
            let row = self.sheet.rows.len();
            for (number, control) in view.controls.iter().enumerate() {
                if let Some(id) = control.id() {
                    self.sheet.controls.insert(id.to_owned(), (row, number));
                    if let Part::Board(_) = control {
                        self.sheet.boards.push(id.to_owned());
                    }
                }
            }
        }
        let content = Arc::new(content);
        self.sheet.rows.push(Piece {
            place,
            gap,
            content,
        });
    }

    fn builder(&mut self) -> Builder<'_> {
        Builder {
            texts: Vec::new(),
            entries: Vec::new(),
            controls: Vec::new(),
            boards: Vec::new(),
            separator: "",
            pictures: &mut self.sheet.pictures,
            old: self.old.map(|old| &old.pictures),
            is_live: self.is_live,
        }
    }

    fn divide(&mut self, part: Part, place: u64, gap: Gap) {
        match part {
            Part::Column {
                gap: between,
                children,
            } => {
                for (index, child) in children.into_iter().enumerate() {
                    let place = match child.id() {
                        Some(id) => inside(place, id),
                        None => inside(place, index),
                    };
                    let gap = if index == 0 { gap } else { between.into() };
                    self.divide(child, place, gap);
                }
            }
            Part::Spacer => {}
            Part::Markdown { value } => {
                for (index, block) in Markdown::new(&value, true).blocks().iter().enumerate() {
                    let gap = if index == 0 { gap } else { block_gap(block) };
                    let content = Content::Block {
                        block: block.clone(),
                        is_thought: false,
                        images: Vec::new(),
                        recordings: Vec::new(),
                    };
                    self.add(inside(place, index), gap, content);
                }
            }
            Part::Code { value, language } => {
                let language = language.as_deref().and_then(language_of);
                let pieces = code::pieces(&safe::code(&value), language);
                let last = pieces.len() - 1;
                for (index, piece) in pieces.into_iter().enumerate() {
                    let code = Detail::Code {
                        text: piece.text,
                        role: Role::File,
                        continues: piece.continues,
                        is_first: index == 0,
                        is_last: index == last,
                    };
                    let gap = if index == 0 { gap } else { Gap::None };
                    self.add(inside(place, index), gap, Content::Detail(code));
                }
            }
            Part::Diff {
                before,
                after,
                path,
            } => {
                let mut gap = gap;
                if let Some(path) = &path {
                    let caption = Detail::Caption(open_file(path, None));
                    self.add(inside(place, "path"), gap, Content::Detail(caption));
                    gap = Gap::Small;
                }
                let language = path.as_deref().and_then(Language::of_file);
                let pieces = diff::between(&before, &after, language);
                if pieces.is_empty() {
                    let note = Detail::Note(Rich::title("Nothing has changed."));
                    self.add(inside(place, "same"), gap, Content::Detail(note));
                }
                let last = pieces.len().saturating_sub(1);
                for (index, piece) in pieces.into_iter().enumerate() {
                    let diff = Detail::Diff {
                        piece,
                        is_first: index == 0,
                        is_last: index == last,
                    };
                    let gap = if index == 0 { gap } else { Gap::None };
                    self.add(inside(place, index), gap, Content::Detail(diff));
                }
            }
            part @ (Part::List { .. } | Part::Table { .. }) => {
                if let Some(listed) = Listed::read(part) {
                    self.divide_list(listed, place, gap);
                }
            }
            part => {
                let mut builder = self.builder();
                let node = builder.node(part);
                let view = builder.finish(node);
                self.add(place, gap, Content::View(view));
            }
        }
    }

    fn divide_list(&mut self, listed: Listed, place: u64, mut gap: Gap) {
        let Listed {
            id,
            heads,
            total,
            rows,
            empty,
            is_selectable,
        } = listed;
        let id: Arc<str> = id.into();
        let mut widths = Widths::new(&heads);
        let mut made = Vec::with_capacity(rows.len());
        for ListedRow { index, key, cells } in rows {
            let mut builder = self.builder();
            let cells = builder.cells(cells, &mut widths);
            made.push((index, key, cells, builder.finish(Node::Missing)));
        }
        let columns = widths.finish();
        if !heads.is_empty() {
            let mut builder = self.builder();
            let head = builder.head(&heads, &columns);
            let view = builder.finish(head);
            self.add(inside(place, "head"), gap, Content::View(view));
            gap = Gap::None;
        }
        if total == 0 {
            let note = plain(&empty.unwrap_or_default(), Style::Body);
            if !note.is_empty() {
                let note = Content::Detail(Detail::Note(note));
                self.add(inside(place, "empty"), gap, note);
            }
            return;
        }

        let first = self.sheet.rows.len();
        let is_live = self.is_live;
        let shown = (total as usize).min(MOST_ROWS);
        let mut made = made.into_iter().peekable();
        let between = match (heads.is_empty(), is_selectable && is_live) {
            // These have space of their own.
            (true, true) | (false, _) => Gap::None,
            (true, false) => Gap::Small,
        };
        let mut next = 0;
        while next < shown {
            let gap = if next == 0 { gap } else { between };
            let here = |(index, ..): &(u32, _, _, _)| *index as usize <= next || !is_live;
            let Some((_, key, mut cells, mut view)) = made.next_if(here) else {
                if !is_live {
                    break;
                }
                let piece = Piece {
                    place: inside(place, ("missing", next)),
                    gap,
                    content: MISSING.clone(),
                };
                self.sheet.rows.push(piece);
                self.sheet.missing += 1;
                next += 1;
                continue;
            };
            let place = inside(place, &key);
            view.root = match heads.is_empty() {
                true => cells.pop().flatten().unwrap_or(Node::Spacer),
                false => Node::Cells {
                    columns: columns.clone(),
                    cells,
                    is_head: false,
                },
            };
            if is_selectable && is_live {
                let entry = view.entries.len();
                let list = id.clone();
                view.entries.push(Entry { list, key });
                let inside = Box::new(view.root);
                view.root = Node::Entry { entry, inside };
            }
            self.add(place, gap, Content::View(view));
            next += 1;
        }
        let rows = first..self.sheet.rows.len();
        if (total as usize) > rows.len() {
            let more = words::count(total as usize - rows.len(), "more row", "more rows");
            let note = Detail::Note(Rich::title(&format!("… and {more}")));
            self.add(inside(place, "more"), Gap::Small, Content::Detail(note));
        }
        self.sheet.lists.push(List { id, rows });
    }
}

// --- What stays together

struct Builder<'a> {
    texts: Vec<Text>,
    entries: Vec<Entry>,
    controls: Vec<Part>,
    boards: Vec<Arc<Board>>,
    /// What separates the next text from the last one.
    separator: &'static str,
    pictures: &'a mut Pictures,
    old: Option<&'a Pictures>,
    is_live: bool,
}

impl Builder<'_> {
    fn finish(self, root: Node) -> View {
        View {
            root,
            texts: self.texts,
            entries: self.entries,
            controls: self.controls,
            boards: self.boards,
        }
    }

    /// Returns its number.
    fn text(&mut self, rich: Rich, is_code: bool) -> usize {
        self.texts.push(Text {
            start: self.next_start(),
            rich,
            is_code,
            separator: self.separator,
        });
        self.separator = " ";
        self.texts.len() - 1
    }

    fn next_start(&self) -> usize {
        self.texts.last().map_or(0, |last| last.end() + 1)
    }

    fn plain(&mut self, text: &str, tone: Tone, style: Style) -> Node {
        let text = self.text(plain(text, style), style == Style::Code);
        Node::Text { text, tone, style }
    }

    fn children(&mut self, children: Vec<Part>, separator: &'static str) -> Vec<Node> {
        let mut nodes = Vec::with_capacity(children.len());
        for (index, child) in children.into_iter().enumerate() {
            if index > 0 {
                self.separator = separator;
            }
            nodes.push(self.node(child));
        }
        nodes
    }

    fn node(&mut self, part: Part) -> Node {
        match part {
            Part::Column { gap, children } => Node::Column {
                gap: gap.into(),
                children: self.children(children, "\n"),
            },
            Part::Row { gap, children } => Node::Row {
                gap: gap.into(),
                children: self.children(children, " "),
            },
            Part::Spacer => Node::Spacer,
            Part::Text { value, tone, style } => self.plain(&value, tone, style),
            Part::Link { label, url } => {
                let text = self.text(linked(&label, &url), false);
                Node::Text {
                    text,
                    tone: Tone::Normal,
                    style: Style::Body,
                }
            }
            Part::Markdown { value } => self.markdown(&value),
            Part::Code { value, language } => {
                let language = language.as_deref().and_then(language_of);
                let code = safe::code(&value);
                let mut pieces = code::pieces(&code, language).into_iter();
                let first = pieces.next().map(|piece| piece.text).unwrap_or_default();
                let rest = lines(&code).saturating_sub(lines(first.text()));
                let text = self.text(first, true);
                self.with_rest(Node::Code { text }, rest)
            }
            Part::Diff {
                before,
                after,
                path,
            } => {
                let language = path.as_deref().and_then(Language::of_file);
                let mut pieces = diff::between(&before, &after, language).into_iter();
                let Some(piece) = pieces.next() else {
                    return self.plain("Nothing has changed.", Tone::Muted, Style::Small);
                };
                let rest = pieces.map(|piece| piece.lines.len()).sum();
                let start = self.next_start();
                self.text(piece.text.clone(), true);
                self.with_rest(Node::Diff { piece, start }, rest)
            }
            Part::Image {
                data, label, width, ..
            } => {
                let label = safe::line(&label);
                match self.pictures.get(&data, width, self.old) {
                    Ok(picture) => Node::Picture { picture, label },
                    Err(problem) => {
                        self.plain(&format!("{label}: {problem}"), Tone::Muted, Style::Small)
                    }
                }
            }
            Part::Drawing {
                width,
                height,
                label,
                shapes,
            } => Node::Drawing(Arc::new(Drawing::new(width, height, &label, &shapes))),
            Part::Board(part) => {
                let is_live = self.is_live && part.has_cursor();
                let control = is_live.then_some(self.controls.len());
                self.boards.push(Arc::new(Board::new(&part, control)));
                if is_live {
                    self.controls.push(Part::Board(part));
                }
                Node::Board(self.boards.len() - 1)
            }
            Part::Button { ref label, .. }
            | Part::Checkbox { ref label, .. }
            | Part::Select { ref label, .. }
            | Part::Input { ref label, .. } => match self.is_live {
                true => {
                    self.controls.push(part);
                    Node::Control(self.controls.len() - 1)
                }
                false => self.plain(label, Tone::Muted, Style::Body),
            },
            Part::List { .. } | Part::Table { .. } => match Listed::read(part) {
                Some(listed) => self.list(listed),
                None => Node::Spacer,
            },
            Part::Unknown => self.plain(
                "Something that this version of Sepulkit doesn't know",
                Tone::Muted,
                Style::Small,
            ),
        }
    }

    fn markdown(&mut self, value: &str) -> Node {
        let markdown = Markdown::new(value, true);
        let mut children = Vec::new();
        for (index, block) in markdown.blocks().iter().enumerate() {
            if index > 0 {
                self.separator = "\n";
            }
            let start = self.next_start();
            match &block.kind {
                markdown::Kind::Table(table) => {
                    for (number, cell) in table.cells().enumerate() {
                        if number > 0 {
                            self.separator = if cell.column == 0 { "\n" } else { "\t" };
                        }
                        self.text(cell.text.clone(), false);
                    }
                }
                kind => {
                    let is_code = matches!(kind, markdown::Kind::Code(_));
                    if let Some(text) = block.text() {
                        self.text(text.clone(), is_code);
                    }
                }
            }
            children.push(Node::Block {
                gap: if index == 0 {
                    Gap::None
                } else {
                    block_gap(block)
                },
                block: block.clone(),
                start,
            });
        }
        Node::Column {
            gap: Gap::None,
            children,
        }
    }

    /// Says how much isn't there, because it's drawn as a whole.
    fn with_rest(&mut self, node: Node, rest: usize) -> Node {
        if rest == 0 {
            return node;
        }
        let more = format!("… and {}", words::count(rest, "more line", "more lines"));
        self.separator = "\n";
        let more = self.plain(&more, Tone::Muted, Style::Small);
        Node::Column {
            gap: Gap::Tiny,
            children: vec![node, more],
        }
    }

    fn cells(&mut self, cells: Vec<Option<Part>>, widths: &mut Widths) -> Vec<Option<Node>> {
        let mut nodes = Vec::with_capacity(cells.len());
        for (index, cell) in cells.into_iter().enumerate() {
            if index > 0 {
                self.separator = "\t";
            }
            let node = cell.map(|cell| self.node(cell));
            if let Some(node) = &node {
                widths.add(index, self.widths(node));
            }
            nodes.push(node);
        }
        nodes
    }

    fn head(&mut self, heads: &[Head], columns: &Arc<[Column]>) -> Node {
        let mut cells = Vec::with_capacity(heads.len());
        for (index, head) in heads.iter().enumerate() {
            if index > 0 {
                self.separator = "\t";
            }
            cells.push(Some(self.plain(&head.title, Tone::Muted, Style::Small)));
        }
        Node::Cells {
            columns: columns.clone(),
            cells,
            is_head: true,
        }
    }

    /// A list that's beside something else. Only its first rows are there.
    fn list(&mut self, listed: Listed) -> Node {
        let mut widths = Widths::new(&listed.heads);
        let has_columns = !listed.heads.is_empty();
        let mut rows = Vec::new();
        let list: Arc<str> = listed.id.into();
        let mut heads = Vec::new();
        if has_columns {
            // It comes first, but how wide it is depends on the others.
            let columns = Arc::default();
            heads.push(self.head(&listed.heads, &columns));
        }
        for row in listed.rows.into_iter().take(MOST_ROWS_BESIDE) {
            self.separator = "\n";
            let cells = self.cells(row.cells, &mut widths);
            rows.push((row.key, cells));
        }
        let columns = widths.finish();
        let mut children = heads;
        if let Some(Node::Cells { columns: head, .. }) = children.first_mut() {
            head.clone_from(&columns);
        }
        let shown = rows.len();
        for (key, mut cells) in rows {
            let mut node = match has_columns {
                true => Node::Cells {
                    columns: columns.clone(),
                    cells,
                    is_head: false,
                },
                false => cells.pop().flatten().unwrap_or(Node::Spacer),
            };
            if listed.is_selectable && self.is_live {
                let entry = self.entries.len();
                let list = list.clone();
                self.entries.push(Entry { list, key });
                let inside = Box::new(node);
                node = Node::Entry { entry, inside };
            }
            children.push(node);
        }
        let rest = (listed.total as usize).saturating_sub(shown);
        self.separator = "\n";
        if rest > 0 {
            let more = format!("… and {}", words::count(rest, "more row", "more rows"));
            children.push(self.plain(&more, Tone::Muted, Style::Small));
        } else if let Some(empty) = listed.empty.filter(|_| shown == 0) {
            children.push(self.plain(&empty, Tone::Muted, Style::Body));
        }
        Node::Column {
            gap: if has_columns { Gap::None } else { Gap::Tiny },
            children,
        }
    }

    /// About how wide it is at least and at most, as a multiple of the font's size.
    fn widths(&self, node: &Node) -> (f32, f32) {
        let words = |text: &str| markdown::widths(&Rich::title(text));
        let around = |(least, most): (f32, f32), more: f32| (least + more, most + more);
        match node {
            Node::Spacer | Node::Missing => (0.0, 0.0),
            Node::Text { text, style, .. } => {
                let rich = &self.texts[*text].rich;
                let factor = match style {
                    Style::Body => 1.0,
                    Style::Heading => 1.1,
                    Style::Small => 0.85,
                    // All letters are as wide as `m`.
                    Style::Code => {
                        let lines = rich.text().lines().map(|line| line.chars().count());
                        let longest = lines.max().unwrap_or(0) as f32 * 0.55;
                        return (longest.min(12.0), longest);
                    }
                };
                let (least, most) = markdown::widths(rich);
                (least * factor, most * factor)
            }
            Node::Block { block, .. } => block.text().map_or((8.0, 30.0), markdown::widths),
            Node::Code { .. } | Node::Diff { .. } => (12.0, 40.0),
            Node::Picture { picture, .. } => (2.0, picture.width / 14.0),
            Node::Drawing(drawing) => (2.0, drawing.width / 14.0),
            Node::Board(board) => {
                let columns = self.boards[*board].columns as f32;
                (columns.min(12.0), columns * 2.0)
            }
            Node::Control(control) => match &self.controls[*control] {
                Part::Button { label, .. } => {
                    let (_, most) = words(label);
                    (most + 2.0, most + 2.0)
                }
                Part::Checkbox { label, .. } => around(words(label), 1.8),
                Part::Select { choices, .. } => {
                    let labels = choices.iter().map(|choice| words(&choice.label).1);
                    let most = labels.fold(0.0, f32::max);
                    (most.min(8.0) + 3.0, most + 3.0)
                }
                _ => (6.0, 14.0),
            },
            Node::Column { children, .. } => {
                let children = children.iter().map(|child| self.widths(child));
                children.fold((0.0, 0.0), |all, child| {
                    (f32::max(all.0, child.0), f32::max(all.1, child.1))
                })
            }
            Node::Row { children, .. } => {
                let gaps = children.len().saturating_sub(1) as f32 * 0.5;
                let children = children.iter().map(|child| self.widths(child));
                let sum =
                    children.fold((0.0, 0.0), |all, child| (all.0 + child.0, all.1 + child.1));
                around(sum, gaps)
            }
            Node::Cells { cells, .. } => {
                let cells = cells.iter().flatten().map(|cell| self.widths(cell));
                cells.fold((0.0, 0.0), |all, cell| (all.0 + cell.0, all.1 + cell.1))
            }
            Node::Entry { inside, .. } => self.widths(inside),
        }
    }
}

/// How wide the columns of a table are, as far as anybody has seen.
struct Widths(Vec<Column>);

impl Widths {
    fn new(heads: &[Head]) -> Self {
        let columns = heads.iter().map(|head| {
            let (least, most) = markdown::widths(&plain(&head.title, Style::Small));
            Column {
                alignment: match head.align {
                    Align::Left => Alignment::Left,
                    Align::Center => Alignment::Center,
                    Align::Right => Alignment::Right,
                },
                least: least * 0.9,
                most: most * 0.9,
            }
        });
        Self(columns.collect())
    }

    fn add(&mut self, column: usize, (least, most): (f32, f32)) {
        if let Some(column) = self.0.get_mut(column) {
            column.least = column.least.max(least);
            column.most = column.most.max(most);
        }
    }

    fn finish(self) -> Arc<[Column]> {
        self.0.into()
    }
}

impl From<parts::Gap> for Gap {
    fn from(gap: parts::Gap) -> Self {
        match gap {
            parts::Gap::None => Self::None,
            parts::Gap::Small => Self::Small,
            parts::Gap::Medium => Self::Medium,
            parts::Gap::Large => Self::Large,
        }
    }
}

fn plain(text: &str, style: Style) -> Rich {
    let text = text.trim_end();
    match style {
        Style::Code => Rich::literal(&safe::code(text)),
        _ => Rich::literal(&safe::text(text)),
    }
}

/// The label of a link, and where it really leads if it looks as if that was somewhere else.
fn linked(label: &str, address: &str) -> Rich {
    let label = safe::line(label);
    let target = link::target(address).filter(|target| matches!(target, Target::Address(_)));
    let Some(target) = target else {
        return Rich::title(&format!("{label} ({})", safe::line(address)));
    };
    let mut writer = Writer::default();
    writer.open(0..0, |style| style.link = true);
    writer.show(&label, 0..label.len());
    if label.is_empty() {
        writer.add(&target.short());
    } else if let Some(real) = link::surprise(&label, &target) {
        writer.add(&format!(" ({real})"));
    }
    let shown = 0..writer.end();
    writer.link(Link {
        shown,
        target,
        title: String::new(),
    });
    writer.close(label.len()..label.len());
    writer.finish(&label, 0..label.len())
}

/// By its name, or by how its files end.
fn language_of(name: &str) -> Option<Language> {
    Language::named(name).or_else(|| Language::of_file(&format!("x.{name}")))
}

fn lines(text: &str) -> usize {
    text.trim_end_matches('\n').split('\n').count()
}

// --- What's in a view

impl Text {
    pub fn end(&self) -> usize {
        self.start + self.rich.text().len()
    }
}

impl View {
    pub fn texts(&self) -> &[Text] {
        &self.texts
    }

    /// What's written in one of its parts, for people who can't see it.
    pub fn name(&self, node: &Node) -> String {
        let text = |text: &usize| self.texts[*text].rich.text().to_owned();
        let all = |nodes: &mut dyn Iterator<Item = &Node>| {
            let names = nodes.map(|node| self.name(node));
            let names: Vec<_> = names.filter(|name| !name.is_empty()).collect();
            names.join(" ")
        };
        match node {
            Node::Text { text: it, .. } | Node::Code { text: it } => text(it),
            Node::Block { block, .. } => {
                let text = block.text().map(|text| text.text().to_owned());
                text.unwrap_or_default()
            }
            Node::Diff { piece, .. } => piece.text.text().to_owned(),
            Node::Picture { label, .. } => label.clone(),
            Node::Drawing(drawing) => drawing.label.clone(),
            Node::Board(board) => self.boards[*board].label.clone(),
            Node::Column { children, .. } | Node::Row { children, .. } => all(&mut children.iter()),
            Node::Cells { cells, .. } => all(&mut cells.iter().flatten()),
            Node::Entry { inside, .. } => self.name(inside),
            Node::Spacer | Node::Control(_) | Node::Missing => String::new(),
        }
    }

    /// The number of the text at a place, or of the one after it.
    pub fn text_at(&self, at: usize) -> Option<usize> {
        let number = self.texts.partition_point(|text| text.end() < at);
        (number < self.texts.len()).then_some(number)
    }

    pub fn length(&self) -> usize {
        self.texts.last().map_or(0, Text::end)
    }

    /// Everything that the user can do something with, in the order in which they see it.
    pub fn spots(&self) -> Vec<Spot> {
        let mut spots = Vec::new();
        self.collect_spots(&self.root, &mut spots);
        spots
    }

    fn collect_spots(&self, node: &Node, spots: &mut Vec<Spot>) {
        let mut add_links = |range: Range<usize>| {
            let texts = self.texts.iter().filter(|text| range.contains(&text.start));
            spots.extend(texts.flat_map(|text| {
                let links = text.rich.links().iter();
                links.map(|link| Spot::Link(text.start + link.shown.start))
            }));
        };
        match node {
            Node::Text { text, .. } => {
                let start = self.texts[*text].start;
                add_links(start..start + 1);
            }
            Node::Block { block, start, .. } => {
                let length = match &block.kind {
                    markdown::Kind::Table(table) => table.length(),
                    _ => 0,
                };
                add_links(*start..start + length + 1);
            }
            Node::Control(control) if !is_disabled(&self.controls[*control]) => {
                spots.push(Spot::Control(*control));
            }
            Node::Board(board) => {
                let control = self.boards[*board].control;
                spots.extend(control.map(Spot::Control));
            }
            Node::Column { children, .. } | Node::Row { children, .. } => {
                for child in children {
                    self.collect_spots(child, spots);
                }
            }
            Node::Cells { cells, .. } => {
                for cell in cells.iter().flatten() {
                    self.collect_spots(cell, spots);
                }
            }
            Node::Entry { entry, inside } => {
                spots.push(Spot::Entry(*entry));
                self.collect_spots(inside, spots);
            }
            _ => {}
        }
    }

    /// What a part of its text is worth on its own.
    pub fn copy(&self, part: &Range<usize>) -> String {
        let mut copied = String::new();
        for text in &self.texts {
            let start = part.start.clamp(text.start, text.end()) - text.start;
            let end = part.end.clamp(text.start, text.end()) - text.start;
            if start >= end {
                continue;
            }
            if !copied.is_empty() {
                copied.push_str(text.separator);
            }
            copied.push_str(&match text.is_code {
                true => text.rich.written(start..end),
                false => text.rich.copy(start..end),
            });
        }
        copied
    }

    /// About how high it is, in lines.
    pub fn lines(&self) -> f32 {
        self.root.lines(self)
    }
}

pub fn is_disabled(control: &Part) -> bool {
    match control {
        Part::Button { disabled, .. }
        | Part::Checkbox { disabled, .. }
        | Part::Select { disabled, .. }
        | Part::Input { disabled, .. } => *disabled,
        _ => false,
    }
}

impl Node {
    fn lines(&self, view: &View) -> f32 {
        // About as many letters fit into a panel.
        let of = |text: &str| {
            let lines = text.split('\n').map(|line| line.len() as f32 / 50.0);
            lines.map(|share| share.ceil().max(1.0)).sum::<f32>()
        };
        match self {
            Self::Spacer => 0.0,
            Self::Missing | Self::Control(_) => 1.4,
            Self::Text { text, .. } | Self::Code { text } => of(view.texts[*text].rich.text()),
            Self::Block { block, .. } => block.text().map_or(4.0, |text| of(text.text())),
            Self::Diff { piece, .. } => piece.lines.len() as f32,
            Self::Picture { picture, .. } => picture.height / 20.0,
            Self::Drawing(drawing) => drawing.height / 20.0,
            Self::Board(board) => {
                let board = &view.boards[*board];
                let cell = (325.0 / board.columns as f32).min(60.0) * board.height;
                board.rows as f32 * cell / 20.0
            }
            Self::Column { children, .. } => {
                children.iter().map(|child| child.lines(view)).sum::<f32>()
            }
            Self::Row { children, .. } => {
                let children = children.iter().map(|child| child.lines(view));
                children.fold(1.0, f32::max)
            }
            Self::Cells { cells, .. } => {
                let cells = cells.iter().flatten().map(|cell| cell.lines(view));
                cells.fold(1.0, f32::max) + 0.4
            }
            Self::Entry { inside, .. } => inside.lines(view) + 0.3,
        }
    }
}

#[cfg(test)]
mod tests;
