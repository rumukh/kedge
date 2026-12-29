//! Boards, and keys for the extension.
//!
//! The cursor of a board moves at once, and the extension hears about it like about a new value of a
//! field. So whoever holds an arrow down never waits, and a digit after it is about the right cell.

use gpui_kit::*;
use sepulkit_link::extensions::{
    Changed, Event as Did, Place,
    parts::{Board, Part},
};
use sepulkit_transcript::view::parts::Meaning;

use super::Panel;
use crate::pressed::Pressed;

/// If the extension doesn't keep up, more keys than these are lost.
const MOST_KEYS: usize = 20;

/// What a key is for.
enum Use {
    Go(String, Place),
    Click(String, Place),
    /// The cursor is at the edge.
    Nowhere,
    Tell(Did),
}

impl Panel {
    fn board(&self, id: &str) -> Option<&Board> {
        match self.control(id)? {
            Part::Board(board) => Some(board),
            _ => None,
        }
    }

    pub(super) fn cursor(&self, id: &str) -> Option<Place> {
        if let Some(Changed::Cell(chosen)) = self.chosen.get(id) {
            return Some(*chosen);
        }
        let board = self.board(id)?;
        let own = self.cursors.get(id).copied();
        let own = own.filter(|own| !board.fixed && board.cell(*own).is_some());
        board.selected.or(own)
    }

    pub(super) fn go_to(
        &mut self,
        id: &str,
        cell: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(board) = self.board(id).filter(|board| board.cell(cell).is_some()) else {
            return;
        };
        let selects = board.selects;
        self.cursors.insert(id.to_owned(), cell);
        self.active = Some(id.to_owned());
        match selects {
            true => self.choose(id, Changed::Cell(cell), window, cx),
            false => self.draw_again(id, cx),
        }
    }

    pub(super) fn click_cell(
        &mut self,
        id: &str,
        cell: Place,
        is_right: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hears = self.board(id).is_some_and(|board| match is_right {
            true => board.right_clicks,
            false => board.clicks,
        });
        let event = Did::Cell {
            id: id.to_owned(),
            cell,
            right: is_right,
        };
        // If the extension takes long, whoever clicks twice wants it once.
        if hears && !self.outgoing.has(&event) {
            self.act(event.into(), window, cx);
        }
    }

    /// Whether the keys go to this board after a click on it, see [`Board::claim`].
    pub(super) fn leads(&self, id: &str) -> bool {
        let claim = |id: &str| self.board(id).map_or(0, Board::claim);
        let boards = self.sheet.as_ref().map_or(&[][..], |sheet| sheet.boards());
        boards.iter().all(|it| claim(it) <= claim(id))
    }

    pub(super) fn hears_keys(&self) -> bool {
        let sheet = self.sheet.as_ref();
        self.shown.keys || sheet.is_some_and(|sheet| !sheet.boards().is_empty())
    }

    pub(super) fn meaning(&self, key: &Keystroke, board: Option<&str>) -> Meaning {
        let sheet = self.sheet.as_ref();
        let has_board = sheet.is_some_and(|sheet| !sheet.boards().is_empty());
        match self.use_of(key, board) {
            Some(Use::Tell(_)) if !has_board => Meaning::Extension,
            // Also if only the extension moves the cursor.
            Some(_) => Meaning::Board,
            None => Meaning::Nothing,
        }
    }

    /// `board` is the one that the keyboard has reached. If there's none, it's about the last one that
    /// the user has touched, or about the first one.
    fn use_of(&self, key: &Keystroke, board: Option<&str>) -> Option<Use> {
        let key = Pressed::read(key)?;
        let boards = self.sheet.as_ref().map_or(&[][..], |sheet| sheet.boards());
        let is_there = |id: &&str| boards.iter().any(|it| it == id);
        let board = board.or(self.active.as_deref()).filter(is_there);
        let first = || boards.iter().find(|id| self.leads(id));
        let board = board.or_else(|| first().map(String::as_str));
        let board = board.and_then(|id| self.board(id));
        let cursor = board.and_then(|board| self.cursor(&board.id));
        if let Some(board) = board {
            if let Some((down, right)) = key.step().filter(|_| !board.fixed) {
                let next = match cursor {
                    None => Some(Place(0, 0)),
                    Some(Place(row, column)) => {
                        let row = row.checked_add_signed(down);
                        let column = column.checked_add_signed(right);
                        row.zip(column).map(|(row, column)| Place(row, column))
                    }
                };
                let next = next.filter(|next| board.cell(*next).is_some());
                return Some(match next {
                    Some(next) => Use::Go(board.id.clone(), next),
                    None => Use::Nowhere,
                });
            }
            if let Some(cursor) = cursor.filter(|_| board.clicks && key.is_click()) {
                return Some(Use::Click(board.id.clone(), cursor));
            }
        }
        self.shown.keys.then(|| {
            Use::Tell(Did::Key {
                key: key.name,
                typed: key.typed,
                at: board.zip(cursor).map(|(board, at)| (board.id.clone(), at)),
            })
        })
    }

    pub(super) fn press_key(
        &mut self,
        event: &KeyDownEvent,
        board: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.use_of(&event.keystroke, board) {
            Some(Use::Go(id, cell)) => {
                self.go_to(&id, cell, window, cx);
                let row = self.sheet.as_ref().and_then(|sheet| sheet.control(&id));
                if let Some((row, _)) = row {
                    self.rows
                        .update(cx, |rows, cx| rows.reached_cell(row, &id, cell, cx));
                }
            }
            // Holding it down is one click.
            Some(Use::Click(id, cell)) if !event.is_held => {
                self.click_cell(&id, cell, false, window, cx);
            }
            Some(Use::Tell(key)) => {
                let is_key = |event: &Did| matches!(event, Did::Key { .. });
                let waiting = self.outgoing.count(is_key);
                // Somebody who holds a key down doesn't want more than the extension can do.
                if waiting < if event.is_held { 1 } else { MOST_KEYS } {
                    self.act(key.into(), window, cx);
                }
            }
            _ => {}
        }
    }
}
