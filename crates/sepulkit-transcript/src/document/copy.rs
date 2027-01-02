//! What a search has to know about a chat, see [`find`](crate::find), and how what it has found
//! becomes visible.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use ahp_types::{common::Uri, state::Message};

use super::{
    Change, Document,
    drawing::HEAD,
    item::{Context, Item, Kind, Opened},
    prompt,
    row::{Content, Key, Place, Row},
};
use crate::{
    call::{Call, Section},
    contents::Contents,
    drawings::Drawings,
    markdown,
};

/// Everything that people can read in a turn, for another thread. It's made in no time, because it
/// shares what's long in there.
pub struct Copy {
    pub turn: u32,
    /// The prompt is the first one.
    pub parts: Vec<Piece>,
}

/// A part of a turn.
pub struct Piece {
    /// Its number in keys.
    pub number: u32,
    pub source: Source,
    turn: u32,
    /// The prompt has none.
    item: Option<Item>,
    /// The rows in which extensions have drawn some text.
    drawn: Vec<Row>,
}

/// What a part is made of. As long as that's the same, so are its texts.
#[derive(Clone)]
pub enum Source {
    Prompt(Arc<Message>),
    Call(Arc<Call>),
    Other,
}

impl Source {
    pub fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Prompt(one), Self::Prompt(other)) => Arc::ptr_eq(one, other),
            (Self::Call(one), Self::Call(other)) => Arc::ptr_eq(one, other),
            _ => false,
        }
    }
}

impl Copy {
    pub fn new(turn: u32, prompt: Arc<Message>, items: &[Item]) -> Self {
        let prompt = Piece::of_prompt(turn, prompt);
        // What has come of a turn only counts what's in the turn already.
        let is_worth_it = |item: &&Item| !item.is_invisible() && item.outcome().is_none();
        let items = items.iter().filter(is_worth_it);
        let items = items.map(|item| Piece::of_item(turn, item));
        Self {
            turn,
            parts: [prompt].into_iter().chain(items).collect(),
        }
    }
}

impl Piece {
    pub fn of_prompt(turn: u32, prompt: Arc<Message>) -> Self {
        Self {
            number: 0,
            source: Source::Prompt(prompt),
            turn,
            item: None,
            drawn: Vec::new(),
        }
    }

    pub fn of_item(turn: u32, item: &Item) -> Self {
        let drawn: Vec<Row> = item.drawn().cloned().collect();
        Self {
            number: item.part,
            source: match &item.kind {
                Kind::Call(call) if drawn.is_empty() => Source::Call(call.clone()),
                _ => Source::Other,
            },
            turn,
            item: Some(item.copy()),
            drawn,
        }
    }

    /// All rows that it would have if everything in there was open, and the names of the large contents
    /// that they're made of. If one of those isn't there, `contents` wants it from then on. For a long
    /// output, this takes a moment.
    pub fn rows(&mut self, contents: &mut Contents) -> (Vec<Row>, Vec<Uri>) {
        let Some(item) = &mut self.item else {
            let rows = match &self.source {
                Source::Prompt(message) => prompt::rows(self.turn, message, None, true),
                _ => Vec::new(),
            };
            return (rows, Vec::new());
        };
        let context = &mut Context {
            turn: self.turn,
            turn_id: "",
            open: Opened::Everything,
            closed: &HashSet::new(),
            contents,
            drawings: &Drawings::off(),
            failure: None,
            is_last: false,
            device: None,
            is_view_only: true,
            offers_all: false,
            undos: &HashMap::new(),
            version: None,
        };
        let rows = item.rows(context).0;
        // Where an extension has drawn some code, people read that instead.
        let mut all = Vec::with_capacity(rows.len());
        let mut is_drawn = false;
        for row in rows {
            let block = row.key.block();
            if !goes_on(&row.content) {
                let drawing = self.drawn.iter().filter(|it| it.key.block() == block);
                let count = all.len();
                all.extend(drawing.filter(|_| block.is_some()).cloned());
                is_drawn = all.len() > count;
            }
            if !is_drawn {
                all.push(row.clone());
            }
        }
        if let Source::Other = self.source
            && !item.is_text()
        {
            all.extend_from_slice(&self.drawn);
        }
        let used = item.used().to_vec();
        // They can be long, and nobody needs them twice.
        item.hide();
        (all, used)
    }
}

/// Whether it's the rest of the code in the row before it.
fn goes_on(content: &Content) -> bool {
    let Content::Block { block, .. } = content else {
        return false;
    };
    matches!(&block.kind, markdown::Kind::Code(code) if !code.is_first)
}

/// What's new in a chat.
pub struct Copies {
    /// The numbers of all turns that there are, in their order.
    pub order: Vec<u32>,
    /// Those that are new or different, the last one first.
    pub turns: Vec<Copy>,
    /// There are more of them than somebody wanted at once.
    pub has_more: bool,
}

impl Document {
    /// The turns that have changed since the last time, but at most so many.
    pub fn copies(&mut self, most: usize) -> Copies {
        let order = self.turns.iter().map(|turn| turn.number).collect();
        let mut new = self.turns.iter_mut().rev().filter(|turn| !turn.is_copied);
        let turns = new.by_ref().take(most).map(|turn| turn.copy()).collect();
        Copies {
            order,
            turns,
            has_more: new.next().is_some(),
        }
    }

    /// The next search knows nothing yet.
    pub fn forget_copies(&mut self) {
        self.turns
            .iter_mut()
            .for_each(|turn| turn.is_copied = false);
    }

    /// Opens what hides a row, or closes what was only `opened` for another one before. That's one step,
    /// and there can be several, so this has to be called until it returns `None`. `is_it` says whether
    /// it's this row already.
    pub fn uncover(
        &mut self,
        key: Key,
        opened: &mut Vec<Key>,
        is_it: impl Fn(&Content) -> bool,
    ) -> Option<Vec<Change>> {
        let covers = self.covers(key);
        let mut others: Vec<Key> = opened.extract_if(.., |it| !covers.contains(it)).collect();
        let changes = self.cover(&mut others);
        opened.extend(others);
        if changes.is_some() {
            return changes;
        }
        let row = self.find(key).map(|index| &self.rows[index]);
        if row.is_some_and(|row| is_it(&row.content)) {
            return None;
        }
        let mut covers = covers.into_iter();
        let cover = covers.find(|cover| !self.around.open.contains(cover))?;
        self.around.open.insert(cover);
        opened.push(cover);
        Some(self.make_again(cover, true))
    }

    /// Closes the last one of these, in the same way.
    pub fn cover(&mut self, opened: &mut Vec<Key>) -> Option<Vec<Change>> {
        // The user may have closed some of them.
        let is_open = |key: &Key| self.around.open.contains(key);
        let last = opened.iter().rposition(is_open);
        let last = last.map(|last| opened.remove(last))?;
        self.around.open.remove(&last);
        Some(self.make_again(last, false))
    }

    /// What can hide a row while it's closed.
    fn covers(&self, key: Key) -> Vec<Key> {
        let with = |place| Key { place, ..key };
        let mut covers = Vec::new();
        let turn = self.turns.iter().find(|turn| turn.number == key.turn);
        let item = turn.and_then(|turn| {
            let item = turn.items.iter().position(|item| item.part == key.part)?;
            Some((turn, item))
        });
        if let Some((turn, item)) = item {
            covers.extend(turn.group_of(item));
            if key.place != Place::Line && !turn.items[item].is_text() {
                covers.push(with(Place::Line));
            }
        }
        match key.place {
            Place::Detail(Section::Start | Section::End, _) => {
                covers.push(with(Place::Detail(Section::Fold, 0)));
            }
            Place::Detail(section @ (Section::Code | Section::File(_)), _) => {
                covers.push(with(Place::Detail(section, 0)));
            }
            Place::Prompt(_) => covers.push(prompt::key(key.turn, 0)),
            // It can be in the middle of some code that an extension has drawn.
            Place::Block(block) => {
                let is_head = |other: &Key| {
                    let is_before = matches!(other.place, Place::Drawn(it, HEAD) if it <= block);
                    is_before && other.part == key.part
                };
                let rows = self.turn_of(key).map(|(_, rows)| rows);
                let mut keys = self.rows[rows.unwrap_or_default()].iter().rev();
                covers.extend(keys.find_map(|row| Some(row.key).filter(is_head)));
            }
            _ => {}
        }
        covers
    }
}
