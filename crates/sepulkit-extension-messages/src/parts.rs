//! What panels are made of, as data. An app draws this by itself, so it never waits for the code of
//! an extension while the user types or scrolls.
//!
//! The kinds and their fields are those of the functions in `sepulkit.d.ts`. A part that a reader
//! doesn't know becomes [`Part::Unknown`], so later versions can add some.

use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write,
};

use serde::{Deserialize, Serialize};

use crate::{Changed, Event, Place, is_false};

/// Whatever is drawn has to be quick to draw, or an extension could make the app slow without breaking any
/// other rule. Counting the parts says little, because an input takes as long as five texts. What
/// counts is how long it takes to draw them, see [`Part::drawing_time`].
pub mod limits {
    /// Everything outside of lists, in microseconds.
    pub const DRAWING: usize = 5_000;
    /// One row, in microseconds. A window of usual height shows about 30.
    pub const ROW: usize = 400;
    pub const DEPTH: usize = 16;
    /// Of one code block or one side of a diff, in bytes. Only the visible lines are drawn.
    pub const CODE: usize = 200_000;
    /// Of one `select`. Its menu has all of them, and nobody finds something in a longer one.
    pub const CHOICES: usize = 200;
    /// Of one board. It's drawn as one thing, but with more of them, nobody would see anything.
    pub const CELLS: usize = 2_500;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Part {
    Column {
        #[serde(default)]
        gap: Gap,
        children: Vec<Part>,
    },
    Row {
        #[serde(default)]
        gap: Gap,
        children: Vec<Part>,
    },
    /// Takes the rest of a row.
    Spacer,
    Text {
        value: String,
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        style: Style,
    },
    Markdown {
        value: String,
    },
    Code {
        value: String,
        /// A name or a file ending.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
    },
    Diff {
        before: String,
        after: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Always leads to `https://` or `http://`. Show where, if the label doesn't say it.
    Link {
        label: String,
        url: String,
    },
    Image {
        /// In Base64.
        data: String,
        /// Such as `image/png`.
        r#type: String,
        label: String,
        /// In pixels.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f64>,
    },
    Button {
        id: String,
        label: String,
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        disabled: bool,
        /// What to ask the user first.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirm: Option<String>,
    },
    Checkbox {
        id: String,
        label: String,
        checked: bool,
        #[serde(default)]
        disabled: bool,
    },
    Select {
        id: String,
        label: String,
        value: String,
        choices: Vec<Choice>,
        #[serde(default)]
        disabled: bool,
    },
    Input {
        id: String,
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        #[serde(default)]
        multiline: bool,
        #[serde(default)]
        disabled: bool,
        /// The extension wants to know every change, and not only what's there in the end.
        #[serde(default)]
        listens: bool,
    },
    List {
        id: String,
        /// How many rows there are. `rows` only has those that somebody has asked for.
        total: u32,
        rows: Vec<ListRow>,
        /// What to show if there are none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        empty: Option<String>,
        #[serde(default)]
        selectable: bool,
    },
    Table {
        id: String,
        columns: Vec<Column>,
        total: u32,
        rows: Vec<TableRow>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        empty: Option<String>,
        #[serde(default)]
        selectable: bool,
    },
    Drawing {
        width: f64,
        height: f64,
        label: String,
        shapes: Vec<Shape>,
    },
    Board(Board),
    /// Something that a newer version of Sepulkit has.
    #[serde(other, skip_serializing)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    #[default]
    Normal,
    Muted,
    Accent,
    Good,
    Warning,
    Bad,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Gap {
    None,
    #[default]
    Small,
    Medium,
    Large,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Style {
    #[default]
    Body,
    Heading,
    Small,
    Code,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ListRow {
    /// Its place in the whole list, from 0.
    pub index: u32,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Part>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TableRow {
    /// Its place in the whole table, from 0.
    pub index: u32,
    pub key: String,
    /// One for each column.
    pub cells: Vec<Option<Part>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Column {
    pub title: String,
    #[serde(default)]
    pub align: Align,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

/// Equal cells in rows and columns, such as for a game, a calendar or a heatmap.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Board {
    pub id: String,
    /// For people who can't see it.
    pub label: String,
    pub rows: u32,
    pub columns: u32,
    /// Most boards have many cells that look the same, so each kind of them is only here once.
    pub kinds: Vec<Cell>,
    /// The kind of each cell by its number, row by row.
    pub cells: Vec<u32>,
    #[serde(skip_serializing_if = "Lines::is_usual")]
    pub lines: Lines,
    /// There's a stronger line after so many rows and columns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups: Option<(u32, u32)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub row_labels: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub column_labels: Vec<String>,
    /// How high a cell is, as a multiple of its width.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    /// Where the cursor is, if the extension wants to say that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<Place>,
    /// Only the extension moves the cursor, so the arrows are keys like all others.
    #[serde(skip_serializing_if = "is_false")]
    pub fixed: bool,
    /// The extension wants to know where the cursor goes, about clicks, and about those with the
    /// right button.
    #[serde(skip_serializing_if = "is_false")]
    pub selects: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub clicks: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub right_clicks: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Cell {
    /// It can have several lines. It's as large as fits.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "is_false")]
    pub bold: bool,
    /// The name of a tone, or a colour such as `#ff8800`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    /// How much of the fill there is, from 0 to 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strength: Option<f64>,
    /// Up to nine small ones, three in a row. Only without a text.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// A small one at the top left.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub corner: String,
    /// What the mouse shows.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
}

/// What's between the cells of a board.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Lines {
    #[default]
    Thin,
    None,
    /// Each cell stands for itself.
    Gaps,
}

impl Lines {
    fn is_usual(&self) -> bool {
        *self == Self::default()
    }
}

impl Board {
    /// `None` if it's outside of the board.
    pub fn cell(&self, Place(row, column): Place) -> Option<&Cell> {
        if row >= self.rows || column >= self.columns {
            return None;
        }
        let number = row as usize * self.columns as usize + column as usize;
        self.kinds.get(*self.cells.get(number)? as usize)
    }

    /// Whether one of the cells can be the current one.
    pub fn has_cursor(&self) -> bool {
        self.selects || self.clicks || self.right_clicks || self.fixed
    }

    /// The keys are for the board with the highest one. They also stay there after a click on another
    /// board, such as a row of digits below a game.
    pub fn claim(&self) -> u8 {
        2 * u8::from(self.selects) + u8::from(self.fixed)
    }

    fn go(&self, cell: Place) -> Event {
        Event::Change {
            id: self.id.clone(),
            value: Changed::Cell(cell),
        }
    }

    fn check(&self) -> Result<(), Undrawable> {
        let (rows, columns) = (self.rows as usize, self.columns as usize);
        let count = rows.saturating_mul(columns);
        let id = &self.id;
        if count == 0 {
            return Err(format!("The board \"{id}\" has no cells.").into());
        }
        if count > limits::CELLS {
            return Err(Undrawable::too_much(format!(
                "The board \"{id}\" has {rows} × {columns} cells, that's {count}, and {} are \
                 possible.",
                limits::CELLS
            )));
        }
        let is_known = |kind: &u32| (*kind as usize) < self.kinds.len();
        match self.cells.len() == count && self.cells.iter().all(is_known) {
            true => Ok(()),
            false => Err(format!("The board \"{id}\" doesn't have all of its cells.").into()),
        }
    }

    /// See [`Part::drawing_time`]. Numbers are put together from digits. Every other text has to be laid
    /// out, as far as it fits into a cell, but only once for all cells that have it.
    fn drawing_time(&self) -> usize {
        const VISIBLE: usize = 60;
        let in_cells = self.kinds.iter().flat_map(|cell| {
            let texts = [&cell.text, &cell.corner];
            texts.into_iter().chain(&cell.notes)
        });
        let labels = self.row_labels.iter().chain(&self.column_labels);
        let mut known = HashSet::new();
        let texts = in_cells.chain(labels).map(|text| match text.len() {
            0 => 0,
            _ if is_number(text) || !known.insert(text) => 1,
            length => 20 + length.min(VISIBLE) * 2 / 5,
        });
        100 + self.cells.len() / 2 + texts.sum::<usize>()
    }
}

/// Whether a text only has digits and what's between them. A board puts such texts together from single
/// digits, so a thousand different ones cost hardly more than one.
pub fn is_number(text: &str) -> bool {
    let is_part = |byte: u8| byte.is_ascii_digit() || b" .,:+-/%".contains(&byte);
    text.bytes().all(is_part)
}

/// The size of a text in a drawing if its author doesn't say one.
pub const TEXT_SIZE: f64 = 12.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Shape {
    #[serde(flatten)]
    pub form: Form,
    /// The name of a tone, or a colour such as `#ff8800`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke_width: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Form {
    Rectangle {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        #[serde(default)]
        radius: f64,
    },
    Circle {
        x: f64,
        y: f64,
        radius: f64,
    },
    Line {
        points: Vec<(f64, f64)>,
        #[serde(default)]
        closed: bool,
    },
    Text {
        x: f64,
        y: f64,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<f64>,
        #[serde(default)]
        align: Align,
    },
    #[serde(other, skip_serializing)]
    Unknown,
}

/// Why something can't be drawn. The reason is for the author.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Undrawable {
    pub why: String,
    /// There's nothing wrong with it, but it has grown too large.
    pub is_too_much: bool,
}

impl Undrawable {
    fn too_much(why: String) -> Self {
        Self {
            why,
            is_too_much: true,
        }
    }
}

impl From<String> for Undrawable {
    fn from(why: String) -> Self {
        Self {
            why,
            is_too_much: false,
        }
    }
}

impl From<Undrawable> for String {
    fn from(problem: Undrawable) -> Self {
        problem.why
    }
}

impl std::fmt::Display for Undrawable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str(&self.why)
    }
}

impl Part {
    /// Reads what an extension wants to show, and checks that it isn't too much.
    pub fn read(json: &str) -> Result<Self, Undrawable> {
        let part: Self = serde_json::from_str(json).map_err(|error| {
            let error = error.to_string();
            let what = error.split(" at line ").next().unwrap_or(&error);
            format!("This can't be drawn: {what}.")
        })?;
        Check::default().part(&part, 0)?;
        let mut used = Used::default();
        used.add(&part);
        used.check(limits::DRAWING, "This")?;
        part.check_rows()?;
        Ok(part)
    }

    /// What it's called in `sepulkit.d.ts`, for one and for several.
    fn names(&self) -> (&'static str, &'static str) {
        match self {
            Self::Column { .. } => ("column", "columns"),
            Self::Row { .. } => ("row", "rows"),
            Self::Spacer => ("spacer", "spacers"),
            Self::Text { .. } => ("text", "texts"),
            Self::Markdown { .. } => ("markdown", "markdowns"),
            Self::Code { .. } => ("code", "codes"),
            Self::Diff { .. } => ("diff", "diffs"),
            Self::Link { .. } => ("link", "links"),
            Self::Image { .. } => ("image", "images"),
            Self::Button { .. } => ("button", "buttons"),
            Self::Checkbox { .. } => ("checkbox", "checkboxes"),
            Self::Select { .. } => ("select", "selects"),
            Self::Input { .. } => ("input", "inputs"),
            Self::List { .. } => ("list", "lists"),
            Self::Table { .. } => ("table", "tables"),
            Self::Drawing { .. } => ("drawing", "drawings"),
            Self::Board(_) => ("board", "boards"),
            Self::Unknown => ("unknown part", "unknown parts"),
        }
    }

    /// The rows of all lists in here, each with what's in it.
    fn check_rows(&self) -> Result<(), Undrawable> {
        match self {
            Self::Column { children, .. } | Self::Row { children, .. } => {
                children.iter().try_for_each(Self::check_rows)
            }
            Self::List { id, rows, .. } => {
                let rows = rows.iter().map(|row| row.content.iter().collect());
                check_each(id, rows)
            }
            Self::Table { id, rows, .. } => {
                let rows = rows.iter().map(|row| row.cells.iter().flatten().collect());
                check_each(id, rows)
            }
            _ => Ok(()),
        }
    }

    /// What the user does with a click, one after the other. The ID is the one of a button, or of a
    /// cell such as `grid/3/4`.
    pub fn click(&self, id: &str, right: bool) -> Vec<Event> {
        let mut places = id.rsplitn(3, '/');
        let mut number = || places.next()?.parse().ok();
        let place = number()
            .zip(number())
            .map(|(column, row)| Place(row, column));
        let board = places.next().and_then(|id| self.board(id));
        let Some((board, cell)) = board.zip(place) else {
            return vec![Event::Click { id: id.into() }];
        };
        let gone = board.selects.then(|| board.go(cell));
        // Without either, the check says why nothing can happen there.
        let clicked = (right || board.clicks || !board.selects).then(|| Event::Cell {
            id: board.id.clone(),
            cell,
            right,
        });
        gone.into_iter().chain(clicked).collect()
    }

    /// The same for a key with the name that it has in a browser.
    pub fn press(&self, key: &str) -> Vec<Event> {
        let mut board: Option<&Board> = None;
        self.each(&mut |part| {
            if let Self::Board(it) = part
                && it.has_cursor()
                && board.is_none_or(|board| board.claim() < it.claim())
            {
                board = Some(it);
            }
        });
        let cursor = board.and_then(|board| board.selected);
        let step = match key {
            "ArrowUp" => Some((-1, 0)),
            "ArrowDown" => Some((1, 0)),
            "ArrowLeft" => Some((0, -1)),
            "ArrowRight" => Some((0, 1)),
            _ => None,
        };
        if let Some((board, (down, right))) = board.filter(|it| !it.fixed).zip(step) {
            let next = match cursor {
                None => Some(Place(0, 0)),
                Some(Place(row, column)) => {
                    let row = row.checked_add_signed(down);
                    let column = column.checked_add_signed(right);
                    row.zip(column).map(|(row, column)| Place(row, column))
                }
            };
            let next = next.filter(|next| board.selects && board.cell(*next).is_some());
            return next.map(|next| board.go(next)).into_iter().collect();
        }
        let at = board.zip(cursor);
        if let Some((board, cell)) = at.filter(|(board, _)| board.clicks)
            && matches!(key, "Enter" | " ")
        {
            return vec![Event::Cell {
                id: board.id.clone(),
                cell,
                right: false,
            }];
        }
        vec![Event::Key {
            key: key.into(),
            typed: None,
            at: at.map(|(board, at)| (board.id.clone(), at)),
        }]
    }

    fn board(&self, id: &str) -> Option<&Board> {
        let mut found = None;
        self.each(&mut |part| match part {
            Self::Board(board) if board.id == id => found = Some(board),
            _ => {}
        });
        found
    }

    /// Shows all parts in here to a function, this one first.
    pub fn each<'a>(&'a self, see: &mut impl FnMut(&'a Self)) {
        see(self);
        match self {
            Self::Column { children, .. } | Self::Row { children, .. } => {
                children.iter().for_each(|child| child.each(see));
            }
            Self::List { rows, .. } => {
                let rows = rows.iter().filter_map(|row| row.content.as_ref());
                rows.for_each(|row| row.each(see));
            }
            Self::Table { rows, .. } => {
                let cells = rows.iter().flat_map(|row| row.cells.iter().flatten());
                cells.for_each(|cell| cell.each(see));
            }
            _ => {}
        }
    }

    /// What drawing it for the first time costs the thread of the window, in microseconds and
    /// without its children. Measured with GPUI on a busy PC.
    fn drawing_time(&self) -> usize {
        // Finding out how wide they are.
        let letters = |text: &str| text.len() * 2 / 5;
        let maybe = |text: &Option<String>| text.as_deref().map_or(0, letters);
        match self {
            Self::Column { .. } => 20,
            // Every child gets a box of its own.
            Self::Row { children, .. } => 20 + 20 * children.len(),
            Self::Spacer | Self::Unknown => 0,
            Self::Text { value, .. } => 50 + letters(value),
            Self::Markdown { value } => 100 + value.len() / 10,
            // Only the visible lines are drawn.
            Self::Code { .. } | Self::Diff { .. } => 300,
            Self::Link { label, url } => 60 + letters(label) + letters(url),
            Self::Image { label, .. } => 100 + letters(label),
            Self::Button { label, .. } => 70 + letters(label),
            Self::Checkbox { label, .. } => 90 + letters(label),
            Self::Select { label, value, .. } => 150 + letters(label) + letters(value),
            Self::Input {
                value, placeholder, ..
            } => 280 + maybe(value) + maybe(placeholder),
            Self::List { empty, .. } => 50 + maybe(empty),
            Self::Table { columns, empty, .. } => {
                let titles = columns.iter().map(|column| 50 + letters(&column.title));
                50 + titles.sum::<usize>() + maybe(empty)
            }
            Self::Drawing { shapes, label, .. } => {
                let shapes = shapes.iter().map(|shape| match &shape.form {
                    Form::Line { points, .. } => 5 + points.len(),
                    Form::Text { text, .. } => 50 + letters(text),
                    _ => 5,
                });
                50 + letters(label) + shapes.sum::<usize>()
            }
            Self::Board(board) => board.drawing_time(),
        }
    }

    /// The one that the author has given it.
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Button { id, .. }
            | Self::Checkbox { id, .. }
            | Self::Select { id, .. }
            | Self::Input { id, .. }
            | Self::List { id, .. }
            | Self::Table { id, .. }
            | Self::Board(Board { id, .. }) => Some(id),
            _ => None,
        }
    }

    /// This one and all that are in it, in the order in which the user sees them.
    pub fn all(&self) -> Vec<&Self> {
        let mut all = Vec::new();
        self.collect(&mut all);
        all
    }

    fn collect<'a>(&'a self, all: &mut Vec<&'a Self>) {
        all.push(self);
        match self {
            Self::Column { children, .. } | Self::Row { children, .. } => {
                children.iter().for_each(|part| part.collect(all));
            }
            Self::List { rows, .. } => {
                let parts = rows.iter().filter_map(|row| row.content.as_ref());
                parts.for_each(|part| part.collect(all));
            }
            Self::Table { rows, .. } => {
                let parts = rows.iter().flat_map(|row| row.cells.iter().flatten());
                parts.for_each(|part| part.collect(all));
            }
            _ => {}
        }
    }

    /// Whether the user can do this in here. If not, nothing happens, so whoever has no window that
    /// shows it has to say why.
    pub fn check(&self, event: &Event) -> Result<(), String> {
        let id = match event {
            Event::Click { id }
            | Event::Cell { id, .. }
            | Event::Change { id, .. }
            | Event::Submit { id, .. }
            | Event::Select { id, .. } => id,
            Event::Refresh | Event::Key { .. } => return Ok(()),
        };
        let all = self.all();
        let Some(part) = all.iter().find(|part| part.id() == Some(id)) else {
            let ids: Vec<&str> = all.iter().filter_map(|part| part.id()).collect();
            return Err(match ids.is_empty() {
                true => "There's nothing to click or to change in this panel.".into(),
                false => format!(
                    "There's no \"{id}\" in this panel. There is: {}.",
                    some(&ids)
                ),
            });
        };
        let has = |wanted: &str, all: Vec<&str>| match all.contains(&wanted) {
            true => Ok(()),
            false => Err(format!(
                "\"{id}\" doesn't have \"{wanted}\". It has: {}.",
                some(&all)
            )),
        };
        let kind = match (part, event) {
            (
                Self::Button { disabled: true, .. }
                | Self::Checkbox { disabled: true, .. }
                | Self::Select { disabled: true, .. }
                | Self::Input { disabled: true, .. },
                _,
            ) => return Err(format!("\"{id}\" is disabled at the moment.")),
            (Self::Button { .. }, Event::Click { .. })
            | (
                Self::Checkbox { .. },
                Event::Change {
                    value: Changed::Checked(_),
                    ..
                },
            )
            | (
                Self::Input { .. },
                Event::Submit { .. }
                | Event::Change {
                    value: Changed::Text(_),
                    ..
                },
            ) => return Ok(()),
            (
                Self::Select { choices, .. },
                Event::Change {
                    value: Changed::Text(value),
                    ..
                },
            ) => return has(value, choices.iter().map(|it| &*it.value).collect()),
            (
                Self::List {
                    rows,
                    selectable: true,
                    ..
                },
                Event::Select { key, .. },
            ) => return has(key, rows.iter().map(|row| &*row.key).collect()),
            (
                Self::Table {
                    rows,
                    selectable: true,
                    ..
                },
                Event::Select { key, .. },
            ) => return has(key, rows.iter().map(|row| &*row.key).collect()),
            (
                Self::Board(board),
                Event::Cell { cell, .. }
                | Event::Change {
                    value: Changed::Cell(cell),
                    ..
                },
            ) => {
                let is_wanted = match event {
                    Event::Cell { right: true, .. } => board.right_clicks,
                    Event::Cell { .. } => board.clicks || board.selects,
                    _ => board.has_cursor(),
                };
                return match board.cell(*cell) {
                    None => Err(format!(
                        "\"{id}\" has the cells from {id}/0/0 to {id}/{}/{}, and no {id}/{}/{}.",
                        board.rows - 1,
                        board.columns - 1,
                        cell.0,
                        cell.1
                    )),
                    Some(_) if is_wanted => Ok(()),
                    Some(_) => Err(format!("Nothing happens on a click like this on \"{id}\".")),
                };
            }
            (Self::Board(_), _) => {
                return Err(format!(
                    "\"{id}\" is a board. Say which cell you mean, such as {id}/0/0."
                ));
            }
            (Self::Button { .. }, _) => "a button",
            (Self::Checkbox { .. }, _) => "a checkbox",
            (Self::Select { .. }, _) => "a choice",
            (Self::Input { .. }, _) => "a field for text",
            (Self::List { selectable, .. } | Self::Table { selectable, .. }, _) if *selectable => {
                "a list in which only rows can be selected"
            }
            _ => "a list in which nothing can be selected",
        };
        Err(format!(
            "That doesn't work with \"{id}\", because it's {kind}."
        ))
    }
}

/// The first ones of these names.
fn some(names: &[&str]) -> String {
    const MOST: usize = 20;
    let first = names[..names.len().min(MOST)].join(", ");
    match names.len().saturating_sub(MOST) {
        0 => first,
        more => format!("{first} and {more} more"),
    }
}

#[derive(Default)]
struct Check<'a> {
    ids: HashSet<&'a str>,
    is_in_row: bool,
}

impl<'a> Check<'a> {
    fn part(&mut self, part: &'a Part, depth: usize) -> Result<(), Undrawable> {
        if self.is_in_row
            && let Part::List { id, .. } | Part::Table { id, .. } = part
        {
            let why =
                format!("\"{id}\" is in a row of another list. A list can't have lists in it.");
            return Err(why.into());
        }
        if depth == limits::DEPTH {
            let what = match self.is_in_row {
                true => "A row of a list",
                false => "This",
            };
            let most = limits::DEPTH;
            let why = format!("{what} has more than {most} levels.");
            return Err(Undrawable::too_much(why));
        }
        if let Some(id) = part.id()
            && !self.ids.insert(id)
        {
            return Err(format!("Two parts have the ID \"{id}\".").into());
        }
        match part {
            Part::Column { children, .. } | Part::Row { children, .. } => {
                for child in children {
                    self.part(child, depth + 1)?;
                }
            }
            Part::Select { id, choices, .. } if choices.len() > limits::CHOICES => {
                return Err(Undrawable::too_much(format!(
                    "\"{id}\" has {} choices, and a `select` can have up to {}. For more, use an \
                     `input` to search and a `list` to choose from.",
                    choices.len(),
                    limits::CHOICES
                )));
            }
            Part::Code { value, .. } => check_length(value)?,
            Part::Diff { before, after, .. } => {
                check_length(before)?;
                check_length(after)?;
            }
            Part::List { rows, .. } => {
                let contents = rows.iter().filter_map(|row| row.content.as_ref());
                self.rows(contents, depth)?;
            }
            Part::Table { rows, .. } => {
                let contents = rows.iter().flat_map(|row| row.cells.iter().flatten());
                self.rows(contents, depth)?;
            }
            Part::Board(board) => board.check()?,
            _ => {}
        }
        Ok(())
    }

    fn rows(
        &mut self,
        contents: impl Iterator<Item = &'a Part>,
        depth: usize,
    ) -> Result<(), Undrawable> {
        self.is_in_row = true;
        for content in contents {
            self.part(content, depth + 1)?;
        }
        self.is_in_row = false;
        Ok(())
    }
}

/// How long it takes to draw something.
#[derive(Default)]
struct Used {
    /// How many parts there are of each kind, and what they need together. The kind is as in
    /// [`Part::names`].
    kinds: BTreeMap<(&'static str, &'static str), (usize, usize)>,
}

impl Used {
    /// Leaves out the rows of lists, because only those are drawn that the user sees.
    fn add(&mut self, part: &Part) {
        let (count, time) = self.kinds.entry(part.names()).or_default();
        *count += 1;
        *time += part.drawing_time();
        if let Part::Column { children, .. } | Part::Row { children, .. } = part {
            children.iter().for_each(|child| self.add(child));
        }
    }

    /// Says how much is possible, so that the author doesn't have to find that out.
    fn check(&self, most: usize, what: &str) -> Result<(), Undrawable> {
        let all: usize = self.kinds.values().map(|(_, time)| time).sum();
        let largest = self.kinds.iter().max_by_key(|(_, (_, time))| *time);
        let Some((&(one, several), &(count, time))) = largest.filter(|_| all > most) else {
            return Ok(());
        };
        let others = all - time;
        let possible = most.saturating_sub(others) * count / time.max(1);
        let mut why = match (count, possible) {
            (1, _) => format!("{what} is too much to draw. Most of it is one {one}."),
            _ => format!(
                "{what} is too much to draw. It has {count} {several}, and with everything else \
                 that's there, about {possible} are possible."
            ),
        };
        let is_cell = matches!(one, "button" | "text" | "row" | "checkbox");
        if is_cell && count > 8 {
            why.push_str(" For equal cells below and beside each other, use one `board`.");
        }
        why.push_str(match what {
            _ if one == "board" => {
                " All boards together can have about 200 different texts. Numbers hardly count."
            }
            "This" => {
                " For what can get long, use `list` or `table`, because only their visible rows are \
                 drawn."
            }
            _ => " Show less in each row.",
        });
        Err(Undrawable::too_much(why))
    }
}

fn check_each<'a>(id: &str, rows: impl Iterator<Item = Vec<&'a Part>>) -> Result<(), Undrawable> {
    let what = format!("A row of \"{id}\"");
    for contents in rows {
        let mut used = Used::default();
        contents.into_iter().for_each(|part| used.add(part));
        used.check(limits::ROW, &what)?;
    }
    Ok(())
}

fn check_length(code: &str) -> Result<(), Undrawable> {
    if code.len() > limits::CODE {
        return Err(Undrawable::too_much(format!(
            "Code and diffs can have up to {} kB, and this has {} kB. Show a part of it.",
            limits::CODE / 1000,
            code.len() / 1000
        )));
    }
    Ok(())
}

impl Part {
    /// What the user has to be asked before a click, by the ID of the button.
    pub fn questions(&self) -> BTreeMap<String, String> {
        let buttons = self.all().into_iter().filter_map(|part| match part {
            Self::Button {
                id,
                confirm: Some(question),
                ..
            } => Some((id.clone(), question.clone())),
            _ => None,
        });
        buttons.collect()
    }
}

// --- As text

/// How many rows of a list the text has.
const MOST_ROWS: usize = 20;

/// Writes a panel as text, for an agent or a terminal. Whatever can be touched has its ID behind it.
pub fn as_text(part: &Part) -> String {
    let mut lines = Vec::new();
    write(part, &mut lines);
    lines.join("\n")
}

fn write(part: &Part, lines: &mut Vec<String>) {
    let mut line = |text: String| lines.extend(text.split('\n').map(ToOwned::to_owned));
    match part {
        Part::Column { children, .. } => {
            for child in children {
                write(child, lines);
            }
        }
        Part::Row { children, .. } => {
            let mut parts = Vec::new();
            for child in children {
                let mut inside = Vec::new();
                write(child, &mut inside);
                parts.push(inside);
            }
            if parts.iter().all(|part| part.len() <= 1) {
                lines.push(parts.concat().join("  "));
            } else {
                lines.append(&mut parts.concat());
            }
        }
        Part::Spacer => line("   ".into()),
        Part::Board(board) => write_board(board, lines),
        Part::Text { value, style, .. } => match style {
            Style::Heading => line(format!("# {value}")),
            _ => line(value.clone()),
        },
        Part::Markdown { value } => line(value.clone()),
        Part::Code { value, language } => {
            line(format!("```{}", language.as_deref().unwrap_or_default()));
            line(value.clone());
            line("```".into());
        }
        Part::Diff {
            before,
            after,
            path,
        } => {
            if let Some(path) = path {
                line(format!("Changes in {path}:"));
            }
            write_diff(before, after, lines);
        }
        Part::Link { label, url } if label == url => line(url.clone()),
        Part::Link { label, url } => line(format!("{label} <{url}>")),
        Part::Image { label, .. } => line(format!("(image: {label})")),
        Part::Button {
            id,
            label,
            disabled,
            ..
        } => {
            let off = if *disabled { ", disabled" } else { "" };
            line(format!("[{label}](#{id}{off})"));
        }
        Part::Checkbox {
            id, label, checked, ..
        } => {
            let mark = if *checked { 'x' } else { ' ' };
            line(format!("[{mark}] {label} (#{id})"));
        }
        Part::Select {
            id,
            label,
            value,
            choices,
            ..
        } => {
            let chosen = choices.iter().find(|choice| choice.value == *value);
            let chosen = chosen.map_or(value, |choice| &choice.label);
            line(format!("{label}: <{chosen}> (#{id})"));
        }
        Part::Input {
            id,
            label,
            value,
            placeholder,
            ..
        } => {
            let value = value.as_deref().filter(|value| !value.is_empty());
            let shown = value.or(placeholder.as_deref()).unwrap_or_default();
            line(format!("{label}: |{shown}| (#{id})"));
        }
        Part::List {
            total, rows, empty, ..
        } => {
            for row in rows.iter().take(MOST_ROWS) {
                if let Some(content) = &row.content {
                    write(content, lines);
                }
            }
            write_rest(*total, rows.len(), empty.as_deref(), lines);
        }
        Part::Table {
            columns,
            total,
            rows,
            empty,
            ..
        } => {
            let titles: Vec<&str> = columns.iter().map(|column| &*column.title).collect();
            line(titles.join(" | "));
            for row in rows.iter().take(MOST_ROWS) {
                let cells = row.cells.iter().map(|cell| {
                    let mut inside = Vec::new();
                    if let Some(cell) = cell {
                        write(cell, &mut inside);
                    }
                    inside.join(" ")
                });
                lines.push(cells.collect::<Vec<_>>().join(" | "));
            }
            write_rest(*total, rows.len(), empty.as_deref(), lines);
        }
        Part::Drawing { label, .. } => line(format!("(drawing: {label})")),
        Part::Unknown => line("(something that this version of Sepulkit doesn't know)".into()),
    }
}

/// One line for each row. An empty cell is a dot, and one that only has a colour is darker the more of
/// that there is.
fn write_board(board: &Board, lines: &mut Vec<String>) {
    const WIDEST: usize = 14;
    let (id, rows, columns) = (&board.id, board.rows, board.columns);
    lines.push(format!(
        "{}: {rows} × {columns} cells, from (#{id}/0/0) to (#{id}/{}/{})",
        board.label,
        rows.saturating_sub(1),
        columns.saturating_sub(1)
    ));
    let written = |cell: &Cell| {
        let text = [&cell.text, &cell.corner];
        let text = text.into_iter().find(|text| !text.is_empty());
        match (text, &cell.fill) {
            (Some(text), _) => text.replace('\n', " / ").chars().take(WIDEST).collect(),
            (None, Some(_)) => {
                let strength = cell.strength.unwrap_or(0.5).clamp(0.0, 0.99);
                String::from(['░', '▒', '▓', '█'][(strength * 4.0) as usize])
            }
            (None, None) => String::from('·'),
        }
    };
    let kinds: Vec<String> = board.kinds.iter().map(written).collect();
    let label = |labels: &[String], number: u32| {
        let label = labels.get(number as usize).cloned().unwrap_or_default();
        label.chars().take(WIDEST).collect::<String>()
    };
    let line = |row: u32| {
        let start = (row * columns) as usize;
        let cells = board.cells.iter().skip(start).take(columns as usize);
        let cells = cells.map(|kind| kinds.get(*kind as usize).cloned().unwrap_or_default());
        [label(&board.row_labels, row)]
            .into_iter()
            .chain(cells)
            .collect()
    };
    let mut table: Vec<Vec<String>> = (0..rows).map(line).collect();
    if !board.column_labels.is_empty() {
        let labels = (0..columns).map(|column| label(&board.column_labels, column));
        table.insert(0, [String::new()].into_iter().chain(labels).collect());
    }
    let width = |column: usize| {
        let texts = table.iter().filter_map(|line| line.get(column));
        texts.map(|text| text.chars().count()).max().unwrap_or(0)
    };
    let widths: Vec<usize> = (0..=columns as usize).map(width).collect();
    for line in &table {
        let cells = line.iter().zip(&widths).filter(|(_, width)| **width > 0);
        let cells: Vec<String> = cells
            .map(|(text, width)| format!("{text:<width$}"))
            .collect();
        lines.push(cells.join(" ").trim_end().to_owned());
    }
    if let Some(Place(row, column)) = board.selected {
        lines.push(format!("The cursor is at (#{id}/{row}/{column})."));
    }
}

fn write_rest(total: u32, there: usize, empty: Option<&str>, lines: &mut Vec<String>) {
    let shown = there.min(MOST_ROWS);
    match (total as usize).saturating_sub(shown) {
        0 if total == 0 => lines.extend(empty.map(ToOwned::to_owned)),
        0 => {}
        more => lines.push(format!("... and {more} more")),
    }
}

/// Only what's different, without the lines that both have at the beginning and at the end.
fn write_diff(before: &str, after: &str, lines: &mut Vec<String>) {
    let (old, new): (Vec<_>, Vec<_>) = (before.lines().collect(), after.lines().collect());
    let same =
        |pairs: &mut dyn Iterator<Item = (&&str, &&str)>| pairs.take_while(|(a, b)| a == b).count();
    let start = same(&mut old.iter().zip(&new));
    let (old, new) = (&old[start..], &new[start..]);
    let end = same(&mut old.iter().rev().zip(new.iter().rev()));
    let mut out = String::new();
    for (mark, side) in [('-', old), ('+', new)] {
        for line in &side[..side.len() - end] {
            let _ = writeln!(out, "{mark} {line}");
        }
    }
    lines.extend(out.lines().map(ToOwned::to_owned));
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn read(part: &Value) -> Result<Part, String> {
        Part::read(&part.to_string()).map_err(|problem| problem.why)
    }

    fn text(value: impl Into<String>) -> Value {
        json!({ "kind": "text", "value": value.into() })
    }

    fn column(children: Vec<Value>) -> Value {
        json!({ "kind": "column", "children": children })
    }

    fn list(contents: impl IntoIterator<Item = Value>) -> Value {
        let row = |(index, content)| json!({ "index": index, "key": format!("{index}"), "content": content });
        let rows: Vec<_> = contents.into_iter().enumerate().map(row).collect();
        json!({ "kind": "list", "id": "l", "total": rows.len(), "rows": rows })
    }

    #[test]
    fn a_panel_can_be_read_as_text() {
        let panel = column(vec![
            json!({ "kind": "row", "children": [
                { "kind": "text", "value": "2 open", "tone": "muted" },
                { "kind": "spacer" },
                { "kind": "button", "id": "tidy", "label": "Remove what's done" },
            ] }),
            json!({ "kind": "input", "id": "draft", "label": "New", "value": "", "placeholder": "What?" }),
            json!({ "kind": "select", "id": "sort", "label": "Sort", "value": "a",
                    "choices": [{ "value": "a", "label": "By name" }] }),
            json!({ "kind": "list", "id": "todos", "total": 50, "rows": [
                { "index": 0, "key": "1", "content":
                    { "kind": "checkbox", "id": "todos/1/done", "label": "Milk", "checked": true } },
            ] }),
            json!({ "kind": "table", "id": "t", "total": 1, "columns": [{ "title": "A" }, { "title": "B" }],
                    "rows": [{ "index": 0, "key": "x", "cells": [{ "kind": "text", "value": "1" }, null] }] }),
            json!({ "kind": "list", "id": "none", "total": 0, "rows": [], "empty": "Nothing" }),
            json!({ "kind": "diff", "before": "a\nb\nc", "after": "a\nx\nc", "path": "f.txt" }),
            json!({ "kind": "link", "label": "Docs", "url": "https://a.example" }),
            json!({ "kind": "hologram", "depth": 3 }),
        ]);
        let expected = "\
2 open       [Remove what's done](#tidy)
New: |What?| (#draft)
Sort: <By name> (#sort)
[x] Milk (#todos/1/done)
... and 49 more
A | B
1 | 
Nothing
Changes in f.txt:
- b
+ x
Docs <https://a.example>
(something that this version of Sepulkit doesn't know)";
        assert_eq!(as_text(&read(&panel).unwrap()), expected);
    }

    #[test]
    fn whoever_has_no_window_hears_why_nothing_happens() {
        let panel = column(vec![
            json!({ "kind": "button", "id": "tidy", "label": "Tidy" }),
            json!({ "kind": "button", "id": "off", "label": "Off", "disabled": true }),
            json!({ "kind": "input", "id": "draft", "label": "New" }),
            json!({ "kind": "select", "id": "sort", "label": "Sort", "value": "a",
                    "choices": [{ "value": "a", "label": "By name" }] }),
            json!({ "kind": "list", "id": "todos", "total": 1, "selectable": true, "rows": [
                { "index": 0, "key": "1", "content":
                    { "kind": "checkbox", "id": "todos/1/done", "label": "Milk", "checked": true } },
            ] }),
            json!({ "kind": "list", "id": "none", "total": 0, "rows": [] }),
        ]);
        let panel = read(&panel).unwrap();
        let check = |event: Value| panel.check(&serde_json::from_value(event).unwrap());
        for event in [
            json!({ "click": { "id": "tidy" } }),
            json!({ "submit": { "id": "draft", "value": "Tea" } }),
            json!({ "change": { "id": "draft", "value": "Tea" } }),
            json!({ "change": { "id": "sort", "value": "a" } }),
            json!({ "change": { "id": "todos/1/done", "value": false } }),
            json!({ "select": { "id": "todos", "key": "1" } }),
            json!("refresh"),
        ] {
            assert_eq!(check(event.clone()), Ok(()), "{event}");
        }
        for (event, expected) in [
            (
                json!({ "click": { "id": "nonsense" } }),
                "There's no \"nonsense\" in this panel. There is: tidy, off, draft, sort, todos, \
                 todos/1/done, none.",
            ),
            (
                json!({ "click": { "id": "off" } }),
                "\"off\" is disabled at the moment.",
            ),
            (
                json!({ "click": { "id": "draft" } }),
                "That doesn't work with \"draft\", because it's a field for text.",
            ),
            (
                json!({ "change": { "id": "sort", "value": "b" } }),
                "\"sort\" doesn't have \"b\". It has: a.",
            ),
            (
                json!({ "change": { "id": "todos/1/done", "value": "x" } }),
                "That doesn't work with \"todos/1/done\", because it's a checkbox.",
            ),
            (
                json!({ "select": { "id": "todos", "key": "2" } }),
                "\"todos\" doesn't have \"2\". It has: 1.",
            ),
            (
                json!({ "select": { "id": "none", "key": "2" } }),
                "That doesn't work with \"none\", because it's a list in which nothing can be \
                 selected.",
            ),
        ] {
            assert_eq!(check(event).unwrap_err(), expected);
        }
    }

    #[test]
    fn long_lists_are_fine_but_long_columns_are_not() {
        assert!(read(&list((0..5000).map(|_| text("row")))).is_ok());
        let many = |count| read(&column(vec![text("row"); count]));
        assert!(many(90).is_ok());
        let problem = many(100).unwrap_err();
        assert!(problem.contains("100 texts"), "{problem}");
        assert!(problem.contains("about 97 are possible"), "{problem}");
        assert!(problem.contains("`list` or `table`"), "{problem}");
    }

    fn board(rows: u32, columns: u32, more: Value) -> Value {
        let mut board = json!({
            "kind": "board", "id": "grid", "label": "Board", "rows": rows, "columns": columns,
            "kinds": [{}, { "text": "5", "bold": true }, { "fill": "good", "strength": 0.9 }],
            "cells": (0..rows * columns).map(|number| number % 3).collect::<Vec<_>>(),
        });
        for (key, value) in more.as_object().unwrap() {
            board[key] = value.clone();
        }
        board
    }

    #[test]
    fn a_board_can_have_many_cells_but_not_too_many() {
        let all = json!({});
        assert!(read(&board(16, 30, all.clone())).is_ok());
        assert!(read(&column(vec![board(50, 50, all.clone()), text("Below")])).is_ok());
        let problem = read(&board(50, 51, all.clone())).unwrap_err();
        assert!(
            problem.contains("50 × 51 cells, that's 2550, and 2500"),
            "{problem}"
        );
        let huge = json!({ "rows": u32::MAX, "columns": u32::MAX });
        assert!(read(&board(1, 1, huge)).is_err());
        for wrong in [json!({ "cells": [0] }), json!({ "kinds": [] })] {
            assert!(read(&board(2, 2, wrong)).is_err());
        }
        // That's how an agent has tried it.
        let button = |id: usize| json!({ "kind": "button", "id": id.to_string(), "label": "5" });
        let row = |row: usize| json!({ "kind": "row", "children": (0..9).map(|it| button(row * 9 + it)).collect::<Vec<_>>() });
        let problem = read(&column((0..9).map(row).collect())).unwrap_err();
        assert!(problem.contains("81 buttons"), "{problem}");
        assert!(problem.contains("one `board`"), "{problem}");
    }

    #[test]
    fn numbers_cost_little_and_words_have_to_be_laid_out() {
        let cells = |count: u32, text: fn(u32) -> String| {
            let kinds = (0..count).map(|number| json!({ "text": text(number) }));
            let more = json!({
                "kinds": kinds.collect::<Vec<_>>(), "cells": (0..count).collect::<Vec<_>>(),
            });
            Part::read(&board(count, 1, more).to_string())
        };
        assert!(cells(2_500, |number| format!("{number}.5")).is_ok());
        assert!(cells(150, |number| format!("Word {number}")).is_ok());
        // Only what fits into a cell is laid out.
        assert!(cells(90, |number| format!("{number} {}", "word ".repeat(100))).is_ok());
        // Each cell can have a title of its own, and that's nothing to lay out.
        let titled = |number| json!({ "text": "✓", "title": format!("Test {number}") });
        let more = json!({
            "kinds": (0..2_500).map(titled).collect::<Vec<_>>(), "cells": (0..2_500).collect::<Vec<_>>(),
        });
        assert!(Part::read(&board(2_500, 1, more).to_string()).is_ok());
        let problem = cells(2_500, |number| format!("Word {number}")).unwrap_err();
        assert!(problem.is_too_much);
        assert!(
            problem.why.contains("about 200 different texts"),
            "{problem}"
        );
    }

    /// The first ones can happen to a user whose data grows, and the others are mistakes.
    #[test]
    fn too_much_is_no_mistake() {
        let is_too_much = |tree: Value| Part::read(&tree.to_string()).unwrap_err().is_too_much;
        let code = json!({ "kind": "code", "value": "x".repeat(300_000) });
        let choice = json!({ "value": "a", "label": "A" });
        let select = json!({ "kind": "select", "id": "s", "label": "S", "value": "a", "choices": vec![choice; 201] });
        let deep = (0..limits::DEPTH).fold(text("deep"), |part, _| column(vec![part]));
        for tree in [board(51, 51, json!({})), code, select, deep] {
            assert!(is_too_much(tree));
        }
        let twice = column(vec![board(1, 1, json!({})), board(1, 1, json!({}))]);
        for tree in [
            board(2, 2, json!({ "cells": [0] })),
            twice,
            json!({ "kind": "text" }),
        ] {
            assert!(!is_too_much(tree));
        }
    }

    #[test]
    fn a_board_says_which_cells_can_be_clicked() {
        let events = |more: Value, event: Value| {
            let part = read(&board(9, 9, more)).unwrap();
            part.check(&serde_json::from_value(event).unwrap())
        };
        let click =
            |row: u32, column: u32| json!({ "cell": { "id": "grid", "cell": [row, column] } });
        let clicks = || json!({ "clicks": true });
        assert_eq!(events(clicks(), click(8, 8)), Ok(()));
        let problem = events(clicks(), click(9, 0)).unwrap_err();
        assert!(
            problem.contains("from grid/0/0 to grid/8/8, and no grid/9/0"),
            "{problem}"
        );
        assert!(events(json!({}), click(0, 0)).is_err());
        let right = json!({ "cell": { "id": "grid", "cell": [0, 0], "right": true } });
        assert!(events(clicks(), right).is_err());
        let moved = json!({ "change": { "id": "grid", "value": [3, 4] } });
        assert_eq!(events(clicks(), moved), Ok(()));
        let problem = events(clicks(), json!({ "click": { "id": "grid" } })).unwrap_err();
        assert!(problem.contains("such as grid/0/0"), "{problem}");
    }

    #[test]
    fn clicks_and_keys_mean_the_same_as_in_the_window() {
        let events = |more: Value, id: &str| {
            let part = read(&column(vec![text("Above"), board(9, 9, more)])).unwrap();
            serde_json::to_value(part.click(id, false)).unwrap()
        };
        let moved = json!({ "change": { "id": "grid", "value": [3, 4] } });
        let clicked = json!({ "cell": { "id": "grid", "cell": [3, 4] } });
        let both = json!({ "selects": true, "clicks": true });
        assert_eq!(events(both, "grid/3/4"), json!([moved, clicked]));
        assert_eq!(
            events(json!({ "selects": true }), "grid/3/4"),
            json!([moved])
        );
        assert_eq!(
            events(json!({ "clicks": true }), "grid/3/4"),
            json!([clicked])
        );
        let button = json!([{ "click": { "id": "rows/3/4" } }]);
        assert_eq!(events(json!({ "clicks": true }), "rows/3/4"), button);

        let keys = |selected: Value, key: &str| {
            let more = json!({ "selects": true, "selected": selected });
            let part = read(&board(9, 9, more)).unwrap();
            serde_json::to_value(part.press(key)).unwrap()
        };
        let go =
            |row: u32, column: u32| json!([{ "change": { "id": "grid", "value": [row, column] } }]);
        assert_eq!(keys(json!([3, 4]), "ArrowDown"), go(4, 4));
        assert_eq!(keys(json!([0, 0]), "ArrowUp"), json!([]));
        let typed = json!([{ "key": { "key": "7", "at": ["grid", [3, 4]] } }]);
        assert_eq!(keys(json!([3, 4]), "7"), typed);
        let fixed = json!({ "fixed": true, "selected": [3, 4] });
        let fixed = read(&board(9, 9, fixed)).unwrap().press("ArrowDown");
        let down = json!([{ "key": { "key": "ArrowDown", "at": ["grid", [3, 4]] } }]);
        assert_eq!(serde_json::to_value(fixed).unwrap(), down);
        let clicks = json!({ "clicks": true, "selected": [3, 4] });
        let entered = read(&board(9, 9, clicks)).unwrap().press("Enter");
        let clicked = json!([clicked]);
        assert_eq!(serde_json::to_value(entered).unwrap(), clicked);
        let digits = board(1, 9, json!({ "clicks": true, "selected": [0, 4] }));
        let game = json!({ "id": "game", "fixed": true, "selected": [3, 4] });
        let both = column(vec![digits, board(9, 9, game)]);
        let up = read(&both).unwrap().press("ArrowUp");
        let told = json!([{ "key": { "key": "ArrowUp", "at": ["game", [3, 4]] } }]);
        assert_eq!(serde_json::to_value(up).unwrap(), told);
        let plain = read(&text("a")).unwrap().press("ArrowUp");
        let up = json!([{ "key": { "key": "ArrowUp" } }]);
        assert_eq!(serde_json::to_value(plain).unwrap(), up);
    }

    #[test]
    fn a_board_can_be_read_as_text() {
        let more = json!({
            "rowLabels": ["1", "", "3"], "columnLabels": ["a", "b", "c", "d"], "selected": [0, 1],
        });
        let part = read(&board(3, 4, more)).unwrap();
        let expected = "Board: 3 × 4 cells, from (#grid/0/0) to (#grid/2/3)\n  \
                        a b c d\n1 · 5 █ ·\n  5 █ · 5\n3 █ · 5 █\nThe cursor is at (#grid/0/1).";
        assert_eq!(as_text(&part), expected);
    }

    #[test]
    fn what_would_be_slow_to_draw_is_refused() {
        let long = |bytes| text("x".repeat(bytes));
        assert!(read(&long(10_000)).is_ok());
        assert!(read(&long(30_000)).unwrap_err().contains("is one text"));
        assert!(read(&list([long(500)])).is_ok());
        let problem = read(&list([long(1_000)])).unwrap_err();
        assert!(problem.contains("Show less in each row"), "{problem}");
        let problem = read(&list([list([])])).unwrap_err();
        assert!(problem.contains("in a row of another list"), "{problem}");
        let deep = (0..limits::DEPTH).fold(text("deep"), |part, _| column(vec![part]));
        assert!(read(&deep).unwrap_err().contains("levels"));
        let code = |bytes| read(&json!({ "kind": "code", "value": "x".repeat(bytes) }));
        assert!(code(100_000).is_ok());
        assert!(code(300_000).unwrap_err().contains("300 kB"));
    }

    #[test]
    fn nobody_looks_for_something_in_a_menu_with_thousands_of_choices() {
        let select = |count: usize| {
            let choices = (0..count).map(|it| json!({ "value": it.to_string(), "label": "x" }));
            let choices: Vec<Value> = choices.collect();
            read(
                &json!({ "kind": "select", "id": "s", "label": "Size", "value": "1", "choices": choices }),
            )
        };
        assert!(select(200).is_ok());
        let problem = select(5_000).unwrap_err();
        assert!(problem.contains("\"s\" has 5000 choices"), "{problem}");
    }

    #[test]
    fn mistakes_are_named() {
        let problem = read(&json!({ "kind": "text", "value": "", "tone": "red" })).unwrap_err();
        assert!(problem.contains("red"), "{problem}");
        let twice = json!({ "kind": "button", "id": "a", "label": "A" });
        let problem = read(&column(vec![twice.clone(), twice])).unwrap_err();
        assert!(problem.contains("\"a\""), "{problem}");
    }

    #[test]
    fn extreme_nesting_is_an_error_and_not_a_crash() {
        let levels = 100_000;
        let start = r#"{"kind":"column","children":["#.repeat(levels);
        assert!(Part::read(&(start + &"]}".repeat(levels))).is_err());
    }

    #[test]
    fn shapes_have_all_they_need() {
        let drawing = json!({ "kind": "drawing", "width": 100, "height": 50, "label": "A chart", "shapes": [
            { "kind": "line", "points": [[0, 0], [10, 5.5]], "stroke": "accent", "strokeWidth": 2 },
            { "kind": "rectangle", "x": 0, "y": 0, "width": 5, "height": 5, "fill": "#ff8800" },
            { "kind": "text", "x": 1, "y": 2, "text": "Hi", "align": "right" },
            { "kind": "star" },
        ] });
        let Part::Drawing { shapes, .. } = read(&drawing).unwrap() else {
            panic!()
        };
        assert_eq!(shapes[0].stroke_width, Some(2.0));
        assert_eq!(shapes[1].fill.as_deref(), Some("#ff8800"));
        assert!(matches!(
            &shapes[2].form,
            Form::Text {
                align: Align::Right,
                ..
            }
        ));
        assert_eq!(shapes[3].form, Form::Unknown);
    }
}
