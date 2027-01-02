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
use sepulkit_link::changes::Undid;

use crate::{
    call::Detail,
    contents::{Contents, Read},
    drawings::{Drawings, Order, Painters, Shown, Subject},
    gallery::{Image, Look},
    markdown::Kind,
    parts::Sheet,
    safe, undo,
};

mod copy;
mod drawing;
mod item;
mod mention;
mod outcome;
mod position;
mod prompt;
mod row;
mod turn;

pub use copy::Copies;
pub(crate) use copy::{Copy, Piece, Source};
pub(crate) use item::block_gap;
pub use mention::Mention;
pub use position::Position;
pub use row::{
    Choice, Content, Drawn, End, Failure, Footer, Frame, Gap, Key, Line, Note, Older, Prompt,
    Question, Row, Time, Tone, Way, What, Working,
};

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

impl Sent {
    /// Notes a wish, or why it didn't get there. Returns whether that's news. A problem isn't, if
    /// something else has happened since the user has decided.
    fn replace(sent: &mut Option<Self>, wish: Wish, problem: Option<String>) -> bool {
        let is_under_way = Self::progress(sent, wish).0;
        let is_news = problem.is_none() || is_under_way;
        if is_news {
            *sent = Some(Self { wish, problem });
        }
        is_news
    }

    /// Whether this wish is on its way, and why it didn't get there.
    fn progress(sent: &Option<Self>, wish: Wish) -> (bool, Option<String>) {
        match sent.as_ref().filter(|sent| sent.wish == wish) {
            Some(sent) => (sent.problem.is_none(), sent.problem.clone()),
            None => (false, None),
        }
    }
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
    /// AHP's cursor for the turns before the first one, and how loading them is going.
    older: Option<(String, Older)>,
    around: Around,
    /// The rows that were on the screen the last time, and some around them.
    near: Range<usize>,
}

/// What rows depend on, besides their own turn.
#[derive(Default)]
struct Around {
    /// Everything that the user has opened.
    open: HashSet<Key>,
    /// Everything that the user has closed. Some things are open without a click.
    closed: HashSet<Key>,
    contents: Contents,
    drawings: Drawings,
    models: Models,
    activity: Option<String>,
    hides_stop: bool,
    /// Where the agent works, if that's another device.
    device: Option<String>,
    /// The user may see everything and change nothing.
    is_view_only: bool,
    /// They can also allow everything from now on.
    offers_all: bool,
    /// How it goes with what they have wanted to take back, or to put back again.
    undos: HashMap<Key, undo::State>,
    /// How often a turn got another list since this was opened, and the same as a name for a version.
    lists: usize,
    version: Option<String>,
}

/// How much is shown of the name of a device, in characters. Sepulkit never gives them longer ones.
const LONGEST_NAME: usize = 60;

/// What extensions draw is asked for when there are this many rows left until it's on the screen. So
/// it's usually there when the user gets to it.
const NEARBY: usize = 20;

impl Document {
    pub fn new(chat: &ChatState) -> Self {
        let mut document = Self::default();
        document.update(chat);
        document
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Shows rows that aren't from a chat. Only for a document that has no chat.
    pub fn show(&mut self, mut rows: Vec<Row>) -> Vec<Change> {
        item::keep_same(&self.rows, &mut rows);
        let mut edit = Edit::default();
        // Where each of the old rows is, unless they all are where they were.
        let mut places = HashMap::new();
        let is_same_order = self.rows.len() == rows.len()
            && self
                .rows
                .iter()
                .zip(&rows)
                .all(|(old, new)| old.key == new.key);
        if !is_same_order {
            places.extend(
                self.rows
                    .iter()
                    .enumerate()
                    .map(|(index, row)| (row.key, index)),
            );
        }
        let mut next = 0;
        for (index, row) in rows.into_iter().enumerate() {
            let place = match is_same_order {
                true => Some(index),
                false => places.get(&row.key).copied(),
            };
            let Some(place) = place.filter(|place| *place >= next) else {
                edit.replace(0, vec![row]);
                continue;
            };
            if place > next {
                edit.replace(place - next, Vec::new());
            }
            match self.rows[place].is_same(&row) {
                true => edit.keep(1),
                false => edit.replace(1, vec![row]),
            }
            next = place + 1;
        }
        edit.replace(self.rows.len() - next, Vec::new());
        edit.finish(&mut self.rows)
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
        let row = &self.rows[index];
        match (row.key.place, &*row.content) {
            // The hidden lines appear below the ones before it.
            (_, Content::Detail(Detail::Fold(_))) => index.saturating_sub(1),
            (Place::Prompt(number), _) => index - (number as usize).min(index),
            _ => index,
        }
    }

    /// The last row of what's only there because this one is open.
    pub fn end_of_open(&self, key: Key) -> Option<Key> {
        let index = self.find(key)?;
        let row = &self.rows[index];
        let Content::Line(Line {
            is_open: Some(true),
            ..
        }) = &*row.content
        else {
            return None;
        };
        let inside = self.rows[index + 1..].iter();
        let inside = inside.take_while(|it| it.key.turn == key.turn && it.level > row.level);
        inside.last().map(|row| row.key)
    }

    /// Whether one of these changes, which have just been made, is in there.
    pub fn is_in_open(&self, key: Key, changes: &[Change]) -> bool {
        let last = self.end_of_open(key).and_then(|last| self.find(last));
        let (Some(first), Some(last)) = (self.find(key), last) else {
            return false;
        };
        let mut new = changes.iter().map(|it| it.old.start..it.old.start + it.new);
        new.any(|rows| rows.start <= last && first < rows.end)
    }

    /// Whether one of these changes, which have just been made, is in the same part of its turn.
    pub fn is_beside(&self, key: Key, changes: &[Change]) -> bool {
        let mut new = changes
            .iter()
            .flat_map(|it| &self.rows[it.old.start..it.old.start + it.new]);
        new.any(|row| (row.key.turn, row.key.part) == (key.turn, key.part))
    }

    /// The last row of a box around code that starts with this row.
    pub fn end_of_box(&self, first: usize) -> usize {
        let rest = self.rows[first + 1..].iter();
        let same = rest.take_while(|row| match &*row.content {
            Content::Detail(detail) => detail.goes_on() == Some(true),
            Content::View(_) | Content::Drawn(_) => false,
            Content::Block { block, .. } => {
                matches!(&block.kind, Kind::Code(code) if !code.is_first)
            }
            _ => false,
        });
        first + same.count()
    }

    /// The images that belong together with one of this row: those of the call or of the group, or all
    /// that the prompt or the answers of this turn have. `at` is its number in the row.
    pub fn look_at(&self, index: usize, at: usize) -> Option<Look> {
        let images = |row: &Row| {
            let images = row.content.images();
            images.map_or(Vec::new(), |(_, images)| images.to_vec())
        };
        let row = self.rows.get(index)?;
        let own = images(row);
        if at >= own.len() {
            return None;
        }
        let is_together = |other: &Row| {
            matches!(
                (&*row.content, &*other.content),
                (Content::Prompt(_), Content::Prompt(_))
                    | (Content::Block { .. }, Content::Block { .. })
            )
        };
        let (_, turn) = self.turn_of(row.key)?;
        let others = |rows: Range<usize>| {
            let rows = self.rows[rows].iter().filter(|other| is_together(other));
            rows.flat_map(images).collect::<Vec<Image>>()
        };
        let mut all = others(turn.start..index);
        let at = all.len() + at;
        all.extend(own);
        all.extend(others(index + 1..turn.end));
        Some(Look { images: all, at })
    }

    /// The row with the buttons of the first question that waits for an answer.
    pub fn question(&self) -> Option<Key> {
        self.turns.last()?.question()
    }

    /// The row that's closest to one that's gone, for example because a question was answered.
    pub fn nearest(&self, key: Key) -> Option<usize> {
        if self.turns.is_empty() {
            return None;
        }
        let (_, rows) = self.turn_of(key)?;
        let last = rows.end.checked_sub(1).filter(|_| !rows.is_empty())?;
        if let Place::Working | Place::Footer = key.place {
            return Some(last);
        }
        // The parts of a turn are in the order of their numbers, except for its first and last row.
        let is_before = |index: &usize| {
            let row = self.rows[*index].key;
            row.part <= key.part && !matches!(row.place, Place::Working | Place::Footer)
        };
        Some(rows.rev().find(is_before).unwrap_or(last))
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
        let is_active_elsewhere = self.around.activity != chat.activity;
        self.around.activity.clone_from(&chat.activity);
        let mut edit = Edit::default();
        self.update_older(chat.turns_next_cursor.as_deref(), &mut edit);

        let ended = chat.turns.iter().map(View::ended);
        let active = chat.active_turn.iter().map(View::active);
        let last = chat.turns.len() + usize::from(chat.active_turn.is_some());
        // From the first turn on that isn't where it was, those that weren't found yet, in the
        // reverse order. Usually there are none, because moving thousands of turns takes time.
        let mut waiting = Vec::new();
        // How many rows are gone with the turns before which one.
        let mut gone = Vec::new();
        let mut has_new_list = false;
        for (index, view) in ended.chain(active).enumerate() {
            if self.turns.get(index).is_none_or(|turn| turn.id != view.id) {
                waiting.extend(self.turns.drain(index..).rev());
                let turn = self.find_turn(&view, &mut waiting, |count| gone.push((index, count)));
                self.turns.push(turn);
            }
            let turn = &mut self.turns[index];
            let has_changed = turn.update(&view, index + 1 == last);
            turn.is_stale |= has_changed || turn.is_live() && is_active_elsewhere;
            if has_changed && turn.take_new_list() {
                has_new_list = true;
                let list = turn.outcome().map_or("", |it| &it.summary.list);
                let undos = &mut self.around.undos;
                undos.retain(|it, state| it.turn != turn.number || state.is_about(list));
            }
        }
        if has_new_list {
            // What's in the list of the session may be in any other one, too.
            self.around.lists += 1;
            self.around.version = Some(self.around.lists.to_string());
            for turn in &mut self.turns {
                turn.is_stale |= turn.forget_lists();
            }
        }
        waiting.extend(self.turns.drain(last..).rev());
        gone.extend(waiting.iter().rev().map(|turn| (last, turn.count)));
        self.mark_outdated();
        let mut gone = gone.into_iter().peekable();
        for (index, turn) in self.turns.iter_mut().enumerate() {
            while let Some((_, count)) = gone.next_if(|(before, _)| *before == index) {
                edit.replace(count, Vec::new());
            }
            match turn.is_stale {
                true => edit.lay_out(turn, &mut self.around),
                false => edit.keep(turn.count),
            }
        }
        gone.for_each(|(_, count)| edit.replace(count, Vec::new()));
        edit.finish(&mut self.rows)
    }

    /// The turn that this is about, or a new one. All turns before it are gone, and `forget` gets to know
    /// how many rows each of them had.
    fn find_turn(
        &mut self,
        view: &View,
        waiting: &mut Vec<Turn>,
        forget: impl FnMut(usize),
    ) -> Turn {
        let Some(same) = waiting.iter().rposition(|turn| turn.id == view.id) else {
            self.next_turn += 1;
            return Turn::new(self.next_turn, view);
        };
        let gone = waiting.drain(same + 1..).rev();
        gone.map(|turn| turn.count).for_each(forget);
        waiting.pop().expect("it was found")
    }

    /// If something has woken the agent up, the last turn says what has come of everything since the
    /// user has written something. So what the turns before it say about that is outdated.
    fn mark_outdated(&mut self) {
        // The first turn that a later one speaks for.
        let mut first: Option<String> = None;
        for turn in self.turns.iter_mut().rev() {
            turn.set_outdated(first.is_some());
            match &first {
                Some(id) if *id == turn.id => first = None,
                Some(_) => {}
                None => {
                    let from = turn
                        .outcome()
                        .and_then(|outcome| outcome.summary.from.as_ref());
                    first = from.filter(|from| **from != turn.id).cloned();
                }
            }
        }
    }

    /// The row that's opened or closed if somebody does that with this one.
    pub(crate) fn opener(key: Key) -> Key {
        Key {
            place: match key.place {
                // Any row of a prompt stands for all of it.
                Place::Prompt(_) => Place::Prompt(0),
                // They're from the steps in there.
                Place::AllRecordings => Place::Group,
                place => place,
            },
            ..key
        }
    }

    /// Opens or closes what this row stands for.
    pub fn toggle(&mut self, key: Key) -> Vec<Change> {
        let key = Self::opener(key);
        let row = self.find(key).map(|row| &*self.rows[row].content);
        let was_open = match row {
            Some(Content::Line(line)) => line.is_open == Some(true),
            _ => self.around.open.contains(&key),
        };
        let (from, to) = match was_open {
            true => (&mut self.around.open, &mut self.around.closed),
            false => (&mut self.around.closed, &mut self.around.open),
        };
        from.remove(&key);
        to.insert(key);
        // Whoever goes on has read what the host has said about the last one.
        self.around.undos.retain(|it, state| {
            *state == undo::State::UnderWay || (it.turn, it.part) != (key.turn, key.part)
        });
        self.make_again(key, !was_open)
    }

    /// The user wants to take back what this row is about, or to put it back again. `is_sure` says that they want it
    /// although not all of it is from the agent for certain. The host has to do what this returns.
    pub fn undo(&mut self, key: Key, is_sure: bool) -> (Option<undo::Order>, Vec<Change>) {
        let row = self.find(key).map(|row| &*self.rows[row].content);
        let wanted = match row {
            Some(Content::Detail(Detail::Undo(offer))) => offer.order(is_sure),
            _ => None,
        };
        let Some(undo) = wanted else {
            return (None, Vec::new());
        };
        let changes = self.set_undo(key, undo::State::UnderWay);
        (Some(undo::Order { key, undo }), changes)
    }

    /// They don't want it any more, because not all of it is from the agent for certain.
    pub fn leave(&mut self, key: Key) -> Vec<Change> {
        self.set_undo(key, undo::State::Ready)
    }

    /// What has come of it, or why nobody knows. If something has changed, the chat says where the new list is.
    pub fn undone(&mut self, order: &undo::Order, answer: Result<Undid, String>) -> Vec<Change> {
        self.set_undo(order.key, undo::State::of(answer))
    }

    fn set_undo(&mut self, key: Key, state: undo::State) -> Vec<Change> {
        match state {
            undo::State::Ready => self.around.undos.remove(&key),
            state => self.around.undos.insert(key, state),
        };
        self.make_again(key, false)
    }

    /// Loads again what a row is about, because that didn't work.
    pub fn try_again(&mut self, key: Key) -> Vec<Change> {
        self.make_again(key, true)
    }

    fn make_again(&mut self, key: Key, tries_again: bool) -> Vec<Change> {
        self.around.contents.tries_again = tries_again;
        self.around.drawings.tries_again = tries_again;
        let changes = self.renew(|turn| {
            let is_it = turn.number == key.turn;
            if is_it {
                turn.forget(key);
            }
            is_it
        });
        self.around.contents.tries_again = false;
        self.around.drawings.tries_again = false;
        changes
    }

    pub fn is_open(&self, key: Key) -> bool {
        self.around.open.contains(&key)
    }

    /// What has to be loaded, because the user wants to see it.
    pub fn take_wanted(&mut self) -> Vec<Read> {
        self.around.contents.take_wanted()
    }

    /// Takes a content that has been loaded, or why that didn't work.
    pub fn loaded(
        &mut self,
        read: &Read,
        result: Result<ResourceReadResult, String>,
    ) -> Vec<Change> {
        self.around.contents.loaded(read, result);
        let name = read.name();
        self.renew(|turn| turn.forget_content(&name))
    }

    /// Which extensions draw blocks of code. `None` if no extension may draw anything here, whether
    /// that's code or what the user sees of a tool.
    pub fn set_painters(&mut self, painters: Option<Painters>) -> Vec<Change> {
        let drawings = &mut self.around.drawings;
        let was_off = std::mem::replace(&mut drawings.is_off, painters.is_none());
        let languages = drawings.set_painters(painters.unwrap_or_default());
        let has_switched = was_off != drawings.is_off;
        if drawings.is_off {
            drawings.clear();
        }
        match languages {
            None if !has_switched => Vec::new(),
            languages => {
                let languages = languages.unwrap_or_default();
                self.renew(|turn| turn.forget_drawings(has_switched, &languages))
            }
        }
    }

    /// These rows are on the screen. Returns what has to be drawn for them and for those nearby. It
    /// says that only once, and [`Self::drawn`] is the answer.
    pub fn see(&mut self, rows: Range<usize>) -> Vec<Order> {
        let last = self.rows.len();
        let start = rows.start.saturating_sub(NEARBY).min(last);
        self.near = start..(rows.end + NEARBY).min(last);
        let wanted = self.rows[self.near.clone()].iter();
        let wanted = wanted.filter(|row| row.is_wanted);
        let mut subjects: Vec<_> = wanted.filter_map(|row| row.subject.as_ref()).collect();
        subjects.dedup();
        let drawings = &mut self.around.drawings;
        let orders = subjects.into_iter().filter_map(|it| drawings.ask(it));
        orders.collect()
    }

    /// The order that somebody waits for, if there's one about this subject.
    pub fn order(&self, subject: Subject) -> Option<Order> {
        self.around.drawings.order(subject)
    }

    /// Takes what was made for an order, or why that didn't work. If it's empty, the extension
    /// doesn't want to draw this. Nothing happens if there's a newer order by now.
    pub fn drawn(&mut self, order: &Order, result: Result<Sheet, String>) -> Vec<Change> {
        let shown = match result {
            Ok(sheet) if sheet.is_empty() => Shown::Nothing,
            Ok(sheet) => Shown::Sheet(Arc::new(sheet)),
            Err(problem) => Shown::Failed(safe::message(&problem).into_owned()),
        };
        let drawings = &mut self.around.drawings;
        if !drawings.answered(order, shown) {
            return Vec::new();
        }
        let near = self.rows.iter().take(self.near.end).skip(self.near.start);
        let mut seen: Vec<_> = near.filter_map(|row| row.subject.as_ref()).collect();
        seen.push(&order.subject);
        seen.dedup();
        let mut gone = drawings.make_room(|it| seen.iter().any(|seen| ***seen == *it));
        gone.push(order.subject.clone());
        self.renew(|turn| turn.forget_subjects(&gone))
    }
    /// If a row is in the drawing of a block of code: all rows of that drawing, and those of the code
    /// as the model has written it.
    pub(crate) fn written(&self, index: usize) -> Option<(Range<usize>, Vec<Row>)> {
        let key = self.rows.get(index)?.key;
        let Place::Drawn(block, _) = key.place else {
            return None;
        };
        let is_same = |row: &&Row| {
            let is_same_block = matches!(row.key.place, Place::Drawn(it, _) if it == block);
            is_same_block && (row.key.turn, row.key.part) == (key.turn, key.part)
        };
        let before = self.rows[..index].iter().rev().take_while(is_same);
        let start = index - before.count();
        // The code is there instead of the drawing.
        if let Content::Drawn(drawn) = &*self.rows[start].content
            && drawn.shows_code == Some(true)
        {
            return None;
        }
        let end = index + self.rows[index..].iter().take_while(is_same).count();
        let turn = self.turns.iter().find(|turn| turn.number == key.turn)?;
        let item = turn.items.iter().find(|item| item.part == key.part)?;
        Some((start..end, item.written(key.turn, block as usize)?))
    }

    /// Remembers what the user has decided about a call or a turn, until the host knows it. If
    /// there's a problem, the host won't, and the user can decide again.
    pub fn sent(&mut self, id: &str, wish: Wish, problem: Option<String>) -> Vec<Change> {
        let problem = problem.map(|problem| safe::message(&problem).into_owned());
        self.renew(|turn| turn.sent(id, wish, problem.clone()))
    }

    /// Older turns are being loaded, or that didn't work.
    pub fn older(&mut self, older: Older) -> Vec<Change> {
        let Some((_, state)) = &mut self.older else {
            return Vec::new();
        };
        *state = match older {
            Older::Failed(problem) => Older::Failed(safe::message(&problem).into_owned()),
            older => older,
        };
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

    /// Why they couldn't be loaded.
    pub fn older_problem(&self) -> Option<&str> {
        match &self.older {
            Some((_, Older::Failed(problem))) => Some(problem),
            _ => None,
        }
    }

    /// The same, also if somebody has asked for them already.
    pub fn older_cursor(&self) -> Option<&str> {
        self.older.as_ref().map(|(cursor, _)| &**cursor)
    }

    pub fn set_models(&mut self, models: Models) -> Vec<Change> {
        if models == self.around.models {
            return Vec::new();
        }
        self.around.models = models;
        self.renew(|_| true)
    }

    /// Whether there's a button that stops the agent.
    pub fn set_shows_stop(&mut self, shows_stop: bool) -> Vec<Change> {
        self.around.hides_stop = !shows_stop;
        self.renew(|turn| turn.is_live())
    }

    /// The name of the device where the agent works, if that's another one. Every question says it.
    pub fn set_device(&mut self, name: Option<&str>) -> Vec<Change> {
        let device = name.map(|name| match safe::joined(name, LONGEST_NAME) {
            // Nobody should think that it's this one.
            name if name.is_empty() => "another device".to_owned(),
            name => name,
        });
        if device == self.around.device {
            return Vec::new();
        }
        self.around.device = device;
        self.renew(Turn::forget_decisions)
    }

    /// Whether the agent works on another device.
    pub fn is_far(&self) -> bool {
        self.around.device.is_some()
    }

    /// Whether the user may only watch. Then the rows offer nothing that would change something.
    pub fn set_view_only(&mut self, is_view_only: bool) -> Vec<Change> {
        if is_view_only == self.around.is_view_only {
            return Vec::new();
        }
        self.around.is_view_only = is_view_only;
        // Whoever may only watch can't let an extension draw something.
        let languages = self.around.drawings.languages();
        self.renew(|turn| {
            let has_code = turn.forget_drawings(false, &languages);
            let has_outcome = turn.forget_outcome();
            turn.forget_decisions() || has_code || has_outcome
        })
    }

    pub fn is_view_only(&self) -> bool {
        self.around.is_view_only
    }

    /// Whether a question also has a button that allows everything from now on.
    pub fn set_offers_all(&mut self, offers_all: bool) -> Vec<Change> {
        if offers_all == self.around.offers_all {
            return Vec::new();
        }
        self.around.offers_all = offers_all;
        self.renew(Turn::forget_decisions)
    }

    /// The turn that a row belongs to, and all rows of it. Without a chat, that's everything.
    fn turn_of(&self, key: Key) -> Option<(usize, Range<usize>)> {
        if self.turns.is_empty() {
            return Some((0, 0..self.rows.len()));
        }
        let mut start = self.older_count();
        for (index, turn) in self.turns.iter().enumerate() {
            if turn.number == key.turn {
                return Some((index, start..start + turn.count));
            }
            start += turn.count;
        }
        None
    }

    /// Lays out some turns again, because something else that they depend on has changed. `forget`
    /// says for each turn whether it's one of them.
    fn renew(&mut self, mut forget: impl FnMut(&mut Turn) -> bool) -> Vec<Change> {
        let mut edit = Edit::default();
        edit.keep(self.older_count());
        for turn in &mut self.turns {
            if forget(turn) {
                edit.lay_out(turn, &mut self.around);
                // Not together with the next turn, because there's more that stays between them.
                edit.flush();
            } else {
                edit.keep(turn.count);
            }
        }
        edit.finish(&mut self.rows)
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
            frame: Frame::None,
            subject: None,
            is_wanted: false,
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

    /// Makes the rows of a turn again, but only those that can have changed.
    fn lay_out(&mut self, turn: &mut Turn, around: &mut Around) {
        turn.is_stale = false;
        let (kept, rows) = turn.lay_out(around);
        let before = std::mem::replace(&mut turn.count, kept + rows.len());
        self.keep(kept);
        self.replace(before - kept, rows);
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
