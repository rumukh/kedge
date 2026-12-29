//! What extensions draw, the way in which Kotlin gets it.
//!
//! An extension describes it with parts. [`sepulkit_transcript::parts`] has already checked all of
//! them, so here each only gets a form that can cross the border.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use sepulkit_link::extensions::{Changed, Place, parts as described};
pub use sepulkit_transcript::parts::{Lines, Style, Tone};
use sepulkit_transcript::{
    document::Gap,
    parts::{self, Align, Paint, Part, Picture, View},
    safe,
};
use serde::{Deserialize, Serialize};

use crate::{
    pictures::Image,
    rows::{self, Column, Content, DiffLine, Text, is_false},
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Node {
    Column {
        gap: u8,
        children: Vec<Node>,
    },
    Row {
        gap: u8,
        children: Vec<Node>,
    },
    /// Takes the rest of a row.
    Spacer,
    Text {
        text: Text,
        tone: Tone,
        style: Style,
    },
    /// A part of a text in Markdown.
    Block {
        gap: u8,
        block: Box<Content>,
    },
    Code {
        text: Text,
    },
    Diff {
        text: Text,
        lines: Vec<DiffLine>,
    },
    /// Its size is what the extension wants, in pixels of a usual screen.
    Picture {
        image: Image,
    },
    Drawing {
        width: f32,
        height: f32,
        /// For people who can't see it.
        label: String,
        shapes: Vec<Shape>,
    },
    Board(Box<Board>),
    Button {
        id: String,
        label: String,
        tone: Tone,
        is_disabled: bool,
        /// The user has pressed it, and the extension is still busy with that.
        is_busy: bool,
    },
    Checkbox {
        id: String,
        label: String,
        is_checked: bool,
        is_disabled: bool,
    },
    Select {
        id: String,
        label: String,
        value: String,
        choices: Vec<Choice>,
        is_disabled: bool,
    },
    /// What's in it comes in another way, see [`Panel`](crate::message::Panel).
    Input {
        id: String,
        label: String,
        placeholder: Option<String>,
        has_lines: bool,
        is_disabled: bool,
    },
    /// A row of a table.
    Cells {
        columns: Vec<Column>,
        cells: Vec<Option<Node>>,
        is_head: bool,
    },
    /// A row of a list that the user can choose.
    Entry {
        list: String,
        key: String,
        inside: Box<Node>,
    },
    /// The extension is still at it.
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

/// A colour is the name of a [`Tone`], or red, green, blue and how much of it there is, such as
/// `#ff8800ff`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Shape {
    pub form: Form,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<String>,
    pub stroke_width: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Form {
    Rectangle {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radius: f32,
    },
    /// Around the middle.
    Circle { x: f32, y: f32, radius: f32 },
    Line {
        /// Two numbers for each.
        points: Vec<f32>,
        is_closed: bool,
    },
    Text {
        x: f32,
        /// The line on which the letters stand.
        y: f32,
        text: String,
        size: f32,
        /// 0 if it starts at `x`, 1 if that's its middle, and 2 if it ends there.
        side: u8,
    },
}

/// Equal cells in rows and columns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Board {
    pub id: String,
    /// For people who can't see it, with what's in the cell where the cursor is.
    pub label: String,
    pub rows: u32,
    pub columns: u32,
    pub kinds: Vec<Cell>,
    /// The kind of each cell, row by row.
    pub cells: Vec<u32>,
    pub lines: Lines,
    /// There's a stronger line after so many rows and columns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groups: Option<(u32, u32)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub row_labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub column_labels: Vec<String>,
    /// How high a cell is, as a multiple of its width.
    pub height: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<(u32, u32)>,
    /// Whether something happens after a tap on a cell, and if somebody holds one.
    #[serde(default, skip_serializing_if = "is_false")]
    pub can_tap: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub can_hold: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Cell {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "is_false")]
    pub is_bold: bool,
    /// As in [`Shape`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    /// How much of the fill there is, from 0 to 1.
    pub strength: f32,
    /// Up to nine small ones, three in a row.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// A small one at the top left.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub corner: String,
    /// More about it. With a mouse, it's there while that rests on the cell.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
}

/// What the user has done with the controls of a panel, as far as the extension doesn't know it yet.
#[derive(Debug, Default)]
pub struct Hands {
    pub chosen: HashMap<String, Changed>,
    /// Where the cursors of boards are, if the extension doesn't say it.
    pub cursors: HashMap<String, Place>,
    /// The buttons that the extension is still busy with.
    pub busy: HashSet<String>,
}

impl Hands {
    pub fn cursor(&self, board: &described::Board) -> Option<Place> {
        if let Some(Changed::Cell(chosen)) = self.chosen.get(&board.id) {
            return Some(*chosen);
        }
        let own = self.cursors.get(&board.id).copied();
        let own = own.filter(|own| !board.fixed && board.cell(*own).is_some());
        board.selected.or(own)
    }
}

pub fn gap(gap: Gap) -> u8 {
    match gap {
        Gap::None => 0,
        Gap::Tiny => 1,
        Gap::Small => 2,
        Gap::Medium => 3,
        Gap::Large => 4,
        Gap::Turn => 5,
    }
}

fn paint(paint: Paint) -> String {
    let tone = match paint {
        Paint::Color(color) => return format!("#{color:08x}"),
        Paint::Tone(tone) => tone,
    };
    let name = match tone {
        Tone::Normal => "normal",
        Tone::Muted => "muted",
        Tone::Accent => "accent",
        Tone::Good => "good",
        Tone::Warning => "warning",
        Tone::Bad => "bad",
    };
    name.into()
}

/// What Kotlin calls a picture of an extension.
fn name_of(picture: &Picture) -> String {
    format!("part-{:016x}", picture.source())
}

/// All pictures in a view, by what Kotlin calls them.
pub fn pictures(view: &View) -> Vec<(String, Arc<Picture>)> {
    fn collect(node: &parts::Node, all: &mut Vec<(String, Arc<Picture>)>) {
        use parts::Node as From;
        match node {
            From::Picture { picture, .. } => all.push((name_of(picture), picture.clone())),
            From::Column { children, .. } | From::Row { children, .. } => {
                children.iter().for_each(|child| collect(child, all));
            }
            From::Cells { cells, .. } => {
                cells.iter().flatten().for_each(|cell| collect(cell, all));
            }
            From::Entry { inside, .. } => collect(inside, all),
            _ => {}
        }
    }
    let mut all = Vec::new();
    collect(&view.root, &mut all);
    all
}

pub fn node(view: &View, hands: &Hands) -> Node {
    Maker { view, hands }.node(&view.root)
}

struct Maker<'a> {
    view: &'a View,
    hands: &'a Hands,
}

impl Maker<'_> {
    fn node(&self, node: &parts::Node) -> Node {
        use parts::Node as From;
        let text = |number: &usize| Text::from(&self.view.texts()[*number].rich);
        let all = |nodes: &[From]| nodes.iter().map(|node| self.node(node)).collect();
        match node {
            From::Column {
                gap: between,
                children,
            } => Node::Column {
                gap: gap(*between),
                children: all(children),
            },
            From::Row {
                gap: between,
                children,
            } => Node::Row {
                gap: gap(*between),
                children: all(children),
            },
            From::Spacer => Node::Spacer,
            From::Missing => Node::Missing,
            From::Text {
                text: number,
                tone,
                style,
            } => Node::Text {
                text: text(number),
                tone: *tone,
                style: *style,
            },
            From::Block {
                gap: above, block, ..
            } => Node::Block {
                gap: gap(*above),
                block: Box::new(rows::from_block(block, false, Vec::new())),
            },
            From::Code { text: number } => Node::Code { text: text(number) },
            From::Diff { piece, .. } => Node::Diff {
                text: (&piece.text).into(),
                lines: rows::diff_lines(piece),
            },
            From::Picture { picture, label } => Node::Picture {
                image: Image {
                    id: name_of(picture),
                    name: label.clone(),
                    size: Some((picture.width.round() as u32, picture.height.round() as u32)),
                    is_missing: false,
                },
            },
            From::Drawing(drawing) => Node::Drawing {
                width: drawing.width,
                height: drawing.height,
                label: drawing.label.clone(),
                shapes: drawing.shapes.iter().map(shape).collect(),
            },
            From::Board(number) => Node::Board(Box::new(self.board(&self.view.boards[*number]))),
            From::Control(number) => self.control(&self.view.controls[*number]),
            From::Cells {
                columns,
                cells,
                is_head,
            } => Node::Cells {
                columns: columns.iter().map(rows::column).collect(),
                cells: cells
                    .iter()
                    .map(|cell| cell.as_ref().map(|cell| self.node(cell)))
                    .collect(),
                is_head: *is_head,
            },
            From::Entry { entry, inside } => {
                let entry = &self.view.entries[*entry];
                Node::Entry {
                    list: entry.list.to_string(),
                    key: entry.key.clone(),
                    inside: Box::new(self.node(inside)),
                }
            }
        }
    }

    fn control(&self, part: &Part) -> Node {
        let chosen = |id: &String| self.hands.chosen.get(id);
        match part {
            Part::Button {
                id,
                label,
                tone,
                disabled,
                ..
            } => Node::Button {
                label: safe::line(label),
                tone: *tone,
                is_disabled: *disabled,
                is_busy: self.hands.busy.contains(id),
                id: id.clone(),
            },
            Part::Checkbox {
                id,
                label,
                checked,
                disabled,
            } => Node::Checkbox {
                label: safe::text(label).into_owned(),
                is_checked: match chosen(id) {
                    Some(Changed::Checked(chosen)) => *chosen,
                    _ => *checked,
                },
                is_disabled: *disabled,
                id: id.clone(),
            },
            Part::Select {
                id,
                label,
                value,
                choices,
                disabled,
            } => Node::Select {
                label: safe::line(label),
                value: match chosen(id) {
                    Some(Changed::Text(chosen)) => chosen.clone(),
                    _ => value.clone(),
                },
                choices: choices
                    .iter()
                    .map(|choice| Choice {
                        value: choice.value.clone(),
                        label: safe::line(&choice.label),
                    })
                    .collect(),
                is_disabled: *disabled,
                id: id.clone(),
            },
            Part::Input {
                id,
                label,
                placeholder,
                multiline,
                disabled,
                ..
            } => Node::Input {
                label: safe::line(label),
                placeholder: placeholder.as_deref().map(safe::line),
                has_lines: *multiline,
                is_disabled: *disabled,
                id: id.clone(),
            },
            _ => Node::Spacer,
        }
    }

    fn board(&self, board: &parts::Board) -> Board {
        let part = board
            .control
            .and_then(|number| self.view.controls.get(number));
        let part = part.and_then(|part| match part {
            Part::Board(part) => Some(part),
            _ => None,
        });
        let cursor = part.and_then(|part| self.hands.cursor(part));
        let places =
            (0..board.rows).flat_map(|row| (0..board.columns).map(move |column| (row, column)));
        let kinds = places.map(|(row, column)| board.kind(Place(row, column)));
        Board {
            id: board.id.clone(),
            label: board.name(cursor),
            rows: board.rows,
            columns: board.columns,
            kinds: board.kinds.iter().map(cell).collect(),
            cells: kinds.map(|kind| kind.unwrap_or(0) as u32).collect(),
            lines: board.lines,
            groups: board.groups,
            row_labels: board.row_labels.clone(),
            column_labels: board.column_labels.clone(),
            height: board.height,
            cursor: cursor.map(|Place(row, column)| (row, column)),
            can_tap: part.is_some_and(|part| part.selects || part.clicks),
            can_hold: part.is_some_and(|part| part.right_clicks),
        }
    }
}

fn cell(cell: &parts::Cell) -> Cell {
    Cell {
        text: cell.text.join("\n"),
        is_bold: cell.bold,
        color: cell.color.map(paint),
        fill: cell.fill.map(|(fill, _)| paint(fill)),
        strength: cell.fill.map_or(0.0, |(_, strength)| strength),
        notes: cell.notes.clone(),
        corner: cell.corner.clone(),
        title: cell.title.clone(),
    }
}

fn shape(shape: &parts::Shape) -> Shape {
    use parts::Form as From;
    Shape {
        form: match &shape.form {
            From::Rectangle {
                x,
                y,
                width,
                height,
                radius,
            } => Form::Rectangle {
                x: *x,
                y: *y,
                width: *width,
                height: *height,
                radius: *radius,
            },
            From::Circle { x, y, radius } => Form::Circle {
                x: *x,
                y: *y,
                radius: *radius,
            },
            From::Line { points, is_closed } => Form::Line {
                points: points.iter().flat_map(|(x, y)| [*x, *y]).collect(),
                is_closed: *is_closed,
            },
            From::Text {
                x,
                y,
                text,
                size,
                align,
            } => Form::Text {
                x: *x,
                y: *y,
                text: text.clone(),
                size: *size,
                side: match align {
                    Align::Left => 0,
                    Align::Center => 1,
                    Align::Right => 2,
                },
            },
        },
        fill: shape.fill.map(paint),
        stroke: shape.stroke.map(|(stroke, _)| paint(stroke)),
        stroke_width: shape.stroke.map_or(0.0, |(_, width)| width),
    }
}
