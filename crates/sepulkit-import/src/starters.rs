//! Who has started which session.
//!
//! The desktop app knows that about its own sessions, and each look takes it over. The CLI says nothing about
//! that. Whoever has run a program that starts one can [note](Starters::note) it while it runs.
//!
//! It's in a file of its own and not in the sessions. So it also reaches those that no import changes any more,
//! because the user has gone on with them in Sepulkit, and those that were never imported.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs, io, mem,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use sepulkit_core::id::SessionId;
use serde::{Deserialize, Serialize};

use crate::{
    copilot::{Listed, first_line},
    importer::lock,
    memory::replace_file,
    names::first_id,
};

const FILE: &str = "starters.json";

/// The session whose agent has started another one.
///
/// This is stored, so it may only grow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Starter {
    /// The ID that it has in Sepulkit, or would have. It may have been deleted, or never imported.
    pub session: SessionId,
    /// What a client calls it, if that isn't its ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its title, as far as anybody knows.
    #[serde(default)]
    pub title: String,
}

/// What the desktop app says about who has started a session.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Said {
    /// It doesn't know that session, or nobody could read what it knows.
    #[default]
    Nothing,
    /// It was the user, or they've taken it out from under the other one. A chat also loses its parent when that's
    /// deleted there.
    Nobody,
    By(Starter),
}

impl Said {
    /// By the name of the other one in Copilot, and by what the app calls it.
    pub fn by(name: &str, title: Option<&str>) -> Self {
        Self::By(Starter {
            session: first_id(name),
            name: None,
            title: first_line(title.unwrap_or_default()).to_owned(),
        })
    }
}

/// Knows it for all sessions of Copilot, also if Copilot isn't there any more. Cheap to clone, and any thread can
/// use it.
#[derive(Clone)]
pub struct Starters(Arc<Inner>);

struct Inner {
    file: PathBuf,
    known: Mutex<Known>,
    /// What's in the file. Held while somebody writes there, so that nobody else has to wait for the disk.
    saved: Mutex<Content>,
}

#[derive(Default)]
struct Known {
    content: Content,
    /// For these sessions, it's news that nobody has [taken](Starters::take_news) yet.
    news: BTreeSet<String>,
}

/// This is stored, so it may only grow.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Content {
    /// By the names that the sessions have in Copilot.
    started_by: BTreeMap<String, Starter>,
}

impl Known {
    fn set(&mut self, session: &str, starter: Option<Starter>) {
        let all = &mut self.content.started_by;
        let before = match starter.clone() {
            Some(starter) => all.insert(session.to_owned(), starter),
            None => all.remove(session),
        };
        if before != starter {
            self.news.insert(session.to_owned());
        }
    }
}

impl Starters {
    /// `folder` is the same as for [`Importer::new`](crate::Importer::new). If the file can't be read, the next
    /// look finds most of it again.
    pub fn open(folder: &Path) -> Self {
        let file = folder.join(FILE);
        let content = fs::read(&file).and_then(|it| Ok(serde_json::from_slice(&it)?));
        let content: Content = content.unwrap_or_else(|error: io::Error| {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::warn!(%error, "couldn't read who has started which session");
            }
            Content::default()
        });
        Self(Arc::new(Inner {
            file,
            known: Mutex::new(Known {
                content: content.clone(),
                news: BTreeSet::new(),
            }),
            saved: Mutex::new(content),
        }))
    }

    /// By the [name](crate::Source::name) of the session in Copilot.
    pub fn of(&self, session: &str) -> Option<Starter> {
        let known = lock(&self.0.known);
        known.content.started_by.get(session).cloned()
    }

    /// Somebody has seen how this session was started. Blocks.
    pub fn note(&self, session: &str, starter: Starter) {
        lock(&self.0.known).set(session, Some(starter));
        self.save();
    }

    /// The names of all sessions for which something else is known than the last time that somebody has asked this.
    pub fn take_news(&self) -> BTreeSet<String> {
        mem::take(&mut lock(&self.0.known).news)
    }

    /// Takes over what a look has found. `in_app` are the sessions that the desktop app has, and `is_gone` says
    /// whether nobody has this one any more. Blocks.
    pub(crate) fn hear(
        &self,
        sessions: &[Listed],
        in_app: &HashSet<SessionId>,
        is_gone: impl Fn(&str) -> bool,
    ) {
        let titles = sessions.iter().filter(|listed| !listed.title.is_empty());
        let titles = titles.map(|listed| (first_id(&listed.name), &listed.title));
        let titles: HashMap<SessionId, &String> = titles.collect();

        let mut known = lock(&self.0.known);
        for listed in sessions {
            let before = known.content.started_by.get(&listed.name).cloned();
            let starter = match &listed.started_by {
                Said::Nothing => before,
                Said::By(starter) => Some(starter.clone()),
                // If the other one was deleted, this one has still been started by it.
                Said::Nobody => before.filter(|before| !in_app.contains(&before.session)),
            };
            let starter = starter.map(|starter| Starter {
                title: match titles.get(&starter.session) {
                    Some(title) => (*title).clone(),
                    None => starter.title,
                },
                ..starter
            });
            // A damaged database could say anything.
            let starter = starter.filter(|it| it.session != first_id(&listed.name));
            known.set(&listed.name, starter);
        }
        let listed: HashSet<&str> = sessions.iter().map(|listed| &*listed.name).collect();
        let others = known.content.started_by.keys();
        let others = others.filter(|name| !listed.contains(&***name));
        let others: Vec<String> = others.cloned().collect();
        drop(known);

        let gone: Vec<String> = others.into_iter().filter(|name| is_gone(name)).collect();
        let mut known = lock(&self.0.known);
        for name in gone {
            known.content.started_by.remove(&name);
        }
        drop(known);
        self.save();
    }

    /// If it doesn't work, the next change tries it again.
    fn save(&self) {
        let mut saved = lock(&self.0.saved);
        // Whoever comes later has all of it.
        let content = lock(&self.0.known).content.clone();
        if *saved == content {
            return;
        }
        let written = serde_json::to_vec(&content).map_err(io::Error::from);
        match written.and_then(|written| replace_file(&self.0.file, &written)) {
            Ok(()) => *saved = content,
            Err(error) => tracing::warn!(%error, "couldn't save who has started which session"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::copilot::{Client, Stamp};

    fn listed(name: &str, title: &str, started_by: Said) -> Listed {
        Listed {
            name: name.into(),
            place: PathBuf::new(),
            title: title.into(),
            folder: PathBuf::new(),
            created: Default::default(),
            changed: Default::default(),
            is_archived: false,
            client: Client::Desktop,
            stamp: Stamp::default(),
            copy_of: None,
            project: None,
            is_chat: false,
            started_by,
            is_uncertain: false,
        }
    }

    fn starter(name: &str, title: &str) -> Starter {
        Starter {
            session: first_id(name),
            name: None,
            title: title.into(),
        }
    }

    #[test]
    fn what_the_app_says_counts_as_long_as_it_knows_both() {
        let folder = tempfile::tempdir().unwrap();
        let starters = Starters::open(folder.path());
        let hear = |sessions: &[Listed], in_app: &[&str]| {
            let in_app = in_app.iter().map(|name| first_id(name)).collect();
            starters.hear(sessions, &in_app, |name| name == "gone");
            starters.take_news().into_iter().collect::<Vec<_>>()
        };
        let parent = || listed("a", "Parent", Said::Nobody);
        let by_a = || listed("b", "", Said::by("a", Some("\n Old \n title")));
        let all = ["a", "b"];

        // The other one isn't there yet.
        assert_eq!(hear(&[by_a()], &all), ["b"]);
        assert_eq!(starters.of("b"), Some(starter("a", "Old")));
        assert_eq!(hear(&[parent(), by_a()], &all), ["b"]);
        assert_eq!(starters.of("b"), Some(starter("a", "Parent")));
        assert!(hear(&[parent(), by_a()], &all).is_empty());

        // The app can't be read, or it has deleted one of them.
        for (said, in_app) in [
            (Said::Nothing, &[][..]),
            (Said::Nothing, &["a"]),
            (Said::Nobody, &["b"]),
        ] {
            assert!(hear(&[listed("b", "", said)], in_app).is_empty());
            assert_eq!(starters.of("b"), Some(starter("a", "Parent")));
        }
        // The user has separated them.
        assert_eq!(
            hear(&[parent(), listed("b", "", Said::Nobody)], &all),
            ["b"]
        );
        assert_eq!(starters.of("b"), None);
        assert_eq!(hear(&[listed("a", "", Said::by("a", None))], &all), [""; 0]);
        assert_eq!(starters.of("a"), None, "nobody starts themselves");
    }

    #[test]
    fn what_somebody_has_noted_stays() {
        let folder = tempfile::tempdir().unwrap();
        let starters = Starters::open(folder.path());
        let own = Starter {
            name: Some("mine".into()),
            ..starter("own", "Own")
        };
        for name in ["new", "gone", "there"] {
            starters.note(name, own.clone());
        }
        // Nobody has listed the third one, because there's nothing in it yet.
        let new = listed("new", "", Said::Nothing);
        starters.hear(&[new], &HashSet::new(), |name| name == "gone");
        for starters in [&starters, &Starters::open(folder.path())] {
            assert_eq!(starters.of("new"), Some(own.clone()));
            assert_eq!(starters.of("there"), Some(own.clone()));
            assert_eq!(starters.of("gone"), None);
        }

        fs::write(folder.path().join(FILE), "nonsense").unwrap();
        let starters = Starters::open(folder.path());
        assert_eq!(starters.of("new"), None);
        starters.note("new", own.clone());
        assert_eq!(Starters::open(folder.path()).of("new"), Some(own));
    }
}
