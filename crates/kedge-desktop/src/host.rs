//! What's known about a host and its sessions. Everything that the window shows comes from here.
//!
//! It only follows what the host says, with AHP's own rules. So it's the same as in the host, and
//! nothing in here has to be saved.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    thread,
    time::Instant,
};

use ahp::reducers::{apply_action_to_chat, apply_action_to_session};
use ahp_types::{
    actions::StateAction,
    common::Uri,
    state::{
        ChatInteractivity, ChatState, ChatSummary, ChildCustomization, Customization,
        CustomizationLoadState, DirectoryCustomization, ModelSelection, ResponsePart,
        SessionModelInfo, SessionState, ToolCallState,
    },
};
use kedge_link::extension::{self, CONTEXT_TIER, HostState, SessionExtra, THINKING_LEVEL};
use kedge_transcript::document::Document;

use crate::{
    key::{HostId, SessionKey},
    link::{Connection, Link, Update},
    sessions::{Moment, Sessions},
};

pub struct Host {
    pub id: HostId,
    pub link: Link,
    pub connection: Connection,
    /// Since when it's like that.
    pub since: Instant,
    pub about: Option<HostState>,
    /// Since when it has been waiting for its agents, to change to another version of Kedge.
    pub waiting: Option<Instant>,
    pub models: Vec<SessionModelInfo>,
    pub sessions: Sessions,
    /// The states of sessions that somebody looks at.
    open: HashMap<Uri, SessionState>,
    chats: HashMap<Uri, ChatState>,
    /// How chats look that were just opened, until somebody [takes](Self::take_document) it.
    documents: HashMap<Uri, Document>,
    /// Why the host can't show a session or a chat at the moment.
    trouble: HashMap<Uri, String>,
}

/// What's different after an update.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    Connection,
    /// Who's signed in, which folders are trusted, and the like.
    About,
    Models,
    /// Something in the list of sessions.
    List,
    /// A session has come to a point that the user may want to know about.
    Moment(Uri, Moment),
    /// The state of an open session.
    Session(Uri),
    /// Something in an open chat.
    Chat(Uri),
    /// The whole state of a chat has come. It may have been there before.
    Opened(Uri),
    /// This session or chat doesn't exist any more.
    Gone(Uri),
}

impl Host {
    pub fn new(id: HostId, link: Link) -> Self {
        Self {
            sessions: Sessions::new(id.clone()),
            id,
            link,
            connection: Connection::Starting,
            since: Instant::now(),
            about: None,
            waiting: None,
            models: Vec::new(),
            open: HashMap::new(),
            chats: HashMap::new(),
            documents: HashMap::new(),
            trouble: HashMap::new(),
        }
    }

    pub fn take(&mut self, update: Update) -> Vec<News> {
        match update {
            Update::Connection(connection) => {
                if self.connection == connection {
                    return Vec::new();
                }
                self.connection = connection;
                self.since = Instant::now();
                vec![News::Connection]
            }
            Update::Models(models) => {
                self.models = models;
                vec![News::Models]
            }
            Update::About(about) => {
                let change = about.change.as_ref();
                let is_waiting = change.is_some_and(|change| change.waiting.is_some());
                self.waiting = match self.waiting {
                    None => is_waiting.then(Instant::now),
                    since => since.filter(|_| is_waiting),
                };
                self.about = Some(*about);
                vec![News::About]
            }
            Update::Sessions(summaries) => {
                self.sessions.replace(summaries);
                vec![News::List]
            }
            Update::SessionAdded(summary) => {
                self.sessions.add(*summary);
                vec![News::List]
            }
            Update::SessionRemoved(session) => {
                let was_there = self.sessions.remove(&session);
                let list = was_there.then_some(News::List);
                list.into_iter().chain(self.forget(session)).collect()
            }
            Update::SessionChanged { session, changes } => {
                let moment = self.sessions.change(&session, *changes);
                in_the_list(session, moment)
            }
            Update::Session { session, state } => {
                self.trouble.remove(&session);
                drop_elsewhere(self.open.insert(session.clone(), *state));
                vec![News::Session(session)]
            }
            Update::Chat {
                chat,
                state,
                document,
            } => {
                self.trouble.remove(&chat);
                drop_elsewhere(self.chats.insert(chat.clone(), *state));
                drop_elsewhere(self.documents.insert(chat.clone(), *document));
                vec![News::Opened(chat)]
            }
            Update::Changed(change) => self.change(&change.channel, &change.action),
            Update::Gone(channel) => self.forget(channel),
            Update::Unavailable { channel, problem } => {
                let is_chat = self.chats.contains_key(&channel);
                self.trouble.insert(channel.clone(), problem);
                vec![match is_chat {
                    true => News::Chat(channel),
                    false => News::Session(channel),
                }]
            }
        }
    }

    /// The user has seen this session.
    pub fn mark_read(&mut self, session: &str) -> Vec<News> {
        let moment = self.sessions.mark_read(session);
        in_the_list(session.to_owned(), moment)
    }

    fn change(&mut self, channel: &str, action: &StateAction) -> Vec<News> {
        if let Some(chat) = self.chats.get_mut(channel) {
            apply_action_to_chat(chat, action);
            return vec![News::Chat(channel.to_owned())];
        }
        let Some(session) = self.open.get_mut(channel) else {
            return Vec::new();
        };
        apply_action_to_session(session, action);
        let mut news = vec![News::Session(channel.to_owned())];
        if let StateAction::SessionChatRemoved(gone) = action {
            news.extend(self.forget(gone.chat.clone()));
        }
        news
    }

    /// Something doesn't exist any more.
    fn forget(&mut self, channel: Uri) -> Vec<News> {
        self.trouble.remove(&channel);
        drop_elsewhere(self.documents.remove(&channel));
        if let Some(chat) = self.chats.remove(&channel) {
            drop_elsewhere(Some(chat));
            return vec![News::Gone(channel)];
        }
        let Some(session) = self.open.remove(&channel) else {
            return Vec::new();
        };
        let chats = session.chats.iter().map(|chat| &chat.resource);
        let gone = chats.filter_map(|chat| self.chats.remove_entry(chat));
        let (gone, states): (Vec<Uri>, Vec<ChatState>) = gone.unzip();
        drop_elsewhere(Some((session, states)));
        let all = [channel].into_iter().chain(gone);
        all.map(News::Gone).collect()
    }

    /// Nobody looks at this session or this chat any more.
    pub fn close(&mut self, channel: &str) {
        self.link.unsubscribe(channel);
        self.trouble.remove(channel);
        drop_elsewhere(self.documents.remove(channel));
        drop_elsewhere(self.chats.remove(channel));
        drop_elsewhere(self.open.remove(channel));
    }

    pub fn session(&self, session: &str) -> Option<&SessionState> {
        self.open.get(session)
    }

    pub fn chat(&self, chat: &str) -> Option<&ChatState> {
        self.chats.get(chat)
    }

    /// How a chat looked when it was opened. It's only there once.
    pub fn take_document(&mut self, chat: &str) -> Option<Document> {
        self.documents.remove(chat)
    }

    /// Why this session or this chat isn't up to date.
    pub fn trouble(&self, channel: &str) -> Option<&str> {
        self.trouble.get(channel).map(String::as_str)
    }

    pub fn key(&self, session: &str) -> SessionKey {
        SessionKey::new(&self.id, session)
    }

    pub fn is_connected(&self) -> bool {
        matches!(self.connection, Connection::Connected { .. })
    }

    /// Whether the agent may work in this folder without asking. The host has the last word, once
    /// there's a session.
    pub fn trusts(&self, folder: &Path) -> bool {
        let trusted = self.about.iter().flat_map(|about| &about.trusted_folders);
        let folder = comparable(folder);
        let mut trusted = trusted.map(|trusted| comparable(Path::new(trusted)));
        trusted.any(|trusted| folder.starts_with(trusted))
    }

    // Models.

    pub fn model(&self, id: &str) -> Option<&SessionModelInfo> {
        self.models.iter().find(|model| model.id == id)
    }

    /// The model that a session uses next, or the one for new sessions.
    pub fn chosen(&self, session: Option<&str>) -> Option<ModelSelection> {
        match session {
            Some(session) => extra(self.session(session)?).model,
            None => self.about.as_ref()?.model.clone(),
        }
    }
}

/// Taking a long chat apart takes a while, and the window shouldn't wait for that.
fn drop_elsewhere<T: Send + 'static>(old: Option<T>) {
    if let Some(old) = old {
        // Without another thread, it happens right here.
        let _ = thread::Builder::new().spawn(move || drop(old));
    }
}

/// Windows doesn't care about capital letters.
fn comparable(folder: &Path) -> PathBuf {
    match cfg!(windows) {
        true => folder.to_string_lossy().to_lowercase().into(),
        false => folder.to_owned(),
    }
}

fn in_the_list(session: Uri, moment: Option<Moment>) -> Vec<News> {
    let moment = moment.map(|moment| News::Moment(session, moment));
    [News::List].into_iter().chain(moment).collect()
}

/// What Kedge says about a session, besides what AHP has.
pub fn extra(session: &SessionState) -> SessionExtra {
    extension::from_meta(session.meta.as_ref()).unwrap_or_default()
}

/// How hard a model can think, from least to most. Empty if there's nothing to choose.
pub fn levels(model: &SessionModelInfo) -> Vec<&str> {
    let schema = model.config_schema.as_ref();
    let levels = schema.and_then(|schema| schema.properties.get(THINKING_LEVEL));
    let levels = levels.and_then(|level| level.r#enum.as_ref());
    let levels = levels.into_iter().flatten();
    levels.filter_map(|level| level.as_str()).collect()
}

/// The level in a choice, if there's one.
pub fn level(choice: &ModelSelection) -> Option<&str> {
    choice.config.as_ref()?.get(THINKING_LEVEL)?.as_str()
}

/// How long a conversation can get, for models that cost more from some length on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Context {
    /// What the host calls it.
    pub tier: String,
    pub label: String,
    /// The size, and what it costs.
    pub about: String,
    /// It's what a new session gets.
    pub is_default: bool,
}

/// What there's to choose about that. Empty if the price is always the same.
pub fn contexts(model: &SessionModelInfo) -> Vec<Context> {
    let schema = model.config_schema.as_ref();
    let Some(schema) = schema.and_then(|schema| schema.properties.get(CONTEXT_TIER)) else {
        return Vec::new();
    };
    let default = schema.default.as_ref().and_then(|tier| tier.as_str());
    let word = |words: &Option<Vec<String>>, index: usize| {
        let word = words.as_ref().and_then(|words| words.get(index));
        word.cloned().unwrap_or_default()
    };
    let tiers = schema.r#enum.iter().flatten().enumerate();
    let tiers = tiers.filter_map(|(index, tier)| {
        let tier = tier.as_str()?;
        Some(Context {
            tier: tier.to_owned(),
            label: word(&schema.enum_labels, index),
            about: word(&schema.enum_descriptions, index),
            is_default: default == Some(tier),
        })
    });
    tiers.collect()
}

/// The one in a choice, if there's one.
pub fn context<'a>(choice: &ModelSelection, model: &'a [Context]) -> Option<&'a Context> {
    let tier = choice.config.as_ref()?.get(CONTEXT_TIER)?.as_str()?;
    model.iter().find(|context| context.tier == tier)
}

/// Whether the agent waits until the user allows something.
pub fn is_asking(chat: &ChatState) -> bool {
    let parts = chat
        .active_turn
        .iter()
        .flat_map(|turn| &turn.response_parts);
    parts.rev().any(|part| {
        let ResponsePart::ToolCall(part) = part else {
            return false;
        };
        matches!(part.tool_call, ToolCallState::PendingConfirmation(_))
    })
}

/// The chats of a session that the user may see. The one with the user comes first.
pub fn chats(session: &SessionState) -> impl Iterator<Item = &ChatSummary> {
    let is_hidden = |chat: &&ChatSummary| chat.interactivity == Some(ChatInteractivity::Hidden);
    session.chats.iter().filter(move |chat| !is_hidden(chat))
}

/// Whether the user can only read a chat, such as the one of a sub-agent.
pub fn is_read_only(interactivity: Option<&ChatInteractivity>) -> bool {
    matches!(interactivity, Some(it) if *it != ChatInteractivity::Full)
}

/// A command that the user can give at the start of a prompt.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
}

fn folders(session: &SessionState) -> impl Iterator<Item = &DirectoryCustomization> {
    let all = session.customizations.iter().flatten();
    all.filter_map(|it| match it {
        Customization::Directory(folder) => Some(folder),
        _ => None,
    })
}

/// The skills that the agent of a session knows.
pub fn skills(session: &SessionState) -> Vec<Skill> {
    let folders = folders(session).filter(|folder| folder.enabled);
    let children = folders.flat_map(|folder| folder.children.iter().flatten());
    let skills = children.filter_map(|child| match child {
        ChildCustomization::Skill(skill) if skill.disable_user_invocation != Some(true) => {
            Some(Skill {
                name: skill.name.clone(),
                description: skill.description.clone().unwrap_or_default(),
            })
        }
        _ => None,
    });
    let mut skills: Vec<Skill> = skills.collect();
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

/// Whether instructions or skills were left out because the user doesn't trust their folder.
pub fn ignores_instructions(session: &SessionState) -> bool {
    folders(session).any(|folder| !folder.enabled)
}

/// What's wrong with the instructions and skills that the agent should have.
pub fn instruction_problems(session: &SessionState) -> Vec<String> {
    let problems = folders(session).filter_map(|folder| match &folder.load {
        Some(CustomizationLoadState::Degraded(state)) => Some(state.message.clone()),
        Some(CustomizationLoadState::Error(state)) => Some(state.message.clone()),
        _ => None,
    });
    problems.collect()
}

#[cfg(test)]
mod tests {
    use ahp_types::actions::ActionEnvelope;
    use serde_json::{Value, json};

    use super::*;

    const SESSION: &str = "ahp-session:/1";
    const CHAT: &str = "ahp-chat:/1";

    fn host() -> Host {
        Host::new(HostId::here(), Link::to_nowhere())
    }

    fn session() -> Update {
        let state = json!({
            "provider": "kedge",
            "title": "Fix it",
            "status": 1,
            "lifecycle": "ready",
            "activeClients": [],
            "chats": [{ "resource": CHAT, "title": "Chat", "status": 1,
                        "modifiedAt": "2026-06-10T12:00:00Z" }],
            "_meta": { "kedge": {
                "trusted": false,
                "model": { "id": "m", "config": { "thinkingLevel": "high" } },
            } },
            "customizations": [
                {
                    "type": "directory", "id": "1", "uri": "file:///a", "name": "a",
                    "contents": "skill", "writable": false, "enabled": true,
                    "load": { "kind": "degraded", "message": "x is broken." },
                    "children": [
                        { "type": "skill", "id": "s", "uri": "file:///a/s", "name": "review",
                          "description": "Looks for mistakes" },
                    ],
                },
                {
                    "type": "directory", "id": "2", "uri": "file:///b", "name": "b",
                    "contents": "rule", "writable": false, "enabled": false,
                },
            ],
        });
        Update::Session {
            session: SESSION.into(),
            state: serde_json::from_value(state).unwrap(),
        }
    }

    fn chat() -> Update {
        let state = json!({
            "resource": CHAT, "title": "Chat", "status": 1,
            "modifiedAt": "2026-06-10T12:00:00Z", "turns": [],
        });
        let state: Box<ChatState> = serde_json::from_value(state).unwrap();
        Update::Chat {
            chat: CHAT.into(),
            document: Document::new(&state).into(),
            state,
        }
    }

    fn changed(channel: &str, action: Value) -> Update {
        Update::Changed(Box::new(ActionEnvelope {
            channel: channel.into(),
            action: serde_json::from_value(action).unwrap(),
            server_seq: 1,
            origin: None,
            rejection_reason: None,
        }))
    }

    #[test]
    fn long_conversations_are_a_choice_where_they_cost_more() {
        let model = |properties: Value| -> SessionModelInfo {
            serde_json::from_value(json!({
                "id": "m", "provider": "copilot", "name": "M",
                "configSchema": { "type": "object", "properties": properties },
            }))
            .unwrap()
        };
        assert_eq!(contexts(&model(json!({}))), []);
        let model = model(json!({ CONTEXT_TIER: {
            "type": "string", "title": "Context", "default": "default",
            "enum": ["default", "long_context"], "enumLabels": ["Normal", "Long"],
            "enumDescriptions": ["Up to 272k tokens.", "Above 272k tokens, it costs twice as much."],
        } }));
        let all = contexts(&model);
        assert_eq!(all[0].label, "Normal");
        assert!(all[0].is_default && !all[1].is_default);
        assert_eq!(all[1].about, "Above 272k tokens, it costs twice as much.");
        let choice = extension::select_model("m", Some("high"));
        assert_eq!(context(&choice, &all), None);
        let choice = extension::with_context(choice, "long_context");
        assert_eq!(context(&choice, &all), Some(&all[1]));
        assert_eq!(level(&choice), Some("high"));
    }

    #[test]
    fn it_follows_an_open_session() {
        let mut host = host();
        let title = json!({ "type": "session/titleChanged", "title": "New" });
        assert_eq!(host.take(changed(SESSION, title.clone())), []);
        host.take(session());
        assert_eq!(host.take(chat()), [News::Opened(CHAT.into())]);
        assert!(host.take_document(CHAT).is_some() && host.take_document(CHAT).is_none());
        assert_eq!(
            host.take(changed(SESSION, title)),
            [News::Session(SESSION.into())]
        );
        assert_eq!(host.session(SESSION).unwrap().title, "New");
        let prompt = json!({
            "type": "chat/turnStarted", "turnId": "t", "startedAt": "2026-06-10T12:00:00Z",
            "message": { "text": "Go", "origin": { "kind": "user" } },
        });
        assert_eq!(host.take(changed(CHAT, prompt)), [News::Chat(CHAT.into())]);
        assert_eq!(
            host.chat(CHAT).unwrap().active_turn.as_ref().unwrap().id,
            "t"
        );
    }

    #[test]
    fn a_deleted_session_takes_its_chats_along() {
        let mut host = host();
        host.take(session());
        host.take(chat());
        let news = host.take(Update::SessionRemoved(SESSION.into()));
        assert_eq!(news, [News::Gone(SESSION.into()), News::Gone(CHAT.into())]);
        assert!(host.chat(CHAT).is_none());

        host.take(session());
        host.take(chat());
        host.close(CHAT);
        host.close(SESSION);
        assert!(host.chat(CHAT).is_none() && host.session(SESSION).is_none());
    }

    #[test]
    fn trouble_is_over_when_the_state_comes() {
        let mut host = host();
        host.take(session());
        host.take(Update::Unavailable {
            channel: SESSION.into(),
            problem: "Locked".into(),
        });
        assert_eq!(host.trouble(SESSION), Some("Locked"));
        host.take(session());
        assert_eq!(host.trouble(SESSION), None);
    }

    #[test]
    fn the_details_of_a_session_are_there() {
        let mut host = host();
        host.take(session());
        let state = host.session(SESSION).unwrap();
        assert_eq!(extra(state).trusted, Some(false));
        assert!(ignores_instructions(state));
        assert_eq!(instruction_problems(state), ["x is broken."]);
        assert_eq!(skills(state)[0].name, "review");
        let chosen = host.chosen(Some(SESSION)).unwrap();
        assert_eq!((&*chosen.id, level(&chosen)), ("m", Some("high")));
        assert_eq!(host.chosen(None), None);
    }
}
