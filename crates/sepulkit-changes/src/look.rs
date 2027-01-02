//! What a project looks like at some moment, compared with the look before.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{MAIN_SEPARATOR_STR, Path, PathBuf},
};

use sepulkit_core::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::state::{State, is_same};

/// A disk can be a bit behind the clock. In milliseconds.
pub const BLUR: u64 = 20;

/// The path of a file from the top of its project on, with `/`. If it's outside of that, it's the whole path.
pub type Name = Box<str>;

/// The path has to be the real one.
pub fn name_of(path: &Path, top: &Path) -> Name {
    let inside = path.strip_prefix(top).ok();
    let inside = inside.filter(|path| !path.as_os_str().is_empty());
    let name = inside.unwrap_or(path).to_string_lossy();
    match cfg!(windows) {
        true => name.replace('\\', "/").into(),
        false => name.into(),
    }
}

pub fn path_of(name: &str, top: &Path) -> PathBuf {
    match cfg!(windows) {
        true => top.join(name.replace('/', MAIN_SEPARATOR_STR)),
        false => top.join(name),
    }
}

/// The first one of a turn has nothing in it. It only says from when on all others know what has changed.
///
/// What happens while somebody looks may be in there or not.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Look {
    pub begun: Timestamp,
    pub ended: Timestamp,
    /// It's from an earlier turn, because nobody had the time to look when this one began.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_old: bool,
    /// The last commit at that time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Commit,
    /// What's different from the look before.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub changes: BTreeMap<Name, Change>,
    /// Files that somebody has edited since the look before, and that are the same again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub same: BTreeMap<Name, State>,
    /// The same for files that Git says nothing about: it ignores them, or they're somewhere else.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub unseen: BTreeSet<Name>,
    /// Files that were written since the first check began that's over since the look before, and when.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub written: BTreeMap<Name, Timestamp>,
    /// The same for folders in which something has come or gone. The top of the project is an empty name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub folders: BTreeMap<Name, Timestamp>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Change {
    pub before: State,
    pub after: State,
    /// When something about it has changed the last time. For a file that's gone, it's the latest possible time. `None` if
    /// nobody knows. That's so if somebody has copied another file there on Windows, because then, it has the time of that
    /// one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
    /// When it was made, if it's new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub born: Option<Timestamp>,
}

impl Change {
    /// When the file has become what it is now. `is_new`: it wasn't there before. Then it can't have been what it is before
    /// it was made. Otherwise, that says nothing, because many programs put a new file in the place of the old one.
    pub fn since(&self, is_new: bool) -> Option<Timestamp> {
        self.at.max(self.born.filter(|_| is_new))
    }
}

/// What files were at the time of each look.
#[derive(Clone, Copy)]
pub struct Looks<'a>(pub &'a [Look]);

impl<'a> Looks<'a> {
    /// `None` if no look has ever seen a change of this file.
    pub fn state(&self, at: usize, name: &str) -> Option<&'a State> {
        let Self(looks) = *self;
        let (until, later) = looks.split_at(at + 1);
        let after = |look: &'a Look| {
            let change = look.changes.get(name).map(|it| &it.after);
            change.or_else(|| look.same.get(name))
        };
        let before = |look: &'a Look| {
            let change = look.changes.get(name).map(|it| &it.before);
            change.or_else(|| look.same.get(name))
        };
        let known = until.iter().rev().find_map(after);
        known.or_else(|| later.iter().find_map(before))
    }

    /// The files that aren't the same any more at the time of a later look.
    pub fn differences(&self, from: usize, to: usize) -> Vec<&'a Name> {
        let Self(looks) = *self;
        let changed = looks[from + 1..=to].iter().flat_map(|it| it.changes.keys());
        let changed: BTreeSet<_> = changed.collect();
        let is_other = |name: &&Name| {
            let states = self.state(from, name).zip(self.state(to, name));
            states.is_some_and(|(one, other)| !is_same(one, other))
        };
        changed.into_iter().filter(is_other).collect()
    }

    /// Whether Git knows this file, as far as anybody has asked.
    pub fn knows(&self, name: &str) -> bool {
        let has_changed = self.0.iter().any(|it| it.changes.contains_key(name));
        has_changed || !self.0.iter().any(|it| it.unseen.contains(name))
    }
}

/// What somebody has to be able to see for a look. The real one asks Git and the disk.
pub trait Project {
    type Error;

    fn now(&self) -> Timestamp;

    fn status(&mut self) -> Result<Status, Self::Error>;

    /// These files as they are in a commit, in the same order.
    fn in_commit(&mut self, commit: &Commit, names: &[Name]) -> Result<Vec<State>, Self::Error>;

    /// The files that are different in two commits.
    fn between(&mut self, old: &Commit, new: &Commit) -> Result<Vec<Name>, Self::Error>;

    /// These files as they are on the disk, in the same order. What's known about one may still be true.
    fn on_disk(&mut self, files: &[(&Name, Option<&OnDisk>)]) -> Result<Vec<OnDisk>, Self::Error>;

    /// See [`Change::at`] and [`Change::born`].
    fn times(&mut self, name: &str, is_gone: bool) -> Times;

    /// See [`Look::written`] and [`Look::folders`]. This is about all files that Git knows.
    fn written_since(&mut self, since: Timestamp) -> Result<Written, Self::Error>;
}

/// The ID of a commit. `None` if there's none yet.
pub type Commit = Option<Box<str>>;

/// What Git says about a project.
#[derive(Clone, Debug, Default)]
pub struct Status {
    /// The last one.
    pub commit: Commit,
    /// All files that are different from that, and all new ones that Git doesn't ignore. What programs leave behind for
    /// themselves isn't there either.
    pub files: Vec<Name>,
}

/// What a file is, and how to see that it's still the same.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OnDisk {
    pub state: State,
    pub size: u64,
    pub written: Option<Timestamp>,
    /// It was written just before somebody has read it. If that happens once more right then, it may not get another
    /// time.
    pub is_too_new: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Times {
    pub changed: Option<Timestamp>,
    pub born: Option<Timestamp>,
}

#[derive(Clone, Debug, Default)]
pub struct Written {
    pub files: BTreeMap<Name, Timestamp>,
    pub folders: BTreeMap<Name, Timestamp>,
}

/// Looks at a project now and then, and knows what it was like the last time.
#[derive(Clone, Debug, Default)]
pub struct Observer {
    last: Option<Last>,
}

#[derive(Clone, Debug)]
struct Last {
    begun: Timestamp,
    ended: Timestamp,
    commit: Commit,
    /// Everything that was once different from the last commit. From then on, it's read from the disk and not from
    /// Git, which has its own form of a text.
    files: BTreeMap<Name, OnDisk>,
}

/// What an observer has learned with its last look. With all of these, another one knows the same.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Learned {
    pub commit: Commit,
    /// The files that it didn't know before, or not like this.
    pub files: BTreeMap<Name, OnDisk>,
}

impl Observer {
    /// Whether there's something to compare the next look with.
    pub fn has_looked(&self) -> bool {
        self.last.is_some()
    }

    /// What it knows, and `before` didn't.
    pub fn learned(&self, before: &Self) -> Learned {
        let Some(last) = &self.last else {
            return Learned::default();
        };
        let known = |name: &Name| before.last.as_ref()?.files.get(name);
        let is_new = |(name, now): &(&Name, &OnDisk)| {
            let is_it = |it: &OnDisk| {
                let is_same = is_same(&it.state, &now.state);
                is_same && (it.size, it.written) == (now.size, now.written)
            };
            !known(name).is_some_and(is_it)
        };
        let files = last.files.iter().filter(is_new);
        Learned {
            commit: last.commit.clone(),
            files: files.map(|(name, it)| (name.clone(), it.clone())).collect(),
        }
    }

    /// Takes over what another one has learned with this look.
    pub fn learn(&mut self, learned: Learned, look: &Look) {
        let mut files = self.last.take().map(|last| last.files).unwrap_or_default();
        files.extend(learned.files);
        self.last = Some(Last {
            begun: look.begun,
            ended: look.ended,
            commit: learned.commit,
            files,
        });
    }

    /// When the last one was, without what it has found.
    pub fn last_look(&self) -> Option<Look> {
        self.last.as_ref().map(|last| Look {
            begun: last.begun,
            ended: last.ended,
            commit: last.commit.clone(),
            ..Look::default()
        })
    }

    /// Takes a look. If that fails, it's as if nobody had tried.
    ///
    /// `edited` are files that somebody has edited since the last one. `since` is when the first check began that's
    /// over since then, if there was one.
    pub fn look<P: Project>(
        &mut self,
        project: &mut P,
        edited: &BTreeSet<Name>,
        since: Option<Timestamp>,
    ) -> Result<Look, P::Error> {
        let mut look = Look {
            begun: project.now(),
            ..Look::default()
        };
        let Status { commit, files } = project.status()?;
        look.commit.clone_from(&commit);
        let mut names: BTreeSet<Name> = files.into_iter().collect();
        let before = self.last.as_ref();
        if let Some(before) = before {
            names.extend(before.files.keys().cloned());
            if before.commit != commit {
                names.extend(project.between(&before.commit, &commit)?);
            }
        }
        // Whatever isn't in there by now is either the same as in the last commit, or Git doesn't want to know it.
        let others: Vec<Name> = edited.difference(&names).cloned().collect();
        let in_commit = project.in_commit(&commit, &others)?;
        for (name, state) in others.into_iter().zip(in_commit) {
            let is_there = state.is_some() || {
                let found = project.on_disk(&[(&name, None)])?;
                found.iter().any(|it| it.state.is_some())
            };
            match (state, is_there) {
                (Some(_), _) => drop(names.insert(name)),
                (None, true) => drop(look.unseen.insert(name)),
                (None, false) => drop(look.same.insert(name, None)),
            }
        }

        let known = |name: &Name| before.and_then(|before| before.files.get(name));
        let wanted: Vec<_> = names.iter().map(|name| (name, known(name))).collect();
        let found = project.on_disk(&wanted)?;
        if before.is_none() {
            // It came too late for these, but it still knows what has become of them.
            let edited = names
                .iter()
                .zip(&found)
                .filter(|(it, _)| edited.contains(*it));
            let states = edited.map(|(name, now)| (name.clone(), now.state.clone()));
            look.same.extend(states);
        }
        if let Some(before) = before {
            let is_new = |name: &&Name| !before.files.contains_key(*name);
            let new: Vec<Name> = names.iter().filter(is_new).cloned().collect();
            let in_git = project.in_commit(&before.commit, &new)?;
            let in_git: BTreeMap<Name, State> = new.into_iter().zip(in_git).collect();
            for (name, now) in names.iter().zip(&found) {
                let known = before.files.get(name).map(|it| &it.state);
                let Some(was) = known.or_else(|| in_git.get(name)) else {
                    continue;
                };
                if is_same(was, &now.state) {
                    if edited.contains(name) {
                        look.same.insert(name.clone(), now.state.clone());
                    }
                    continue;
                }
                // Right now, because the next one may change it at once.
                let times = project.times(name, now.state.is_none());
                // The look before has seen that it was still another one then.
                let is_possible = |at: &Timestamp| *at >= before.begun;
                let change = Change {
                    before: was.clone(),
                    after: now.state.clone(),
                    at: times.changed.filter(is_possible),
                    born: times.born.filter(|_| was.is_none()),
                };
                look.changes.insert(name.clone(), change);
            }
        }
        if let Some(since) = since {
            let since = Timestamp(since.0.saturating_sub(BLUR));
            let Written { files, folders } = project.written_since(since)?;
            (look.written, look.folders) = (files, folders);
            let found = names.iter().zip(&found);
            let written = found.filter_map(|(name, now)| {
                let at = now.written.filter(|at| *at >= since)?;
                now.state.as_ref().map(|_| (name.clone(), at))
            });
            look.written.extend(written);
        }
        look.ended = project.now();
        // Some archives bring times from the future, and the clock can have been ahead before. Nobody has written that now.
        let is_over = |at: &Timestamp| at.0 <= look.ended.0 + BLUR;
        look.written.retain(|_, at| is_over(at));
        look.folders.retain(|_, at| is_over(at));
        self.last = Some(Last {
            begun: look.begun,
            ended: look.ended,
            commit,
            files: names.into_iter().zip(found).collect(),
        });
        Ok(look)
    }
}
