//! What the app remembers about another device while that isn't there.
//!
//! Its sessions stay in the list, also after a restart of the app. So the user can find one, and
//! write the next prompt for it. As soon as the device is there, only what it says counts.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use ahp_types::{common::Uri, state::SessionSummary};
use kedge_link::save;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::task::spawn_blocking;

use crate::{folder::Paths, link::Update};

/// Everything that comes in this time is saved together.
const SAVE_AFTER: Duration = Duration::from_secs(2);

/// How old the file can be. A session changes often while its agent works, and nobody needs each
/// step on the disk.
const LONGEST: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    pub paths: Option<Paths>,
    /// As the host has sent them.
    sessions: BTreeMap<Uri, Value>,
}

impl Memory {
    pub fn sessions(&self) -> Vec<SessionSummary> {
        let sessions = self.sessions.values();
        let known = sessions.filter_map(|session| SessionSummary::deserialize(session).ok());
        known.collect()
    }

    /// Whether anything is different.
    fn take(&mut self, update: &Update) -> bool {
        let as_json = |summary: &SessionSummary| {
            let json = serde_json::to_value(summary).unwrap_or_default();
            (summary.resource.clone(), json)
        };
        match update {
            Update::Welcome(welcome) => match Paths::of(welcome) {
                Some(paths) if self.paths.as_ref() != Some(&paths) => self.paths = Some(paths),
                _ => return false,
            },
            Update::Sessions(all) => self.sessions = all.iter().map(as_json).collect(),
            Update::SessionAdded(summary) => self.sessions.extend([as_json(summary)]),
            Update::SessionRemoved(session) => return self.sessions.remove(session).is_some(),
            Update::SessionChanged { session, changes } => {
                let known = self
                    .sessions
                    .get_mut(session)
                    .and_then(Value::as_object_mut);
                // It only has what's different.
                let changes = serde_json::to_value(changes).unwrap_or_default();
                let (Some(known), Value::Object(changes)) = (known, changes) else {
                    return false;
                };
                known.extend(changes);
            }
            _ => return false,
        }
        true
    }
}

/// Keeps a [`Memory`] in a file.
pub struct Notebook {
    path: PathBuf,
    memory: Memory,
    due: Option<Instant>,
    saved: Option<Instant>,
}

impl Notebook {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            memory: Memory::default(),
            due: None,
            saved: None,
        }
    }

    /// Reads what was there the last time.
    pub async fn open(&mut self) -> Option<Memory> {
        let path = self.path.clone();
        let memory = spawn_blocking(move || read(&path)).await.ok().flatten()?;
        self.memory = memory.clone();
        Some(memory)
    }

    pub fn note(&mut self, update: &Update) {
        if self.memory.take(update) {
            let soon = Instant::now() + SAVE_AFTER;
            let next = self.saved.map_or(soon, |saved| soon.max(saved + LONGEST));
            self.due.get_or_insert(next);
        }
    }

    /// When it has to be saved.
    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    /// If that doesn't work, only the memory is older.
    pub async fn save(&mut self) {
        self.due = None;
        self.saved = Some(Instant::now());
        let (path, memory) = (self.path.clone(), self.memory.clone());
        let save = move || {
            let json = serde_json::to_vec(&memory)?;
            fs::create_dir_all(path.parent().unwrap_or(&path))?;
            save::replace(&path, &json)
        };
        let done = spawn_blocking(save).await.map_err(io::Error::other);
        if let Err(error) = done.flatten() {
            tracing::warn!("can't remember the sessions of another device: {error}");
        }
    }
}

fn read(path: &Path) -> Option<Memory> {
    let json = fs::read(path).ok()?;
    serde_json::from_slice(&json)
        .inspect_err(|error| tracing::warn!("{} is damaged: {error}", path.display()))
        .ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn summary(id: &str) -> SessionSummary {
        serde_json::from_value(json!({
            "resource": format!("ahp-session:/{id}"), "title": id, "status": 1,
            "provider": "kedge", "createdAt": "2026-06-10T12:00:00Z",
            "modifiedAt": "2026-06-10T12:00:00Z",
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn the_sessions_are_there_the_next_time() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("devices/ab.json");
        let mut notebook = Notebook::new(path.clone());
        assert_eq!(notebook.open().await, None);
        assert_eq!(notebook.due(), None);
        notebook.note(&Update::Sessions(vec![summary("a"), summary("b")]));
        notebook.note(&Update::SessionAdded(summary("c").into()));
        notebook.note(&Update::SessionRemoved("ahp-session:/a".into()));
        let changes = serde_json::from_value(json!({ "title": "New", "status": 8 })).unwrap();
        notebook.note(&Update::SessionChanged {
            session: "ahp-session:/b".into(),
            changes: Box::new(changes),
        });
        let first = notebook.due().unwrap();
        notebook.save().await;
        assert_eq!(notebook.due(), None);
        notebook.note(&Update::SessionAdded(summary("c").into()));
        assert!(notebook.due().unwrap() > first + LONGEST - 2 * SAVE_AFTER);

        let memory = Notebook::new(path.clone()).open().await.unwrap();
        let sessions = memory.sessions();
        let titles: Vec<_> = sessions.iter().map(|it| (&*it.title, it.status)).collect();
        assert_eq!(titles, [("New", 8), ("c", 1)]);

        fs::write(&path, "{").unwrap();
        assert_eq!(Notebook::new(path).open().await, None);
    }
}
