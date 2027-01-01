//! Saves what a call takes away, right before it runs.
//!
//! That has nothing to do with whether the user has to agree to it: the check is as strict as without this.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime},
};

use sepulkit_core::{
    id::{ExecutionId, SessionId},
    message::Part,
    tool::ToolOutcome,
};
use sepulkit_saved::{About, How, NotSaved, Pending, Store, find};
use serde_json::{Map, Value, json};

use crate::{in_one_line, irreversible::Taken, paths, trust::quote};

#[cfg(test)]
mod tests;

/// How long it may take to find out what gets lost.
const LONGEST: Duration = Duration::from_secs(10);

/// Nobody misses what an agent has written just now, and then writes once more or deletes.
const JUST_NOW: Duration = Duration::from_secs(60 * 60);
/// If a call takes longer, somebody else can have written into the same file meanwhile.
const SHORT: Duration = Duration::from_secs(60);
/// The time that a disk writes down can be a bit behind the clock.
const BLUR: Duration = Duration::from_millis(20);
/// So many files are remembered of all sessions.
const MOST_OWN: usize = 10_000;

/// So many reasons why something isn't saved are in one line.
const MOST_REASONS: usize = 3;

#[derive(Default)]
pub struct Keeping {
    /// `None` if nothing is saved.
    store: Option<Store>,
    /// What the agent of a session has written.
    own: Mutex<HashMap<(SessionId, PathBuf), Look>>,
}

/// What a file looks like from outside. The time alone isn't enough, because the clock of a disk only moves every few
/// milliseconds.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    modified: SystemTime,
    length: u64,
}

impl Look {
    fn of(path: &Path) -> Option<Self> {
        let about = fs::metadata(path).ok()?;
        Some(Self {
            modified: about.modified().ok()?,
            length: about.len(),
        })
    }
}

/// A call that takes something away.
pub struct Taking<'a> {
    pub session: SessionId,
    pub call: ExecutionId,
    pub command: &'a str,
    pub folder: &'a Path,
    pub taken: Taken,
    /// Starts git, for what it knows about the files.
    pub git: &'a dyn Fn() -> Command,
}

/// What was done for a call before it runs.
pub struct Kept {
    session: SessionId,
    pending: Option<Pending>,
    /// What had something in it that nobody else has.
    at_risk: HashSet<PathBuf>,
    begun: SystemTime,
    /// The files that it may write, whether they're there already, and whether that's only a guess.
    written: Vec<(PathBuf, bool, bool)>,
    is_vague: bool,
}

/// What everybody should hear after the call.
#[derive(Default)]
pub struct News {
    /// For the agent. A line for each.
    pub text: String,
    /// For the user interface.
    pub details: Map<String, Value>,
}

impl News {
    /// If nobody could find out what gets lost.
    pub fn of_nothing() -> Self {
        Self::not_saved(
            None,
            "what this has deleted or replaced (there was no time to find that out)",
        )
    }

    fn not_saved(before: Option<Self>, what: &str) -> Self {
        let Self {
            mut text,
            mut details,
        } = before.unwrap_or_default();
        text += if text.is_empty() { "" } else { "\n" };
        text += &format!("Not saved: {what}");
        details.insert("not_saved".into(), what.into());
        Self { text, details }
    }

    /// Puts them behind everything else.
    pub fn add_to(news: Option<Self>, mut outcome: ToolOutcome) -> ToolOutcome {
        let Some(Self { text, details }) = news else {
            return outcome;
        };
        if let Some(Part::Text(last)) = outcome.parts.last_mut() {
            *last += "\n";
            *last += &text;
        }
        if let Value::Object(known) = &mut outcome.details {
            known.extend(details);
        }
        outcome
    }
}

impl Keeping {
    /// `folder` is only for this.
    pub fn new(folder: PathBuf) -> Self {
        Self {
            store: Some(Store::new(folder)),
            own: Mutex::default(),
        }
    }

    /// Deletes what's too old. `is_running` says whether a call isn't over yet.
    pub fn clean(&self, is_running: impl Fn(&str) -> bool) {
        if let Some(store) = &self.store {
            store.clean(SystemTime::now(), is_running);
        }
    }

    /// Saves everything that a call takes away.
    pub fn keep(&self, taking: Taking) -> Kept {
        let Taking { session, taken, .. } = taking;
        let begun = SystemTime::now();
        let store = self.store.as_ref().filter(|_| !taken.losses.is_empty());
        let mut at_risk = HashSet::new();
        let pending = store.map(|store| {
            let mut found = find(&taken.losses, taking.git, Instant::now() + LONGEST);
            found.files.retain(|file| {
                // If it's one of many, such as with `git clean`, it can be the work of an hour.
                let may_go = file.is_named || file.needs_copy || file.may_need_copy;
                !(may_go && self.is_own(session, &file.path))
            });
            at_risk.extend(found.files.iter().map(|file| file.path.clone()));
            let (call, session) = (taking.call.to_string(), session.to_string());
            let about = About::new(call, session, taking.command.into(), taking.folder);
            store.keep(about, found)
        });
        let written = taken.losses.into_iter();
        let written = written.filter(|loss| loss.how == How::Replaces && loss.names.is_none());
        let written = written.map(|loss| {
            let is_there = loss.path.exists();
            (loss.path, is_there, loss.is_guess)
        });
        Kept {
            session,
            pending,
            at_risk,
            begun,
            written: written.collect(),
            is_vague: taken.is_vague,
        }
    }

    /// Once the call is over. `None` if there's nothing to say.
    pub fn settle(&self, kept: Kept) -> Option<News> {
        let store = self.store.as_ref()?;
        let settled = kept.pending.map(|pending| store.settle(pending));
        let settled = settled.unwrap_or_default();
        let is_short = kept.begun.elapsed().is_ok_and(|took| took < SHORT);
        for (path, was_there, is_guess) in kept.written {
            if is_guess && !is_short {
                continue;
            }
            let path = paths::real(&path).unwrap_or(path);
            // It can also have come from somewhere else.
            let is_new = || {
                let since = fs::metadata(&path).and_then(|about| about.created());
                since.is_ok_and(|since| since >= kept.begun - BLUR)
            };
            // What somebody else has written can still be in there, or nobody can get it back.
            let is_own = match kept.at_risk.contains(&path) {
                true => settled.saved.contains(&path),
                false => was_there || is_new(),
            };
            if is_own {
                self.has_written(kept.session, path, kept.begun);
            }
        }
        let mut news = None;
        let files = settled.saved.len();
        if files > 0 {
            let id = store.short(&settled.id);
            let (what, them) = match files {
                1 => ("1 file".into(), "it"),
                files => (format!("{files} files"), "them"),
            };
            let saved = json!({ "id": id, "files": files });
            news = Some(News {
                text: format!(
                    "Saved {what} that this throws away. To get {them} back: sepulkit saved --restore {id}"
                ),
                details: Map::from_iter([("saved".into(), saved)]),
            });
        }
        let mut not_saved = in_words(&settled.not_saved);
        if kept.is_vague {
            let more = if files > 0 { " else" } else { "" };
            not_saved.push(format!(
                "what{more} this has deleted (only running it tells that)"
            ));
        }
        match not_saved.is_empty() {
            true => news,
            false => Some(News::not_saved(news, &not_saved.join(", "))),
        }
    }

    fn own(&self) -> MutexGuard<'_, HashMap<(SessionId, PathBuf), Look>> {
        self.own.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the agent has written a file itself just now, and nobody has changed it since.
    pub fn is_own(&self, session: SessionId, path: &Path) -> bool {
        let known = self.own().get(&(session, path.into())).copied();
        let is_new = |look: &Look| look.modified.elapsed().is_ok_and(|age| age < JUST_NOW);
        known
            .filter(is_new)
            .is_some_and(|known| Some(known) == Look::of(path))
    }

    /// Takes note of a file that the agent has written, unless that was before `begun`.
    pub fn has_written(&self, session: SessionId, path: PathBuf, begun: SystemTime) {
        let Some(look) = Look::of(&path).filter(|look| look.modified >= begun - BLUR) else {
            return;
        };
        let mut own = self.own();
        if own.len() >= MOST_OWN {
            // Without this, more is saved. That's all.
            own.clear();
        }
        own.insert((session, path), look);
    }
}

/// What isn't saved, by its reasons.
fn in_words(not_saved: &[NotSaved]) -> Vec<String> {
    let mut reasons: Vec<(&str, Vec<&Path>)> = Vec::new();
    for NotSaved { path, why } in not_saved {
        match reasons.iter_mut().find(|(known, _)| known == why) {
            Some((_, paths)) => paths.push(path),
            None => reasons.push((why, vec![path])),
        }
    }
    let more = reasons.split_off(reasons.len().min(MOST_REASONS));
    let words = reasons.into_iter().map(|(why, paths)| {
        let what = match &paths[..] {
            [path] => quote(&in_one_line(&path.display().to_string())),
            paths => format!("{} files", paths.len()),
        };
        format!("{what} ({})", in_one_line(why))
    });
    let more: usize = more.iter().map(|(_, paths)| paths.len()).sum();
    let more = (more > 0).then(|| format!("{more} more"));
    words.chain(more).collect()
}
