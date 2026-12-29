//! Older turns, read from the disk in pages.
//!
//! A turn that isn't the newest one never changes any more. So these can be read at any time and
//! on any thread, without disturbing the agent.

use std::io;

use ahp_types::state::Turn;
use sepulkit_core::id::PromptId;
use sepulkit_store::{Reader, StoreError};

use crate::{content::Talk, names, show};

/// How much a page may have.
#[derive(Clone, Copy, Debug)]
pub struct Limit {
    pub turns: usize,
    /// As JSON. The turn that goes beyond it is the last one, so a page is never empty.
    pub bytes: usize,
}

impl Limit {
    /// What a client gets each time it wants to see more.
    pub const PAGE: Self = Self {
        turns: 20,
        bytes: 1024 * 1024,
    };

    /// AHP wants everything if a client doesn't say how much it needs. But a session can have
    /// gigabytes, which would help nobody. The client can go on from here like all others.
    pub const EVERYTHING: Self = Self {
        turns: 1_000_000,
        bytes: 64 * 1024 * 1024,
    };
}

/// In turns.
const LARGEST_BATCH: usize = 100;

pub struct Page {
    /// Oldest first.
    pub turns: Vec<Turn>,
    /// Whether there are still older ones.
    pub has_older: bool,
}

impl Page {
    /// Leads to the turns before these, if there are any.
    pub fn cursor(&self) -> Option<String> {
        let oldest = self.turns.first().filter(|_| self.has_older);
        oldest.map(|turn| cursor(&turn.id))
    }

    /// Adds older turns until it has as many as other pages. Blocks.
    pub fn fill(&mut self, reader: &Reader, talk: Talk) -> Result<(), StoreError> {
        let limit = Limit {
            turns: Limit::PAGE.turns.saturating_sub(self.turns.len()),
            ..Limit::PAGE
        };
        let oldest = self.turns.first().filter(|_| self.has_older);
        if let Some(oldest) = oldest
            && limit.turns > 0
        {
            let mut older = page(reader, talk, Some(names::prompt_id(&oldest.id)), limit)?;
            older.turns.append(&mut self.turns);
            *self = older;
        }
        Ok(())
    }
}

/// The newest turns, from this one on. If it isn't one of them, just the newest ones. Blocks.
pub fn back_to(reader: &Reader, talk: Talk, oldest: Option<PromptId>) -> Result<Page, StoreError> {
    let heads = reader.heads(None, LARGEST_BATCH)?;
    let place = heads.iter().position(|head| Some(head.id) == oldest);
    let limit = place.map_or(Limit::PAGE, |place| Limit {
        turns: heads.len() - place,
        bytes: usize::MAX,
    });
    page(reader, talk, None, limit)
}

/// The newest turns before this one, or the newest of all. Blocks.
pub fn page(
    reader: &Reader,
    talk: Talk,
    before: Option<PromptId>,
    limit: Limit,
) -> Result<Page, StoreError> {
    let mut turns = Vec::new();
    let mut size = 0;
    let mut has_older = false;
    let mut before = before;
    'page: loop {
        // Each has a whole prompt, so not all at once.
        let count = (limit.turns + 1 - turns.len()).min(LARGEST_BATCH);
        let heads = reader.heads(before, count)?;
        for head in heads.iter().rev() {
            if turns.len() == limit.turns || size > limit.bytes {
                has_older = true;
                break 'page;
            }
            if let Some(turn) = reader.turn(head.id)? {
                let turn = show::turn(talk, &turn);
                size += weigh(&turn);
                turns.push(turn);
            }
        }
        match heads.first() {
            Some(oldest) => before = Some(oldest.id),
            None => break,
        }
    }
    turns.reverse();
    Ok(Page { turns, has_older })
}

const BEFORE: &str = "before:";

/// Leads to the turns before this one.
pub fn cursor(turn: &str) -> String {
    format!("{BEFORE}{turn}")
}

pub fn read_cursor(cursor: &str) -> Option<PromptId> {
    cursor.strip_prefix(BEFORE).map(names::prompt_id)
}

fn weigh(turn: &Turn) -> usize {
    struct Scale(usize);

    impl io::Write for Scale {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut scale = Scale(0);
    let _ = serde_json::to_writer(&mut scale, turn);
    scale.0
}
