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

use ahp_types::{
    common::Uri,
    state::{SessionStatus, SessionSummary},
};
use sepulkit_link::save;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::task::spawn_blocking;

use crate::{folder::Paths, link::Update, store::Store};

/// Everything that comes in this time is saved together.
const SAVE_AFTER: Duration = Duration::from_secs(2);

/// How long everything that isn't [urgent](Need::Soon) can wait.
const LONGEST: Duration = Duration::from_secs(30);

/// When something has to be on the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Need {
    /// Otherwise, the user wouldn't find a session, or one that shouldn't be there.
    Soon,
    /// A session changes often while its agent works, and nobody needs each step on the disk.
    Sometime,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    pub paths: Option<Paths>,
    /// The folders that the user trusts there. The host still has the last word.
    pub trusted: Vec<String>,
    /// Whether a session can go without a folder there.
    pub has_chats: bool,
    /// As the host has sent them.
    sessions: BTreeMap<Uri, Value>,
}

impl Memory {
    pub fn sessions(&self) -> Vec<SessionSummary> {
        let sessions = self.sessions.values();
        let known = sessions.filter_map(|session| SessionSummary::deserialize(session).ok());
        known.collect()
    }

    /// `None` if nothing is different.
    fn take(&mut self, update: &Update) -> Option<Need> {
        let as_json = |summary: &SessionSummary| {
            let json = serde_json::to_value(summary).unwrap_or_default();
            (summary.resource.clone(), json)
        };
        let is_new = match update {
            Update::Welcome(welcome) => {
                let paths = Paths::of(welcome).or_else(|| self.paths.clone());
                let is_new = self.paths != paths;
                self.paths = paths;
                is_new
            }
            Update::About(about) => {
                let has_chats = std::mem::replace(&mut self.has_chats, about.has_chats);
                let is_new = self.trusted != about.trusted_folders || has_chats != about.has_chats;
                self.trusted.clone_from(&about.trusted_folders);
                is_new
            }
            Update::Sessions(all) => {
                let all = all.iter().map(as_json).collect();
                let before = std::mem::replace(&mut self.sessions, all);
                before != self.sessions
            }
            Update::SessionAdded(summary) => {
                let (session, summary) = as_json(summary);
                self.sessions.insert(session, summary);
                true
            }
            Update::SessionRemoved(session) => self.sessions.remove(session).is_some(),
            Update::SessionChanged { session, changes } => {
                let known = self.sessions.get_mut(session)?.as_object_mut()?;
                // It only has what's different.
                let Ok(Value::Object(changes)) = serde_json::to_value(changes) else {
                    return None;
                };
                let is_urgent = changes.contains_key("title")
                    || changes.contains_key("status")
                        && is_archived(&changes) != is_archived(known);
                known.extend(changes);
                return Some(match is_urgent {
                    true => Need::Soon,
                    false => Need::Sometime,
                });
            }
            _ => false,
        };
        is_new.then_some(Need::Soon)
    }
}

fn is_archived(session: &Map<String, Value>) -> bool {
    let status = session.get("status").and_then(Value::as_u64);
    let status = status.and_then(|status| u32::try_from(status).ok());
    status.is_some_and(|status| SessionStatus(status).contains(SessionStatus::IsArchived))
}

/// Keeps a [`Memory`] in a file.
pub struct Notebook {
    path: PathBuf,
    /// Knows whether the folder belongs to another app at the moment.
    store: Store,
    memory: Memory,
    due: Option<Instant>,
    saved: Option<Instant>,
}

impl Notebook {
    pub fn new(path: PathBuf, store: Store) -> Self {
        Self {
            path,
            store,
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
        let Some(need) = self.memory.take(update) else {
            return;
        };
        let soon = Instant::now() + SAVE_AFTER;
        let due = match (need, self.saved) {
            (Need::Sometime, Some(saved)) => soon.max(saved + LONGEST),
            _ => soon,
        };
        self.due = Some(self.due.map_or(due, |before| before.min(due)));
    }

    /// When it has to be saved.
    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    /// If that doesn't work, only the memory is older.
    pub async fn save(&mut self) {
        if self.store.is_held() {
            self.due = Some(Instant::now() + SAVE_AFTER);
            return;
        }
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
            "provider": "sepulkit", "createdAt": "2026-06-10T12:00:00Z",
            "modifiedAt": "2026-06-10T12:00:00Z",
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn the_sessions_are_there_the_next_time() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("devices/ab.json");
        let store = Store::new(folder.path().to_owned()).unwrap();
        let mut notebook = Notebook::new(path.clone(), store.clone());
        assert_eq!(notebook.open().await, None);
        assert_eq!(notebook.due(), None);
        let about = json!({
            "instance": "018f0000-0000-7000-8000-000000000000", "version": "1", "process": 1,
            "signIn": { "state": "unknown" }, "trustedFolders": ["/srv/site"],
        });
        let about = serde_json::from_value(about).unwrap();
        notebook.note(&Update::About(Box::new(about)));
        notebook.note(&Update::Sessions(vec![summary("a"), summary("b")]));
        notebook.note(&Update::SessionAdded(summary("c").into()));
        notebook.note(&Update::SessionRemoved("ahp-session:/a".into()));
        let changes = serde_json::from_value(json!({ "title": "New", "status": 8 })).unwrap();
        notebook.note(&Update::SessionChanged {
            session: "ahp-session:/b".into(),
            changes: Box::new(changes),
        });
        notebook.save().await;
        assert_eq!(notebook.due(), None);

        let memory = Notebook::new(path.clone(), store.clone());
        let memory = { memory }.open().await.unwrap();
        assert_eq!(memory.trusted, ["/srv/site"]);
        let sessions = memory.sessions();
        let titles: Vec<_> = sessions.iter().map(|it| (&*it.title, it.status)).collect();
        assert_eq!(titles, [("New", 8), ("c", 1)]);

        // Another app has the folder now, and both would write the same file at the same time.
        store.hold(true);
        fs::write(&path, "{").unwrap();
        notebook.save().await;
        assert_eq!(
            Notebook::new(path.clone(), store.clone()).open().await,
            None
        );
        assert!(notebook.due().is_some());
        store.hold(false);
        notebook.save().await;
        assert!(Notebook::new(path, store).open().await.is_some());
    }

    #[tokio::test]
    async fn only_what_changes_all_the_time_can_wait() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::new(folder.path().to_owned()).unwrap();
        let mut notebook = Notebook::new(folder.path().join("ab.json"), store);
        let change = |changes: Value| Update::SessionChanged {
            session: "ahp-session:/a".into(),
            changes: Box::new(serde_json::from_value(changes).unwrap()),
        };
        notebook.note(&Update::Sessions(vec![summary("a")]));
        let changes = [
            (Update::Sessions(vec![summary("a")]), None),
            (Update::SessionRemoved("ahp-session:/x".into()), None),
            (change(json!({ "status": 8 })), Some(Need::Sometime)),
            (change(json!({ "status": 1 | 64 })), Some(Need::Soon)),
            (change(json!({ "status": 8 | 64 })), Some(Need::Sometime)),
            (change(json!({ "title": "New" })), Some(Need::Soon)),
            (Update::SessionAdded(summary("b").into()), Some(Need::Soon)),
            (
                Update::SessionRemoved("ahp-session:/b".into()),
                Some(Need::Soon),
            ),
        ];
        for (number, (update, need)) in changes.into_iter().enumerate() {
            notebook.save().await;
            notebook.note(&update);
            let left = notebook.due().map(|due| due - Instant::now());
            let found = left.map(|left| match left > SAVE_AFTER {
                true => Need::Sometime,
                false => Need::Soon,
            });
            assert_eq!(found, need, "change {number}");
        }
        // Something urgent doesn't have to wait for the rest.
        notebook.save().await;
        notebook.note(&change(json!({ "status": 1 })));
        notebook.note(&change(json!({ "title": "Newer" })));
        assert!(notebook.due().unwrap() <= Instant::now() + SAVE_AFTER);
    }
}
