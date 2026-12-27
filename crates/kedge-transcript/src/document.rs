//! A chat as the rows of a list.
//!
//! [`Document::update`] compares the state of the chat with what's there. It only looks closely at
//! turns that can have changed, and rows that are the same as before keep their contents. So it
//! doesn't matter how long the chat is, or whether several changes come at once.
//!
//! A new document has the same rows as one that has followed the chat from the start.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

use ahp_types::{commands::ResourceReadResult, state::ChatState};

use crate::{
    call::{Detail, Section},
    contents::{Contents, Read},
    markdown::Kind,
};

mod item;
mod row;
mod turn;

pub use row::{
    Choice, Content, End, Failure, Footer, Gap, Key, Line, Note, Older, Prompt, Question, Row,
    Time, Tone, Way, What, Working,
};

use item::{Context, Item};
use row::Place;
use turn::{Turn, View};

/// The names of models by their IDs.
pub type Models = HashMap<String, String>;

/// What the user can decide.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Wish {
    Approve,
    Deny,
    Resume,
    Stop,
}

/// Something that the user has decided, while it's on its way to the host.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Sent {
    wish: Wish,
    /// Why it didn't get there.
    problem: Option<String>,
}

/// Rows that were replaced. Several of these count one after the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub old: Range<usize>,
    /// How many rows there are now instead.
    pub new: usize,
}

#[derive(Default)]
pub struct Document {
    turns: Vec<Turn>,
    rows: Vec<Row>,
    next_turn: u32,
    /// Everything that the user has opened.
    open: HashSet<Key>,
    contents: Contents,
    /// By the ID of the call or of the turn.
    sent: HashMap<String, Sent>,
    models: Models,
    activity: Option<String>,
    /// AHP's cursor for the turns before the first one, and how loading them is going.
    older: Option<(String, Older)>,
}

impl Document {
    pub fn new(chat: &ChatState) -> Self {
        let mut document = Self::default();
        document.update(chat);
        document
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Where a row is now.
    pub fn find(&self, key: Key) -> Option<usize> {
        if key.place == Place::Older {
            return self.older.as_ref().map(|_| 0);
        }
        let (_, rows) = self.turn_of(key)?;
        let start = rows.start;
        let at = self.rows[rows].iter().position(|row| row.key == key)?;
        Some(start + at)
    }

    /// The first rows of what the user has written.
    pub fn prompts(&self) -> impl DoubleEndedIterator<Item = usize> {
        let mut start = self.older_count();
        let starts: Vec<usize> = self
            .turns
            .iter()
            .filter_map(|turn| {
                let this = start;
                start += turn.count;
                turn.is_by_user.then_some(this)
            })
            .collect();
        starts.into_iter()
    }

    /// All questions that wait for an answer: the row with the buttons, which is the last one,
    /// and all rows.
    pub fn questions(&self) -> Vec<(Key, Range<usize>)> {
        let Some(turn) = self.turns.last() else {
            return Vec::new();
        };
        let first = self.rows.len() - turn.count;
        let mut questions = Vec::new();
        let mut start = first;
        for (index, row) in self.rows.iter().enumerate().skip(first) {
            match &*row.content {
                Content::Question(_) => start = index,
                Content::Choice(_) => questions.push((row.key, start..index + 1)),
                _ => {}
            }
        }
        questions
    }

    /// The row that has to stay where it is when this one is opened or closed.
    pub fn held_by(&self, index: usize) -> usize {
        match self.rows[index].key.place {
            // The hidden lines appear below the ones before it.
            Place::Detail(Section::Fold, _) => index.saturating_sub(1),
            Place::Prompt(number) => index - (number as usize).min(index),
            _ => index,
        }
    }

    /// The last row of a box around code that starts with this row.
    pub fn end_of_box(&self, first: usize) -> usize {
        let rest = self.rows[first + 1..].iter();
        let same = rest.take_while(|row| match &*row.content {
            Content::Detail(Detail::Code { is_first, .. } | Detail::Diff { is_first, .. }) => {
                !is_first
            }
            Content::Detail(Detail::Fold(_)) => true,
            Content::Block { block, .. } => {
                matches!(&block.kind, Kind::Code(code) if !code.is_first)
            }
            _ => false,
        });
        first + same.count()
    }

    /// The row with the buttons of the first question that waits for an answer.
    pub fn question(&self) -> Option<Key> {
        self.turns.last()?.question()
    }

    /// The turn that isn't over.
    pub fn live_turn(&self) -> Option<&str> {
        let last = self.turns.last()?;
        last.is_live().then_some(&last.id)
    }

    /// Whether the last turn has lost some of its parts. That happens when a reply broke off and
    /// the model starts again: the host sends everything that's still true once more, part by
    /// part. So it's better to wait for a moment before showing this.
    pub fn is_starting_again(&self, chat: &ChatState) -> bool {
        let (Some(turn), Some(active)) = (self.turns.last(), &chat.active_turn) else {
            return false;
        };
        turn.id == active.id && active.response_parts.len() < turn.items.len()
    }

    /// Brings everything up to date.
    pub fn update(&mut self, chat: &ChatState) -> Vec<Change> {
        // It's in the last row of the turn that isn't over.
        let is_active_elsewhere = self.activity != chat.activity;
        self.activity.clone_from(&chat.activity);
        let mut edit = Edit::default();
        self.update_older(chat.turns_next_cursor.as_deref(), &mut edit);

        let ended = chat.turns.iter().map(View::ended);
        let active = chat.active_turn.iter().map(View::active);
        let last = chat.turns.len() + usize::from(chat.active_turn.is_some());
        let mut old = std::mem::take(&mut self.turns);
        self.turns.reserve(last);
        // Turns that weren't looked at yet are at the end, in the reverse order.
        old.reverse();
        for (index, view) in ended.chain(active).enumerate() {
            let is_last = index + 1 == last;
            let same = old.iter().rposition(|turn| turn.id == view.id);
            let mut turn = match same {
                Some(same) => {
                    for gone in old.drain(same + 1..).rev() {
                        edit.replace(gone.count, Vec::new());
                    }
                    old.pop().expect("it was found")
                }
                None => {
                    self.next_turn += 1;
                    Turn::new(self.next_turn, &view)
                }
            };
            let count = turn.count;
            if turn.update(&view, is_last) || turn.is_live() && is_active_elsewhere {
                let (kept, rows) = self.lay_out(&mut turn);
                edit.keep(kept);
                edit.replace(count - kept, rows);
            } else {
                edit.keep(count);
            }
            self.turns.push(turn);
        }
        for gone in old.into_iter().rev() {
            edit.replace(gone.count, Vec::new());
        }
        self.forget_sent();
        edit.finish(&mut self.rows)
    }

    /// Opens or closes what this row stands for.
    pub fn toggle(&mut self, key: Key) -> Vec<Change> {
        let key = Key {
            place: match key.place {
                // Any row of a prompt stands for all of it.
                Place::Prompt(_) => Place::Prompt(0),
                place => place,
            },
            ..key
        };
        if !self.open.remove(&key) {
            self.open.insert(key);
        }
        self.renew(&[key])
    }

    pub fn is_open(&self, key: Key) -> bool {
        self.open.contains(&key)
    }

    /// What has to be loaded, because the user wants to see it.
    pub fn take_wanted(&mut self) -> Vec<Read> {
        self.contents.take_wanted()
    }

    /// Takes a content that has been loaded, or why that didn't work.
    pub fn loaded(
        &mut self,
        read: &Read,
        result: Result<ResourceReadResult, String>,
    ) -> Vec<Change> {
        self.contents.loaded(read, result);
        // Only what's open can have waited for it, and questions.
        let open = self.open.iter().copied();
        let keys: Vec<Key> = open.chain(self.question()).collect();
        self.renew(&keys)
    }

    /// Remembers what the user has decided about a call or a turn, until the host knows it. If
    /// there's a problem, the host won't, and the user can decide again.
    pub fn sent(&mut self, id: &str, wish: Wish, problem: Option<String>) -> Vec<Change> {
        self.sent.insert(id.to_owned(), Sent { wish, problem });
        let Some(turn) = self.turns.last_mut() else {
            return Vec::new();
        };
        let answered = turn.items.iter_mut().filter(|item| item.can_be_answered());
        answered.for_each(Item::forget);
        let key = Key {
            turn: turn.number,
            part: 0,
            place: Place::Working,
        };
        self.renew(&[key])
    }

    /// Older turns are being loaded, or that didn't work.
    pub fn older(&mut self, older: Older) -> Vec<Change> {
        let Some((_, state)) = &mut self.older else {
            return Vec::new();
        };
        *state = older;
        let mut edit = Edit::default();
        edit.replace(1, self.older_rows());
        edit.finish(&mut self.rows)
    }

    /// Where the turns before the first one are, if there are any and nobody has asked for them.
    pub fn wants_older(&self) -> Option<&str> {
        match &self.older {
            Some((cursor, Older::Waiting)) => Some(cursor),
            _ => None,
        }
    }

    /// The same, also if somebody has asked for them already.
    pub fn older_cursor(&self) -> Option<&str> {
        self.older.as_ref().map(|(cursor, _)| &**cursor)
    }

    pub fn set_models(&mut self, models: Models) -> Vec<Change> {
        if models == self.models {
            return Vec::new();
        }
        self.models = models;
        let mut edit = Edit::default();
        edit.keep(self.older_count());
        let mut turns = std::mem::take(&mut self.turns);
        for turn in &mut turns {
            let count = turn.count;
            let (kept, rows) = self.lay_out(turn);
            edit.keep(kept);
            edit.replace(count - kept, rows);
        }
        self.turns = turns;
        edit.finish(&mut self.rows)
    }

    /// The turn that a row belongs to, and all rows of it.
    fn turn_of(&self, key: Key) -> Option<(usize, Range<usize>)> {
        let mut start = self.older_count();
        for (index, turn) in self.turns.iter().enumerate() {
            if turn.number == key.turn {
                return Some((index, start..start + turn.count));
            }
            start += turn.count;
        }
        None
    }

    /// Makes the rows of some parts again, because something else that they depend on has changed.
    fn renew(&mut self, keys: &[Key]) -> Vec<Change> {
        let mut edit = Edit::default();
        edit.keep(self.older_count());
        let mut turns = std::mem::take(&mut self.turns);
        for turn in &mut turns {
            let (count, number) = (turn.count, turn.number);
            let mut keys = keys.iter().filter(|key| key.turn == number).peekable();
            if keys.peek().is_none() {
                edit.keep(count);
                continue;
            }
            for key in keys {
                turn.forget(*key);
            }
            let (kept, rows) = self.lay_out(turn);
            edit.keep(kept);
            edit.replace(count - kept, rows);
            // Not together with the next turn, because there's more that stays between them.
            edit.flush();
        }
        self.turns = turns;
        edit.finish(&mut self.rows)
    }

    /// Returns how many rows at the start of the turn are the same as before, and all others.
    fn lay_out(&mut self, turn: &mut Turn) -> (usize, Vec<Row>) {
        let id = turn.id.clone();
        let mut context = Context {
            turn: turn.number,
            turn_id: &id,
            open: &self.open,
            contents: &mut self.contents,
            sent: &self.sent,
            has_failed: turn.has_failed(),
        };
        let (kept, rows) = turn.lay_out(&mut context, self.activity.as_deref(), &self.models);
        turn.count = kept + rows.len();
        (kept, rows)
    }

    /// Forgets what the host knows by now.
    fn forget_sent(&mut self) {
        if self.sent.is_empty() {
            return;
        }
        let last = self.turns.last();
        self.sent.retain(|id, sent| {
            last.is_some_and(|turn| match sent.wish {
                Wish::Resume => turn.id == *id && turn.has_failed(),
                Wish::Stop => turn.id == *id && turn.is_live(),
                Wish::Approve | Wish::Deny => turn.asks_about(id),
            })
        });
    }

    fn older_count(&self) -> usize {
        self.older.is_some().into()
    }

    fn older_rows(&self) -> Vec<Row> {
        let row = self.older.as_ref().map(|(_, state)| Row {
            key: Key {
                turn: 0,
                part: 0,
                place: Place::Older,
            },
            gap: Gap::None,
            level: 0,
            is_asked: false,
            content: Arc::new(Content::Older(state.clone())),
        });
        row.into_iter().collect()
    }

    fn update_older(&mut self, cursor: Option<&str>, edit: &mut Edit) {
        let count = self.older_count();
        let is_same = self.older.as_ref().map(|(cursor, _)| &**cursor) == cursor;
        if is_same {
            return edit.keep(count);
        }
        self.older = cursor.map(|cursor| (cursor.to_owned(), Older::Waiting));
        edit.replace(count, self.older_rows());
    }
}

/// Collects changes from the first row to the last one.
#[derive(Default)]
struct Edit {
    /// Everything before this is done.
    at: usize,
    /// How many rows from there on are replaced, and by what.
    old: usize,
    new: Vec<Row>,
    parts: Vec<(usize, usize, Vec<Row>)>,
}

impl Edit {
    fn keep(&mut self, count: usize) {
        self.flush();
        self.at += count;
    }

    fn replace(&mut self, count: usize, new: Vec<Row>) {
        self.old += count;
        self.new.extend(new);
    }

    fn flush(&mut self) {
        let (old, new) = (std::mem::take(&mut self.old), std::mem::take(&mut self.new));
        if old > 0 || !new.is_empty() {
            let count = new.len();
            self.parts.push((self.at, old, new));
            self.at += count;
        }
    }

    /// Changes only those rows that are different.
    fn finish(mut self, rows: &mut Vec<Row>) -> Vec<Change> {
        self.flush();
        let mut changes = Vec::new();
        for (at, count, mut new) in self.parts {
            let old = &rows[at..at + count];
            let same = |(old, new): &(&Row, &Row)| old.is_same(new);
            let start = old.iter().zip(&new).take_while(same).count();
            let ends = old[start..].iter().rev().zip(new[start..].iter().rev());
            let end = ends.take_while(same).count();
            let range = at + start..at + count - end;
            new.truncate(new.len() - end);
            if range.is_empty() && new.len() == start {
                continue;
            }
            changes.push(Change {
                old: range.clone(),
                new: new.len() - start,
            });
            rows.splice(range, new.into_iter().skip(start));
        }
        changes
    }
}

#[cfg(test)]
mod tests;
