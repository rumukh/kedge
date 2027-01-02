//! What was in a file at some moment.
//!
//! Nobody saves each version of a file. But what's different between two of them is saved, and so are their hashes. So
//! from one content, all others follow. If a hash isn't the right one then, nobody knows that content.

use std::collections::{HashMap, VecDeque};

use crate::{
    back::Text,
    rules::{Evidence, Undone},
    state::{File, Hash, State},
};

/// The contents of one file.
#[derive(Default)]
pub struct Contents<'a> {
    known: HashMap<Hash, Text>,
    changes: Vec<Change<'a>>,
    in_git: VecDeque<FromGit<'a>>,
}

/// Gets a content from Git. That takes a moment, so nobody does it before it's necessary.
type FromGit<'a> = Box<dyn FnOnce() -> Option<Vec<u8>> + 'a>;

struct Change<'a> {
    before: &'a State,
    after: &'a State,
    /// What's different, one after the other.
    differences: Vec<&'a str>,
}

impl<'a> Contents<'a> {
    /// As it's on a disk, now or once.
    pub fn add(&mut self, bytes: &[u8]) {
        if let Some(text) = Text::new(bytes) {
            self.known.insert(Hash::of(bytes), text);
        }
    }

    /// As it's in a commit. The first one is asked first.
    pub fn add_from_git(&mut self, get: impl FnOnce() -> Option<Vec<u8>> + 'a) {
        self.in_git.push_back(Box::new(get));
    }

    /// Nobody knows how its lines ended on the disk.
    fn know_from_git(&mut self, bytes: &[u8]) {
        let file = File::in_git(bytes);
        let Some(text) = file.text.as_ref().and_then(|_| Text::new(bytes)) else {
            return;
        };
        let text = text.with_any_ends();
        for hash in file.hash.into_iter().chain(file.on_windows) {
            self.known.entry(hash).or_insert_with(|| text.clone());
        }
    }

    /// Everything that the report of a turn knows about the file.
    pub fn add_turn(&mut self, evidence: &'a Evidence, name: &str) {
        for text in evidence.texts.values() {
            self.add(text.as_bytes());
        }
        for it in evidence.undone.iter().filter(|it| *it.name == *name) {
            self.add_undone(it);
        }
        for piece in evidence.files.get(name).into_iter().flatten() {
            let differences = piece.differences.iter();
            let differences = differences.map(|it| it.text.as_deref());
            if let Some(differences) = differences.collect::<Option<Vec<_>>>()
                && !differences.is_empty()
            {
                self.changes.push(Change {
                    before: &piece.before,
                    after: &piece.after,
                    differences,
                });
            }
        }
    }

    fn add_undone(&mut self, undone: &'a Undone) {
        let difference = undone.difference.as_ref().and_then(|it| it.text.as_deref());
        self.changes.extend(difference.map(|difference| Change {
            before: &undone.before,
            after: &undone.after,
            differences: vec![difference],
        }));
    }

    /// `None` if nobody knows it, or if it isn't text. A file that isn't there has none.
    pub fn of(&mut self, state: &State) -> Option<Text> {
        loop {
            if let Some(text) = self.get(state) {
                return Some(text.clone());
            }
            let new: Vec<(Hash, Text)> = self
                .changes
                .iter()
                .filter_map(|it| self.follow(it))
                .flatten()
                .collect();
            if new.is_empty() {
                let bytes = self.in_git.pop_front()?();
                bytes.iter().for_each(|bytes| self.know_from_git(bytes));
            }
            self.known.extend(new);
        }
    }

    fn get(&self, state: &State) -> Option<&Text> {
        static NOTHING: Text = Text::nothing();
        let Some(file) = state else {
            return Some(&NOTHING);
        };
        let mut hashes = file.hash.iter().chain(&file.on_windows);
        hashes.find_map(|hash| self.known.get(hash))
    }

    /// If only one side is known, the other one follows.
    fn follow(&self, change: &Change) -> Option<Vec<(Hash, Text)>> {
        let (from, to, goes_back) = match (self.get(change.before), self.get(change.after)) {
            (Some(text), None) => (text, change.after, false),
            (None, Some(text)) => (text, change.before, true),
            _ => return None,
        };
        let mut text = from.clone();
        let steps = change.differences.len();
        for step in 0..steps {
            let at = if goes_back { steps - 1 - step } else { step };
            text = text.after(change.differences[at], goes_back)?;
        }
        let file = to.as_ref()?;
        let text = text.exactly(file)?;
        let hashes = file.hash.iter().chain(&file.on_windows);
        Some(hashes.map(|hash| (hash.clone(), text.clone())).collect())
    }
}
