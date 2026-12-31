//! Undo, in steps that make sense: a word, a paste, a run of deleted characters.

use std::{collections::VecDeque, ops::Range};

use sepulkit_core::id::PromptId;

use crate::{
    content::Selection,
    document::Mark,
    fragment::{Chip, Fragment},
};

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

/// What has a place in the text without being part of it.
#[derive(Clone, Debug, Default)]
pub struct Places {
    pub selection: Selection,
    /// Where something is still being pasted.
    pub marks: Vec<(Mark, Range<usize>)>,
}

#[derive(Debug)]
pub struct Step {
    kind: Kind,
    /// In the order in which they were made.
    pub changes: Vec<Change>,
    pub before: Places,
    pub after: Places,
    /// The prompt that has left with it.
    sent: Option<PromptId>,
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

    pub fn record(&mut self, kind: Kind, changes: Vec<Change>, before: Places, after: Places) {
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
                sent: None,
            });
        }

        while self.steps.len() > MOST_STEPS || self.bytes > MOST_BYTES && self.steps.len() > 1 {
            let oldest = self.steps.pop_front();
            let oldest = oldest.iter().flat_map(|step| &step.changes);
            self.bytes -= oldest.map(Change::size).sum::<usize>();
        }
        self.done = self.steps.len();
    }

    /// Call this when something was put above everything else. That's not a step, because undo is for
    /// what the user has done.
    pub fn move_down(&mut self, by: usize) {
        for step in &mut self.steps {
            for change in &mut step.changes {
                change.at += by;
            }
            for Places { selection, marks } in [&mut step.before, &mut step.after] {
                selection.anchor += by;
                selection.head += by;
                for (_, place) in marks {
                    *place = place.start + by..place.end + by;
                }
            }
        }
    }

    /// Changes the chips in everything that undo and redo can bring back.
    pub fn change_chips(&mut self, change: impl Fn(&Chip) -> Chip) {
        for step in &mut self.steps {
            for Change {
                removed, inserted, ..
            } in &mut step.changes
            {
                removed.change_chips(&change);
                inserted.change_chips(&change);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    #[cfg(test)]
    pub fn is_counted(&self) -> bool {
        let changes = self.steps.iter().flat_map(|step| &step.changes);
        self.bytes == changes.map(Change::size).sum::<usize>()
    }

    /// Says which prompt has left with the last step.
    pub fn mark_sent(&mut self, id: PromptId) {
        if let Some(last) = self.steps.back_mut() {
            last.sent = Some(id);
        }
    }

    /// The step with which a prompt has left.
    pub fn find_sent(&self, id: PromptId) -> Option<usize> {
        self.steps.iter().rposition(|step| step.sent == Some(id))
    }

    /// Whether nothing has come after a step, not even something that was undone.
    pub fn is_last(&self, step: usize) -> bool {
        step + 1 == self.done && self.done == self.steps.len()
    }

    /// The prompt that has left with this step didn't get anywhere, so the step is wrong. If it's
    /// done, neither this one nor the ones before it can be undone any more.
    ///
    /// Returns whether it's undone, so that the user already has the prompt.
    pub fn forget_sent(&mut self, step: usize) -> bool {
        let is_undone = step >= self.done;
        let forgotten = if !is_undone {
            let kept = self.steps.split_off(step + 1);
            self.done -= step + 1;
            std::mem::replace(&mut self.steps, kept)
        } else if step + 1 == self.steps.len() {
            self.steps.split_off(step)
        } else {
            // The user may still want to do again what comes after it.
            VecDeque::new()
        };
        let forgotten = forgotten.iter().flat_map(|step| &step.changes);
        self.bytes -= forgotten.map(Change::size).sum::<usize>();
        // If another prompt was undone with it, that's the one that the user sees.
        is_undone
            && self
                .steps
                .range(self.done..step)
                .all(|step| step.sent.is_none())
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
