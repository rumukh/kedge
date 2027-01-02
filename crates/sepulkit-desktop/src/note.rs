//! What the user should know about a session before going on with it.

use crate::{
    folder::Folder,
    host::{self, Host},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// The host couldn't say what's new in it, for this reason.
    Old(String),
    /// Another program has recorded it, and Sepulkit doesn't have all of it yet. Maybe the host says
    /// how far it is.
    Coming(Option<String>),
    /// It couldn't be imported, or not all of it.
    NotImported(String),
    Incomplete(String),
    /// This model doesn't exist any more, or the user has removed the source that it was from.
    NoModel(String),
    /// Nobody accepts the key for its model, for this reason.
    NeedsKey {
        /// The ID of the source.
        source: String,
        problem: String,
    },
    /// This folder doesn't exist any more.
    NoFolder(Folder),
    /// The user has never said whether this folder is trusted.
    Untrusted {
        folder: Folder,
        /// Whether its commands are locked in then.
        is_locked: bool,
    },
    /// The agent can't follow some of its instructions, or doesn't know some skills.
    Instructions(String),
    /// The user wanted something that didn't work.
    Failed(String),
}

impl Note {
    /// The most important ones come first.
    pub fn all(host: &Host, session: &str, chat: &str) -> Vec<Self> {
        let trouble = host.trouble(chat).or_else(|| host.trouble(session));
        let mut notes: Vec<Self> = trouble
            .map(|it| Self::Old(it.to_owned()))
            .into_iter()
            .collect();
        let Some(state) = host.session(session) else {
            return notes;
        };
        let extra = host::extra(state);
        let folder = host.sessions.get(session);
        let folder = folder.and_then(|entry| entry.folder.clone());
        if let Some(import) = extra.import {
            match (import.is_coming, import.problem) {
                (true, None) => notes.push(Self::Coming(state.activity.clone())),
                (true, Some(problem)) => notes.push(Self::NotImported(problem)),
                (false, Some(problem)) => notes.push(Self::Incomplete(problem)),
                (false, None) => {}
            }
            let is_asked = extra.trusted == Some(false) && !import.continued;
            if let (true, false, Some(folder)) = (is_asked, extra.folder_missing, &folder) {
                let (folder, is_locked) = (folder.clone(), extra.locked);
                notes.push(Self::Untrusted { folder, is_locked });
            }
        }
        if extra.folder_missing {
            notes.push(Self::NoFolder(folder.unwrap_or_default()));
        }
        if extra.model_missing {
            let model = extra.model.map(|model| model.id);
            notes.push(Self::NoModel(model.unwrap_or_default()));
        } else if let Some(model) = extra.model {
            notes.extend(Self::about_key(host, &model.id));
        }
        let problems = host::instruction_problems(state);
        if !problems.is_empty() {
            notes.push(Self::Instructions(problems.join(" ")));
        }
        notes
    }

    /// What's wrong with the key that this model needs, if it is.
    pub fn about_key(host: &Host, model: &str) -> Option<Self> {
        let source = host.source_of(model).filter(|source| source.needs_key)?;
        Some(Self::NeedsKey {
            source: source.id.clone(),
            problem: source.problem.clone().unwrap_or_default(),
        })
    }

    /// For a session that isn't there yet.
    pub fn untrusted(host: &Host, folder: &Folder) -> Self {
        Self::Untrusted {
            folder: folder.clone(),
            is_locked: host.locks_strangers(),
        }
    }

    /// Adds the question about this folder, as long as the agent works there and nobody trusts it. The user has
    /// chosen it, or has begun to go on there, but they haven't said anything about that yet.
    pub fn ask_for_trust(notes: &mut Vec<Self>, folder: &Folder, host: &Host, session: &str) {
        let entry = host.sessions.get(session);
        let is_there = entry.is_some_and(|entry| entry.folder.as_ref() == Some(folder));
        let Some(extra) = host.session(session).map(host::extra) else {
            return;
        };
        let (folder, is_locked) = (folder.clone(), extra.locked);
        let note = Self::Untrusted { folder, is_locked };
        if is_there && extra.trusted == Some(false) && !notes.contains(&note) {
            notes.push(note);
        }
    }

    /// Why nothing can be sent before something is done about it.
    pub fn obstacle(&self) -> Option<String> {
        match self {
            Self::NoModel(_) => Some("Choose another model first.".into()),
            Self::NoFolder(_) => Some("Choose another folder for this session first.".into()),
            _ => None,
        }
    }

    /// Whether only somebody who goes on with the session can do something about it.
    pub fn is_a_question(&self) -> bool {
        matches!(
            self,
            Self::NoModel(_) | Self::NeedsKey { .. } | Self::NoFolder(_) | Self::Untrusted { .. }
        )
    }

    /// `place` is what the user calls the device that the session is on, unless it's this one.
    pub fn text(&self, place: Option<&str>) -> String {
        let on = on(place);
        match self {
            Self::Old(problem) => format!("This session isn't up to date. {problem}"),
            Self::Coming(progress) => {
                let progress = progress
                    .as_deref()
                    .unwrap_or("Sepulkit is getting this session.");
                let progress = progress.trim_end_matches('.');
                format!(
                    "{progress}. So far, you only see its end. What you send goes out when all of \
                     it is here."
                )
            }
            Self::NotImported(problem) => {
                format!("Sepulkit can't get all of this session. {problem}")
            }
            Self::Incomplete(problem) => format!("Something of this session is missing. {problem}"),
            Self::NoModel(model) if model.is_empty() => {
                "The model of this session isn't there any more. Choose another one to go on."
                    .into()
            }
            Self::NoModel(model) => format!(
                "This session used {model}, which isn't there any more. Choose another model to \
                 go on."
            ),
            Self::NoFolder(folder) => format!(
                "The folder {}{on} doesn't exist any more. Choose where the agent should work now.",
                folder.as_str()
            ),
            Self::Untrusted { folder, is_locked } => {
                let if_not = match is_locked {
                    true => {
                        "its commands are locked in: they can only change this folder, can't open \
                         your other files, and have no internet connection of their own until you agree. \
                         That protects you from mistakes and from most harmful programs, but not from \
                         every one"
                    }
                    false => "it asks before every change",
                };
                format!(
                    "Do you trust what's in \"{}\"{on}? If you do, the agent works in it without \
                     asking, and follows its instructions. If you don't, {if_not}.",
                    folder.name()
                )
            }
            Self::Instructions(problem)
            | Self::Failed(problem)
            | Self::NeedsKey { problem, .. } => problem.clone(),
        }
    }

    /// The same for a session where nothing asks the user, because they allow all there, or
    /// `everywhere`. Trust is only about what the agent follows then.
    pub fn text_without_questions(&self, place: Option<&str>, everywhere: bool) -> String {
        let Self::Untrusted { folder, .. } = self else {
            return self.text(place);
        };
        let sessions = match everywhere {
            true => "in all sessions",
            false => "in this session",
        };
        format!(
            "Do you trust what's in \"{}\"{}? If you do, the agent follows its instructions. If you \
             don't, it doesn't. It never asks you before it does something, because you allow all \
             {sessions}.",
            folder.name(),
            on(place)
        )
    }
}

fn on(place: Option<&str>) -> String {
    let on = place.map(|place| format!(" on {place}"));
    on.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        key::HostId,
        link::{Link, Update},
    };

    const SESSION: &str = "ahp-session:/a";
    const CHAT: &str = "ahp-chat:/a";

    fn notes(extra: &Value) -> Vec<Note> {
        notes_with(Host::new(HostId::here(), Link::to_nowhere()), extra)
    }

    fn notes_with(mut host: Host, extra: &Value) -> Vec<Note> {
        let folder = sepulkit_link::files::uri(&std::env::temp_dir());
        let summary = json!({
            "resource": SESSION, "title": "A", "status": 1, "provider": "sepulkit",
            "createdAt": "2026-06-01T12:00:00Z", "modifiedAt": "2026-06-01T12:00:00Z",
            "workingDirectories": [folder],
        });
        let state = json!({
            "resource": SESSION, "title": "A", "status": 1, "provider": "sepulkit",
            "createdAt": "2026-06-01T12:00:00Z", "modifiedAt": "2026-06-01T12:00:00Z",
            "lifecycle": "ready", "chats": [], "activeClients": [], "activity": "Half of it is here.",
            "_meta": { "sepulkit": extra },
        });
        host.take(Update::Sessions(vec![
            serde_json::from_value(summary).unwrap(),
        ]));
        host.take(Update::Session {
            session: SESSION.into(),
            state: serde_json::from_value(state).unwrap(),
        });
        Note::all(&host, SESSION, CHAT)
    }

    #[test]
    fn a_refused_key_only_concerns_those_who_need_it() {
        let about = json!({
            "instance": "018f0000-0000-7000-8000-000000000000", "version": "1", "process": 1,
            "signIn": { "state": "unknown" }, "trustedFolders": [],
            "sources": [
                { "id": "one", "name": "One", "problem": "It has expired.", "needsKey": true },
                // That gets better by itself.
                { "id": "two", "name": "Two", "problem": "Nobody answers." },
            ],
        });
        let note = Note::NeedsKey {
            source: "one".into(),
            problem: "It has expired.".into(),
        };
        assert_eq!(note.text(None), "It has expired.");
        for (model, expected) in [
            ("one/opus", vec![note]),
            ("two/opus", vec![]),
            ("opus", vec![]),
        ] {
            let mut host = Host::new(HostId::here(), Link::to_nowhere());
            host.take(Update::About(
                serde_json::from_value(about.clone()).unwrap(),
            ));
            let extra = json!({ "model": { "id": model } });
            assert_eq!(notes_with(host, &extra), expected, "{model}");
        }
    }

    fn import(more: &Value) -> Value {
        let mut import = json!({ "from": "copilot", "client": "desktop" });
        let more = more.as_object().unwrap().clone();
        import.as_object_mut().unwrap().extend(more);
        import
    }

    #[test]
    fn an_ordinary_session_needs_no_words() {
        assert_eq!(notes(&json!({ "trusted": false })), []);
        let continued = import(&json!({ "continued": true }));
        assert_eq!(notes(&json!({ "trusted": false, "import": continued })), []);
    }

    #[test]
    fn an_imported_session_says_what_is_missing() {
        let coming = json!({ "import": import(&json!({ "isComing": true })) });
        let progress = Some("Half of it is here.".into());
        assert_eq!(notes(&coming), [Note::Coming(progress)]);
        let failed = import(&json!({ "isComing": true, "problem": "The disk is full." }));
        let failed = notes(&json!({ "import": failed }));
        assert_eq!(failed, [Note::NotImported("The disk is full.".into())]);
        let old = json!({
            "import": import(&json!({ "problem": "An image is gone." })),
            "trusted": false, "folderMissing": true,
            "modelMissing": true, "model": { "id": "old" },
        });
        let folder = Folder::from_path(&std::env::temp_dir());
        assert_eq!(
            notes(&old),
            [
                Note::Incomplete("An image is gone.".into()),
                Note::NoFolder(folder.clone()),
                Note::NoModel("old".into()),
            ]
        );
        let untrusted = json!({ "import": import(&json!({})), "trusted": false });
        assert_eq!(notes(&untrusted), [asks(folder, false)]);
    }

    fn asks(folder: Folder, is_locked: bool) -> Note {
        Note::Untrusted { folder, is_locked }
    }

    #[test]
    fn a_question_says_which_computer_it_is_about() {
        let folder = Folder::new("/srv/site");
        for is_locked in [false, true] {
            let text = asks(folder.clone(), is_locked).text(Some("server"));
            assert!(text.contains(r#"in "site" on server?"#), "{text}");
            assert_eq!(text.contains("locked in"), is_locked, "{text}");
        }
        let text = Note::NoFolder(folder).text(Some("server"));
        assert!(text.contains("/srv/site on server doesn't"), "{text}");
    }

    #[test]
    fn nobody_promises_a_question_where_nothing_asks() {
        let note = asks(Folder::new("/srv/site"), true);
        for (everywhere, sessions) in [(false, "this session."), (true, "all sessions.")] {
            let text = note.text_without_questions(Some("server"), everywhere);
            assert!(text.contains(r#"in "site" on server?"#), "{text}");
            assert!(text.ends_with(sessions), "{text}");
            assert!(!text.contains("asks before"), "{text}");
        }
    }
}
