//! Undo, in steps that make sense: a word, a paste, a run of deleted characters.

use std::collections::VecDeque;

use crate::{content::Selection, fragment::Fragment};

/// More than anyone goes back. Older steps are forgotten, so that a day of work with large texts
/// doesn't fill the memory.
const MOST_STEPS: usize = 10_000;
const MOST_BYTES: usize = 32 << 20;

/// One replacement in the text.
#[derive(Clone, Debug)]
pub struct Change {
    pub at: usize,
    pub removed: Fragment,
    pub inserted: Fragment,
}

impl Change {
    fn size(&self) -> usize {
        self.removed.len() + self.inserted.len()
    }
}

/// What can become one step with what came before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Typing,
    Deleting,
    /// Always a step of its own.
    Other,
}

#[derive(Debug)]
pub struct Step {
    kind: Kind,
    /// In the order in which they were made.
    pub changes: Vec<Change>,
    pub before: Selection,
    pub after: Selection,
}

#[derive(Debug, Default)]
pub struct History {
    steps: VecDeque<Step>,
    /// How many of them are done. The others were undone.
    done: usize,
    bytes: usize,
    /// The next change starts a new step in any case.
    is_sealed: bool,
}

impl History {
    /// Call this when the user moves the cursor or does something else in between.
    pub fn seal(&mut self) {
        self.is_sealed = true;
    }

    pub fn record(
        &mut self,
        kind: Kind,
        changes: Vec<Change>,
        before: Selection,
        after: Selection,
    ) {
        if changes.is_empty() {
            return;
        }
        for undone in self.steps.drain(self.done..) {
            self.bytes -= undone.changes.iter().map(Change::size).sum::<usize>();
        }
        self.bytes += changes.iter().map(Change::size).sum::<usize>();

        let is_sealed = std::mem::replace(&mut self.is_sealed, false);
        let last = self.steps.back_mut().filter(|last| {
            !is_sealed && kind != Kind::Other && last.kind == kind && last.changes.len() == 1
        });
        let mut changes = changes;
        if let Some(last) = last
            && let [change] = changes.as_mut_slice()
            && join(&mut last.changes[0], change, kind)
        {
            last.after = after;
        } else {
            self.steps.push_back(Step {
                kind,
                changes,
                before,
                after,
            });
        }

        while self.steps.len() > MOST_STEPS || self.bytes > MOST_BYTES && self.steps.len() > 1 {
            let oldest = self.steps.pop_front();
            let oldest = oldest.iter().flat_map(|step| &step.changes);
            self.bytes -= oldest.map(Change::size).sum::<usize>();
        }
        self.done = self.steps.len();
    }

    /// The step to take back.
    pub fn undo(&mut self) -> Option<&Step> {
        self.is_sealed = true;
        self.done = self.done.checked_sub(1)?;
        self.steps.get(self.done)
    }

    /// The step to do again.
    pub fn redo(&mut self) -> Option<&Step> {
        self.is_sealed = true;
        let step = self.steps.get(self.done)?;
        self.done += 1;
        Some(step)
    }
}

/// Chinese and Japanese have no spaces between words. There, whatever an input method gives in one
/// go is a step.
pub fn is_step_of_its_own(text: &str) -> bool {
    text.contains(|character| {
        matches!(character, '\u{3000}'..='\u{312f}' | '\u{3400}'..='\u{9fff}'
            | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}')
    })
}

/// Adds a change to the one before it, if both are parts of the same word or of the same deletion.
fn join(last: &mut Change, next: &mut Change, kind: Kind) -> bool {
    match kind {
        Kind::Typing => {
            let is_new_word = last.inserted.text().ends_with(char::is_whitespace)
                && !next.inserted.text().starts_with(char::is_whitespace);
            if is_new_word || !next.removed.is_empty() || next.at != last.at + last.inserted.len() {
                return false;
            }
            last.inserted.push(std::mem::take(&mut next.inserted));
        }
        Kind::Deleting => {
            if !last.inserted.is_empty() || !next.inserted.is_empty() {
                return false;
            }
            if next.at + next.removed.len() == last.at {
                last.removed.push_front(std::mem::take(&mut next.removed));
                last.at = next.at;
            } else if next.at == last.at {
                last.removed.push(std::mem::take(&mut next.removed));
            } else {
                return false;
            }
        }
        Kind::Other => return false,
    }
    true
}
