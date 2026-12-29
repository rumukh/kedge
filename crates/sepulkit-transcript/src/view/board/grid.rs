//! Where each cell of a board is.

use std::ops::Range;

use gpui_kit::{Bounds, Pixels, point, px, size};
use sepulkit_link::extensions::Place;

use crate::parts::{Board, Lines};

/// Where the cells are, from the top left corner of the board. All of it has whole pixels of the
/// screen, so all cells are equal and all lines are sharp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub rows: u32,
    pub columns: u32,
    /// The space for labels.
    pub left: f32,
    pub top: f32,
    /// How wide and high a cell is, with its line or its gap.
    pub cell: (f32, f32),
    /// How thick a line is, if there are any.
    pub line: f32,
    pub gap: f32,
    pub groups: Option<(u32, u32)>,
    /// The space between groups if there's no line to tell them apart.
    extra: f32,
}

impl Grid {
    /// `labels` is the space beside and above the cells, `largest` is how wide a cell can get, and
    /// `scale` is how many pixels the screen has for one of GPUI's.
    pub fn new(board: &Board, width: f32, labels: (f32, f32), largest: f32, scale: f32) -> Self {
        let whole = |length: f32| (length * scale + 0.01).floor().max(1.0) / scale;
        let above = |length: f32| (length * scale).ceil() / scale;
        let (left, top) = (above(labels.0), above(labels.1));
        let has_gaps = board.lines == Lines::Gaps;
        let line = match board.lines {
            Lines::Thin => whole(1.0),
            _ => 0.0,
        };
        let space = width - left - line;
        let columns = board.columns as f32;
        let gap = match has_gaps {
            true => whole(((space / columns).min(largest) * 0.09).clamp(1.0, 4.0)),
            false => 0.0,
        };
        let extra = match board.groups {
            Some(_) if has_gaps => gap * 2.0,
            _ => 0.0,
        };
        let breaks = board
            .groups
            .map_or(0, |(_, group)| (board.columns - 1) / group);
        let across = whole(((space + gap - extra * breaks as f32) / columns).min(largest));
        Self {
            rows: board.rows,
            columns: board.columns,
            left,
            top,
            cell: (across, whole(across * board.height)),
            line,
            gap,
            groups: board.groups,
            extra,
        }
    }

    /// Where a column starts, with its line.
    pub fn x(&self, column: u32) -> f32 {
        let breaks = self.groups.map_or(0, |(_, group)| column / group);
        self.left + column as f32 * self.cell.0 + breaks as f32 * self.extra
    }

    pub fn y(&self, row: u32) -> f32 {
        let breaks = self.groups.map_or(0, |(group, _)| row / group);
        self.top + row as f32 * self.cell.1 + breaks as f32 * self.extra
    }

    /// Where the last column ends, with the line after it.
    pub fn right(&self) -> f32 {
        self.x(self.columns - 1) + self.cell.0 - self.gap + self.line
    }

    pub fn bottom(&self) -> f32 {
        self.y(self.rows - 1) + self.cell.1 - self.gap + self.line
    }

    /// The inside of a cell.
    pub fn inside(&self, Place(row, column): Place) -> Bounds<Pixels> {
        let around = self.line + self.gap;
        Bounds {
            origin: point(px(self.x(column) + self.line), px(self.y(row) + self.line)),
            size: size(
                px((self.cell.0 - around).max(0.5)),
                px((self.cell.1 - around).max(0.5)),
            ),
        }
    }

    /// The cell at a point.
    pub fn at(&self, x: f32, y: f32) -> Option<Place> {
        if x < self.left || y < self.top || x >= self.right() || y >= self.bottom() {
            return None;
        }
        let mut column = (((x - self.left) / self.cell.0) as u32).min(self.columns - 1);
        while column > 0 && self.x(column) > x {
            column -= 1;
        }
        Some(Place(self.row_at(y), column))
    }

    /// The row at this height, or the nearest one.
    fn row_at(&self, y: f32) -> u32 {
        // Space between groups moves everything after it, so this can be too far.
        let mut row = (((y - self.top) / self.cell.1) as u32).min(self.rows - 1);
        while row > 0 && self.y(row) > y {
            row -= 1;
        }
        row
    }

    /// The rows between these heights, also those that are only partly there.
    pub fn rows_in(&self, top: f32, bottom: f32) -> Range<u32> {
        self.row_at(top)..self.row_at(bottom) + 1
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::Point;
    use serde_json::{Value, json};

    use super::*;

    fn board(rows: u32, columns: u32, more: Value) -> Board {
        let mut board = json!({
            "id": "b", "label": "B", "rows": rows, "columns": columns,
            "kinds": [{}], "cells": vec![0; (rows * columns) as usize],
        });
        for (key, value) in more.as_object().unwrap() {
            board[key] = value.clone();
        }
        Board::new(&serde_json::from_value(board).unwrap(), None)
    }

    fn grid(board: &Board, width: f32, scale: f32) -> Grid {
        Grid::new(board, width, (0.0, 0.0), 63.0, scale)
    }

    #[test]
    fn all_cells_are_equal_and_fill_the_width() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let sudoku = grid(&board(9, 9, json!({ "groups": [3, 3] })), 325.0, scale);
            assert!(sudoku.right() <= 325.0 && sudoku.right() > 325.0 - 9.0 / scale - 1.0);
            assert_eq!(sudoku.right(), sudoku.bottom());
            let first = sudoku.inside(Place(0, 0)).size;
            for at in 0..9 {
                let cell = sudoku.inside(Place(at, 8 - at));
                assert_eq!(cell.size, first);
                let whole = f32::from(cell.origin.x) * scale;
                assert!((whole - whole.round()).abs() < 0.01, "{whole}");
            }
        }
        // Three large cells are enough for a small game.
        let small = grid(&board(3, 3, json!({})), 325.0, 1.0);
        assert_eq!(small.cell, (63.0, 63.0));
        let year = grid(&board(7, 53, json!({ "lines": "gaps" })), 325.0, 1.0);
        assert_eq!((year.cell, year.gap), ((6.0, 6.0), 1.0));
        let flat = grid(&board(2, 7, json!({ "height": 0.5 })), 325.0, 1.0);
        assert_eq!(flat.cell, (46.0, 23.0));
    }

    #[test]
    fn each_point_belongs_to_the_cell_that_is_there() {
        for more in [
            json!({}),
            json!({ "lines": "none" }),
            json!({ "lines": "gaps" }),
            json!({ "lines": "gaps", "groups": [2, 5] }),
        ] {
            let grid = grid(&board(6, 30, more), 400.0, 1.0);
            for place in [Place(0, 0), Place(5, 29), Place(2, 15), Place(3, 4)] {
                let cell = grid.inside(place);
                let at = |point: Point<Pixels>| grid.at(point.x.into(), point.y.into());
                assert_eq!(at(cell.origin), Some(place));
                assert_eq!(at(cell.center()), Some(place));
                let last = cell.bottom_right() - point(px(0.1), px(0.1));
                assert_eq!(at(last), Some(place));
            }
            assert_eq!(grid.at(-1.0, 5.0), None);
            assert_eq!(grid.at(5.0, grid.bottom() + 1.0), None);
        }
    }
}
