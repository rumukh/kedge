//! What the agents of a host do in the same projects. So whoever finds a change knows who it was, or that it may have been
//! somebody else.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

use sepulkit_core::time::Timestamp;

use crate::rules::{Command, Edit};

/// Older ones are forgotten. After that, it's only "somebody else". In milliseconds.
const LONGEST: u64 = 2 * 60 * 60 * 1_000;

/// So many of them are remembered for a project.
const MOST: usize = 10_000;

/// One for all sessions.
#[derive(Clone, Default)]
pub struct Others(Arc<Shared>);

#[derive(Default)]
struct Shared {
    /// By the folder that the names of files start from.
    projects: Mutex<HashMap<PathBuf, Vec<Entry>>>,
    /// Counts the entries, and everybody who adds some.
    count: AtomicU64,
}

struct Entry {
    number: u64,
    by: u64,
    what: Did,
}

#[derive(Clone, Debug)]
pub enum Did {
    Edit(Edit),
    /// It begins, or it has ended.
    Command(Command),
}

impl Did {
    fn ended(&self) -> Option<Timestamp> {
        match self {
            Self::Edit(edit) => Some(edit.ended),
            Self::Command(command) => command.ended,
        }
    }

    fn call(&self) -> Option<&str> {
        match self {
            Self::Edit(_) => None,
            Self::Command(command) => command.call.as_deref(),
        }
    }
}

impl Others {
    fn next(&self) -> u64 {
        self.0.count.fetch_add(1, Ordering::Relaxed)
    }

    fn projects(&self) -> MutexGuard<'_, HashMap<PathBuf, Vec<Entry>>> {
        let projects = &self.0.projects;
        projects.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// For one more session.
    pub fn join(&self) -> Neighbour {
        Neighbour {
            others: self.clone(),
            id: self.next(),
            heard: 0,
        }
    }
}

/// One of them. It hears what the others do, and the other way round.
pub struct Neighbour {
    others: Others,
    id: u64,
    /// It knows everything before this number.
    heard: u64,
}

impl Neighbour {
    pub fn tell(&self, project: &Path, what: Did) {
        let number = self.others.next();
        let mut projects = self.others.projects();
        let all = projects.entry(project.into()).or_default();
        let is_old = |entry: &Entry| {
            let now = what.ended().zip(entry.what.ended());
            now.is_some_and(|(now, ended)| ended.0 + LONGEST < now.0)
        };
        let is_same = |entry: &Entry| {
            entry.by == self.id && what.call().is_some() && entry.what.call() == what.call()
        };
        all.retain(|entry| !is_same(entry) && !is_old(entry));
        let more = (all.len() + 1).saturating_sub(MOST);
        all.drain(..more);
        all.push(Entry {
            number,
            by: self.id,
            what,
        });
    }

    /// What the others have done since somebody has asked the last time, without what was over before `since`.
    pub fn news(&mut self, project: &Path, since: Timestamp) -> Vec<Did> {
        let projects = self.others.projects();
        let all = projects.get(project).into_iter().flatten();
        let new = all.filter(|entry| entry.number >= self.heard && entry.by != self.id);
        let new = new.filter(|entry| entry.what.ended().is_none_or(|ended| ended >= since));
        let new = new.map(|entry| entry.what.clone()).collect();
        self.heard = self.others.next();
        new
    }

    /// From now on, it hears everything once more.
    pub fn forget(&mut self) {
        self.heard = 0;
    }
}

impl Drop for Neighbour {
    /// Nobody will say any more how its commands end.
    fn drop(&mut self) {
        let mut projects = self.others.projects();
        for all in projects.values_mut() {
            all.retain(|entry| entry.by != self.id || entry.what.ended().is_some());
        }
        projects.retain(|_, all| !all.is_empty());
    }
}
