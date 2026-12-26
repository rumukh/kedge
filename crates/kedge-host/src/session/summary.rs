//! A session in a list, and what the host saves with it.

use ahp_types::{
    notifications::PartialSessionSummary,
    state::{Message, ProjectInfo, SessionChatSummary, SessionStatus, SessionSummary},
};
use kedge_core::agent::Status;
use kedge_link::{
    extension::{self, SessionExtra},
    files,
};
use kedge_store::{Listed, SessionInfo};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{models::PROVIDER, names};

/// The title of the only chat in a session. It never changes, because AHP can't tell the
/// subscribers of a chat about a new title. Clients should show the one of the session.
pub const CHAT_TITLE: &str = "Chat";

/// The host's own values of a session, in [`SessionInfo::extra`]. They're saved, so they may only
/// grow.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Marks {
    /// The name that the client has chosen for the session, if it isn't a UUID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub read: bool,
    pub archived: bool,
    pub chat_read: bool,
    pub chat_archived: bool,
    /// A prompt that the user hasn't sent yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<Message>,
}

impl Marks {
    pub const KEY: &str = "host";

    pub fn of(info: &SessionInfo) -> Self {
        let marks = info.extra.get(Self::KEY).map(Self::deserialize);
        marks.and_then(Result::ok).unwrap_or_default()
    }

    pub fn to_json(&self) -> serde_json::Value {
        json!(self)
    }
}

pub fn name(info: &SessionInfo, marks: &Marks) -> String {
    marks.name.clone().unwrap_or_else(|| info.id.to_string())
}

pub fn title(info: &SessionInfo) -> String {
    match info.title.trim() {
        "" => "New session".into(),
        title => title.into(),
    }
}

/// AHP's bits for what a session or a chat is doing and whether the user has seen it.
pub fn status(status: Status, read: bool, archived: bool) -> u32 {
    let mut bits = match status {
        Status::Idle => SessionStatus::Idle,
        Status::Working => SessionStatus::InProgress,
        Status::NeedsApproval => SessionStatus::InputNeeded,
        Status::Failed => SessionStatus::Error,
    };
    if read {
        bits |= SessionStatus::IsRead;
    }
    if archived {
        bits |= SessionStatus::IsArchived;
    }
    bits.bits()
}

pub fn project(info: &SessionInfo) -> ProjectInfo {
    let name = info.folder.file_name().unwrap_or(info.folder.as_os_str());
    ProjectInfo {
        uri: files::uri(&info.folder),
        display_name: name.to_string_lossy().into_owned(),
    }
}

pub fn summary(info: &SessionInfo, marks: &Marks, activity: Option<String>) -> SessionSummary {
    let name = name(info, marks);
    let chat = names::chat_uri(&name);
    SessionSummary {
        provider: PROVIDER.into(),
        title: title(info),
        status: status(info.status, marks.read, marks.archived),
        activity,
        origin: None,
        project: Some(project(info)),
        working_directories: Some(vec![files::uri(&info.folder)]),
        annotations: None,
        resource: names::session_uri(&name),
        created_at: names::time(info.created),
        modified_at: names::time(info.changed),
        changes: None,
        meta: None,
        chats: Some(vec![SessionChatSummary {
            resource: chat.clone(),
            title: CHAT_TITLE.into(),
            origin: None,
            interactivity: None,
            provider: None,
            status: Some(status(info.status, marks.chat_read, marks.chat_archived)),
            changes: None,
        }]),
        default_chat: Some(chat),
    }
}

pub fn listed(listed: &Listed) -> SessionSummary {
    let info = &listed.info;
    let mut summary = summary(info, &Marks::of(info), None);
    if let Some(problem) = &listed.damaged {
        summary.status = SessionStatus::Error.bits();
        summary.meta = extension::to_meta(&SessionExtra {
            damaged: Some(problem.clone()),
            ..SessionExtra::default()
        });
    }
    summary
}

/// What has changed in a list. The time alone isn't worth a message, because it changes with
/// every step.
pub fn changes(old: &SessionSummary, new: &SessionSummary) -> Option<PartialSessionSummary> {
    fn news<T: PartialEq + Clone>(old: &T, new: &T) -> Option<T> {
        (old != new).then(|| new.clone())
    }
    let mut changes = PartialSessionSummary {
        title: news(&old.title, &new.title),
        status: news(&old.status, &new.status),
        // Nothing stands for no change, so it takes an empty text to clear it.
        activity: news(&old.activity, &new.activity).map(Option::unwrap_or_default),
        chats: news(&old.chats, &new.chats).flatten(),
        ..PartialSessionSummary::default()
    };
    if changes == PartialSessionSummary::default() {
        return None;
    }
    changes.modified_at = Some(new.modified_at.clone());
    Some(changes)
}
