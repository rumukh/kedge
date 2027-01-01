//! A place in a chat that's still right after a restart of the app or of the host.

use ahp_types::state::ChatState;
use serde::{Deserialize, Serialize};

use super::{
    Document,
    item::Kind,
    row::{Key, Place},
};

/// Where somebody was in a chat: which row was at the top of the view, and how much of that was
/// above it. It can be saved, because it says so with what's in the chat. If something is different
/// by then, it's the nearest place.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Position {
    /// The ID that AHP has for it.
    turn: String,
    /// The number of the part in the turn. 0 is the prompt.
    part: usize,
    /// The number of the row in the part. In a text, that's the one of its block.
    row: usize,
    /// If an extension has drawn that block: the number of the row in the drawing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    drawn: Option<usize>,
    /// How much of the row was above the view, from 0 to 1.
    share: f32,
}

impl Position {
    /// The start of a turn.
    pub(crate) fn start_of(turn: &str) -> Self {
        Self {
            turn: turn.to_owned(),
            part: 0,
            row: 0,
            drawn: None,
            share: 0.0,
        }
    }

    /// Whether a chat has the turn of this place. After a long break, a host sends only the newest
    /// turns again.
    pub fn is_in(&self, chat: &ChatState) -> bool {
        let is_it = |id: &String| *id == self.turn;
        let active = chat.active_turn.as_ref();
        chat.turns.iter().any(|turn| is_it(&turn.id)) || active.is_some_and(|turn| is_it(&turn.id))
    }
}

impl Document {
    /// The position of a row, if this share of it is above the view.
    pub fn position(&self, row: usize, share: f32) -> Option<Position> {
        // The row that stands for older turns isn't a place in the chat.
        let (row, share) = match row < self.older_count() {
            true => (self.older_count(), 0.0),
            false => (row, share),
        };
        let key = self.rows.get(row)?.key;
        let (index, _) = self.turn_of(key)?;
        let turn = &self.turns[index];
        let part = match key.place {
            Place::Prompt(_) => 0,
            // They come after everything else.
            Place::Working | Place::Footer => turn.items.len() + 1,
            _ => turn.items.iter().position(|item| item.part == key.part)? + 1,
        };
        let is_same = |other: Key| (other.turn, other.part) == (key.turn, key.part);
        let is_text = turn
            .items
            .get(part.wrapping_sub(1))
            .is_some_and(|item| item.is_text());
        let block = key.block().filter(|_| is_text);
        let is_drawn = block.is_some() && matches!(key.place, Place::Drawn(..));
        let before = self.rows[..row].iter().rev().map(|row| row.key);
        let before =
            before.take_while(|other| is_same(*other) && (!is_drawn || other.block() == block));
        let count = before.count();
        Some(Position {
            turn: turn.id.clone(),
            part,
            row: block.map_or(count, |block| block as usize),
            drawn: is_drawn.then_some(count),
            share,
        })
    }

    /// The row that a position is about, and how much of it is above the view. `None` if its turn
    /// isn't there.
    pub fn find_position(&self, position: &Position) -> Option<(usize, f32)> {
        let mut start = self.older_count();
        let turn = self.turns.iter().find(|turn| {
            let is_it = turn.id == position.turn;
            start += if is_it { 0 } else { turn.count };
            is_it
        })?;
        let rows = start..start + turn.count;
        let share = position.share.clamp(0.0, 1.0);
        let part = match position.part.checked_sub(1) {
            None => 0,
            Some(index) => match turn.items.get(index) {
                Some(item) => item.part,
                None => return Some((rows.end.checked_sub(1)?, share)),
            },
        };
        let mut same = rows.filter(|index| {
            let key = self.rows[*index].key;
            key.part == part && !matches!(key.place, Place::Working | Place::Footer)
        });
        let mut items = turn.items.iter();
        let is_text = items.any(|item| item.part == part && matches!(item.kind, Kind::Text(_)));
        // An empty one has no blocks, but a group of steps can begin with it.
        let has_blocks = |row: usize| self.rows[row].key.block().is_some();
        if is_text && same.clone().any(has_blocks) {
            return self.find_block(same, position, share);
        }
        let Some(first) = same.next() else {
            // It's in a group that's closed now, for example.
            let key = Key {
                turn: turn.number,
                part,
                place: Place::Line,
            };
            return Some((self.nearest(key)?, 0.0));
        };
        let last = same.next_back().unwrap_or(first);
        Some(match first + position.row {
            row if row <= last => (row, share),
            // Whatever was open there isn't any more.
            _ => (last, 0.0),
        })
    }

    /// The same for a text. These are all rows of it.
    fn find_block(
        &self,
        rows: impl Iterator<Item = usize>,
        position: &Position,
        share: f32,
    ) -> Option<(usize, f32)> {
        let block = |row: usize| self.rows[row].key.block().unwrap_or_default() as usize;
        let is_drawn = |row: usize| matches!(self.rows[row].key.place, Place::Drawn(..));
        let before: Vec<usize> = rows.take_while(|row| block(*row) <= position.row).collect();
        // If there's a drawing, its rows come first, and the code itself may come after them.
        let mut same = before.iter().filter(|row| {
            block(**row) == position.row && is_drawn(**row) == position.drawn.is_some()
        });
        if let Some(row) = same.nth(position.drawn.unwrap_or_default()) {
            return Some((*row, share));
        }
        // It was drawn then and isn't now, or the other way round.
        let nearest = before.iter().find(|row| block(**row) == position.row);
        Some((*nearest.or(before.last())?, 0.0))
    }
}
