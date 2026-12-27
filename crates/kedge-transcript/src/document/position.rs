//! A place in a chat that's still right after a restart of the app or of the host.

use serde::{Deserialize, Serialize};

use super::{
    Document,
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
    /// The number of the row in the part.
    row: usize,
    /// How much of the row was above the view, from 0 to 1.
    share: f32,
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
        let before = self.rows[..row].iter().rev();
        let is_same = |other: Key| (other.turn, other.part) == (key.turn, key.part);
        Some(Position {
            turn: turn.id.clone(),
            part,
            row: before.take_while(|row| is_same(row.key)).count(),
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
}
