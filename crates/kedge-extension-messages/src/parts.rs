//! What panels are made of, as data. An app draws this by itself, so it never waits for the code of
//! an extension while the user types or scrolls.
//!
//! The kinds and their fields are those of the functions in `kedge.d.ts`. A part that a reader
//! doesn't know becomes [`Part::Unknown`], so later versions can add some.

use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write,
};

use serde::{Deserialize, Serialize};

use crate::{Changed, Event};

/// Whatever is drawn has to be quick to draw, or an extension could make the app slow without breaking any
/// other rule. Counting the parts says little, because an input takes as long as five texts. What
/// counts is how long it takes to draw them, see [`Part::drawing_time`].
mod limits {
    /// Everything outside of lists, in microseconds.
    pub const DRAWING: usize = 5_000;
    /// One row, in microseconds. A window of usual height shows about 30.
    pub const ROW: usize = 400;
    pub const DEPTH: usize = 16;
    /// Of one code block or one side of a diff, in bytes. Only the visible lines are drawn.
    pub const CODE: usize = 200_000;
    /// Of one `select`. Its menu has all of them, and nobody finds something in a longer one.
    pub const CHOICES: usize = 200;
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
    /// Something that a newer version of Kedge has.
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

impl Part {
    /// Reads what an extension wants to show, and checks that it isn't too much. The error is for
    /// the author.
    pub fn read(json: &str) -> Result<Self, String> {
        let part: Self = serde_json::from_str(json).map_err(|error| {
            let error = error.to_string();
            let what = error.split(" at line ").next().unwrap_or(&error);
            format!("This can't be drawn: {what}.")
        })?;
        let mut check = Check::default();
        check.part(&part, 0, &mut { limits::DRAWING })?;
        Ok(part)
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
            | Self::Table { id, .. } => Some(id),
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
            | Event::Change { id, .. }
            | Event::Submit { id, .. }
            | Event::Select { id, .. } => id,
            Event::Refresh => return Ok(()),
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
    fn part(&mut self, part: &'a Part, depth: usize, left: &mut usize) -> Result<(), String> {
        let what = if self.is_in_row {
            "A row of a list"
        } else {
            "This"
        };
        if self.is_in_row
            && let Part::List { id, .. } | Part::Table { id, .. } = part
        {
            return Err(format!(
                "\"{id}\" is in a row of another list. A list can't have lists in it."
            ));
        }
        if depth == limits::DEPTH {
            let most = limits::DEPTH;
            return Err(format!("{what} has more than {most} levels."));
        }
        *left = left.checked_sub(part.drawing_time()).ok_or_else(|| {
            let hint = if self.is_in_row {
                "Show less in each row."
            } else {
                "Use `list` or `table` for what can get long, because only their visible rows are \
                 drawn."
            };
            format!("{what} is too much to draw. {hint}")
        })?;
        if let Some(id) = part.id()
            && !self.ids.insert(id)
        {
            return Err(format!("Two parts have the ID \"{id}\"."));
        }
        match part {
            Part::Column { children, .. } | Part::Row { children, .. } => {
                for child in children {
                    self.part(child, depth + 1, left)?;
                }
            }
            Part::Select { id, choices, .. } if choices.len() > limits::CHOICES => {
                return Err(format!(
                    "\"{id}\" has {} choices, and a `select` can have up to {}. For more, use an \
                     `input` to search and a `list` to choose from.",
                    choices.len(),
                    limits::CHOICES
                ));
            }
            Part::Code { value, .. } => check_length(value)?,
            Part::Diff { before, after, .. } => {
                check_length(before)?;
                check_length(after)?;
            }
            Part::List { rows, .. } => {
                let rows = rows.iter().map(|row| vec![&row.content]);
                self.rows(rows, depth)?;
            }
            Part::Table { rows, .. } => {
                let rows = rows.iter().map(|row| row.cells.iter().collect());
                self.rows(rows, depth)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn rows(
        &mut self,
        rows: impl Iterator<Item = Vec<&'a Option<Part>>>,
        depth: usize,
    ) -> Result<(), String> {
        self.is_in_row = true;
        for contents in rows {
            let mut left = limits::ROW;
            for content in contents.into_iter().flatten() {
                self.part(content, depth + 1, &mut left)?;
            }
        }
        self.is_in_row = false;
        Ok(())
    }
}

fn check_length(code: &str) -> Result<(), String> {
    if code.len() > limits::CODE {
        return Err(format!(
            "Code and diffs can have up to {} kB, and this has {} kB. Show a part of it.",
            limits::CODE / 1000,
            code.len() / 1000
        ));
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
        Part::Unknown => line("(something that this version of Kedge doesn't know)".into()),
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
        Part::read(&part.to_string())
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
(something that this version of Kedge doesn't know)";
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
        assert!(many(100).unwrap_err().contains("Use `list` or `table`"));
    }

    #[test]
    fn what_would_be_slow_to_draw_is_refused() {
        let long = |bytes| text("x".repeat(bytes));
        assert!(read(&long(10_000)).is_ok());
        assert!(
            read(&long(30_000))
                .unwrap_err()
                .contains("This is too much")
        );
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
