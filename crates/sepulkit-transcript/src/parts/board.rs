//! Equal cells in rows and columns, for example of a game.
//!
//! It's drawn as one thing, so hundreds of cells need hardly more time than one.

use sepulkit_link::extensions::{
    Place,
    parts::{self, Lines, Tone},
};

use super::drawing::Paint;
use crate::safe;

/// Nobody can read more than that in a cell.
const MOST_LINES: usize = 12;
const LONGEST: usize = 300;

/// A tone behind a text is so light that everybody can still read it.
const LIGHT: f32 = 0.22;

#[derive(Clone, Debug, PartialEq)]
pub struct Board {
    pub id: String,
    /// For people who can't see it.
    pub label: String,
    pub rows: u32,
    pub columns: u32,
    /// What the cells look like. Most of them look like others.
    pub kinds: Vec<Cell>,
    /// The kind of each cell by its number, row by row.
    cells: Vec<u32>,
    pub lines: Lines,
    /// There's a stronger line after so many rows and columns.
    pub groups: Option<(u32, u32)>,
    pub row_labels: Vec<String>,
    pub column_labels: Vec<String>,
    /// How high a cell is, as a multiple of its width.
    pub height: f32,
    /// Its number in [`View::controls`](super::View::controls), if the user can go from cell to cell.
    pub control: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    /// Its lines.
    pub text: Vec<String>,
    pub bold: bool,
    pub color: Option<Paint>,
    /// With how much of it there is, from 0 to 1.
    pub fill: Option<(Paint, f32)>,
    /// Up to nine small ones. An empty one keeps its place.
    pub notes: Vec<String>,
    pub corner: String,
    pub title: String,
}

impl Board {
    pub fn new(part: &parts::Board, control: Option<usize>) -> Self {
        let labels = |labels: &[String], most: u32| {
            let labels = labels.iter().take(most as usize);
            labels.map(|label| line(label)).collect()
        };
        let groups = part
            .groups
            .filter(|(rows, columns)| *rows > 0 && *columns > 0);
        Self {
            id: part.id.clone(),
            label: line(&part.label),
            rows: part.rows,
            columns: part.columns,
            kinds: part.kinds.iter().map(Cell::new).collect(),
            cells: part.cells.clone(),
            lines: part.lines,
            groups,
            row_labels: labels(&part.row_labels, part.rows),
            column_labels: labels(&part.column_labels, part.columns),
            height: part
                .height
                .map_or(1.0, |height| (height as f32).clamp(0.2, 20.0)),
            control,
        }
    }

    /// The number of what a cell looks like. `None` if it's outside of the board.
    pub fn kind(&self, Place(row, column): Place) -> Option<usize> {
        if row >= self.rows || column >= self.columns {
            return None;
        }
        let number = row as usize * self.columns as usize + column as usize;
        Some(*self.cells.get(number)? as usize)
    }

    pub fn cell(&self, place: Place) -> Option<&Cell> {
        self.kinds.get(self.kind(place)?)
    }

    /// What somebody hears who can't see where the cursor is.
    pub fn name(&self, cursor: Option<Place>) -> String {
        let Some((place, cell)) = cursor.and_then(|place| Some((place, self.cell(place)?))) else {
            return self.label.clone();
        };
        let words = [cell.corner.clone(), cell.text.join(" "), cell.title.clone()];
        let words: Vec<String> = words.into_iter().filter(|word| !word.is_empty()).collect();
        let what = match words.is_empty() {
            true => "empty".into(),
            false => words.join(", "),
        };
        let Place(row, column) = place;
        format!(
            "{}. Row {}, column {}: {what}",
            self.label,
            row + 1,
            column + 1
        )
    }
}

impl Cell {
    fn new(cell: &parts::Cell) -> Self {
        let text = safe::short(cell.text.trim_end(), LONGEST);
        let lines = text.lines().take(MOST_LINES).map(line);
        let fill = cell.fill.as_deref().map(|name| {
            let paint = Paint::read(name);
            let strength = cell.strength.map(|it| (it as f32).clamp(0.0, 1.0));
            let usual = match paint {
                Paint::Tone(Tone::Normal | Tone::Muted) => LIGHT / 2.0,
                Paint::Tone(_) => LIGHT,
                Paint::Color(_) => 1.0,
            };
            (paint, strength.unwrap_or(usual))
        });
        Self {
            text: lines.collect(),
            bold: cell.bold,
            color: cell.color.as_deref().map(Paint::read),
            fill,
            notes: cell.notes.iter().take(9).map(|note| line(note)).collect(),
            corner: line(&cell.corner),
            title: safe::text(safe::short(&cell.title, LONGEST).trim()).into_owned(),
        }
    }
}

/// A pawn is one colour like the other pieces, unless its author wants it as an emoji. Windows would
/// make one of it.
fn line(raw: &str) -> String {
    let line = safe::line(&safe::short(raw, LONGEST)).replace("[U+FE0E]", "");
    if line.is_ascii() {
        return line;
    }
    let mut plain = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(char) = chars.next() {
        plain.push(char);
        let is_open = !matches!(chars.peek(), Some('\u{FE0E}' | '\u{FE0F}' | '\u{200D}'));
        if is_open && is_usually_plain(char) {
            plain.push('\u{FE0E}');
        }
    }
    plain
}

/// Signs that can also be emoji, but only if somebody says so. This is from Unicode's
/// `emoji-data.txt`.
fn is_usually_plain(char: char) -> bool {
    matches!(char,
        '\u{2194}'..='\u{2199}'
        | '\u{21A9}'..='\u{21AA}'
        | '\u{23CF}'
        | '\u{23ED}'..='\u{23EF}'
        | '\u{23F1}'..='\u{23F2}'
        | '\u{23F8}'..='\u{23FA}'
        | '\u{25AA}'..='\u{25AB}'
        | '\u{25B6}'
        | '\u{25C0}'
        | '\u{25FB}'..='\u{25FC}'
        | '\u{2600}'..='\u{2604}'
        | '\u{2611}'
        | '\u{2618}'
        | '\u{2620}'
        | '\u{2622}'..='\u{2623}'
        | '\u{2639}'..='\u{263A}'
        | '\u{2640}'
        | '\u{2642}'
        | '\u{265F}'..='\u{2660}'
        | '\u{2663}'
        | '\u{2665}'..='\u{2666}'
        | '\u{2692}'
        | '\u{2694}'..='\u{2697}'
        | '\u{2699}'
        | '\u{269B}'
        | '\u{26A0}'
        | '\u{26CF}'
        | '\u{26F0}'..='\u{26F1}'
        | '\u{26F7}'..='\u{26F9}'
        | '\u{2702}'
        | '\u{2708}'..='\u{2709}'
        | '\u{270F}'
        | '\u{2714}'
        | '\u{2716}'
        | '\u{2733}'..='\u{2734}'
        | '\u{2744}'
        | '\u{2747}'
        | '\u{2764}'
        | '\u{27A1}'
        | '\u{2B05}'..='\u{2B07}')
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn cell(cell: Value) -> Cell {
        Cell::new(&serde_json::from_value(cell).unwrap())
    }

    #[test]
    fn a_tone_is_light_and_a_colour_is_as_it_is() {
        let fill = |fill: Value| cell(fill).fill.unwrap();
        assert_eq!(
            fill(json!({ "fill": "good" })),
            (Paint::Tone(Tone::Good), LIGHT)
        );
        assert_eq!(fill(json!({ "fill": "#fff" })).1, 1.0);
        assert_eq!(fill(json!({ "fill": "good", "strength": 7 })).1, 1.0);
        assert_eq!(cell(json!({ "text": "5" })).fill, None);
    }

    #[test]
    fn texts_are_safe() {
        let cell = cell(json!({ "text": "a\u{202e}b\nc", "title": "x\ny", "notes": ["1", ""] }));
        assert_eq!(cell.text, ["a[U+202E]b", "c"]);
        assert_eq!(cell.title, "x\ny");
        assert_eq!(cell.notes, ["1", ""]);
    }

    #[test]
    fn signs_are_plain_unless_somebody_wants_an_emoji() {
        for (raw, shown) in [
            ("\u{265F}", "\u{265F}\u{FE0E}"),
            ("\u{265F}\u{FE0E}", "\u{265F}\u{FE0E}"),
            ("\u{265F}\u{FE0F}", "\u{265F}\u{FE0F}"),
            ("\u{265C}", "\u{265C}"),
            ("7\u{FE0E}", "7"),
            ("\u{1F6A9}", "\u{1F6A9}"),
        ] {
            assert_eq!(line(raw), shown);
        }
    }

    #[test]
    fn somebody_who_sees_nothing_hears_where_the_cursor_is() {
        let board = json!({
            "id": "b", "label": "Game", "rows": 1, "columns": 2,
            "kinds": [{}, { "text": "K", "title": "King" }], "cells": [0, 1],
            "groups": [0, 3], "height": -5,
        });
        let board = Board::new(&serde_json::from_value(board).unwrap(), None);
        assert_eq!(board.name(None), "Game");
        assert_eq!(
            board.name(Some(Place(0, 1))),
            "Game. Row 1, column 2: K, King"
        );
        assert_eq!(
            board.name(Some(Place(0, 0))),
            "Game. Row 1, column 1: empty"
        );
        assert_eq!(board.name(Some(Place(1, 0))), "Game");
        assert_eq!((board.groups, board.height), (None, 0.2));
    }
}
