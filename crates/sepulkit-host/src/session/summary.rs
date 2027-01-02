//! A session in a list, and what the host saves with it.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use ahp_types::{
    common::Uri,
    notifications::PartialSessionSummary,
    state::{
        AutomationSessionOrigin, ChatState, ChatSummary, Message, ProjectInfo, SessionChatSummary,
        SessionLifecycle, SessionOrigin, SessionState, SessionStatus, SessionSummary,
    },
};
use sepulkit_core::{
    agent::Status,
    id::{PromptId, SessionId},
};
use sepulkit_import::{COPILOT, Client, Found, Project, Source};
use sepulkit_link::{
    attention::Need,
    automations::RunResult,
    extension::{self, Chain, ImportClient, ImportExtra, SessionExtra, Starter},
    files,
};
use sepulkit_store::{Listed, SessionInfo};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use super::{
    allow_all::{AllowAll, InRun},
    sent::SentFrom,
    together::Used,
};
use crate::{chats::Chats, host::Host, models::PROVIDER, names};

/// The title of the chat with the agent of a session. It never changes, because AHP can't tell the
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
    /// `None` if the user hasn't said anything about that in Sepulkit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    pub chat_read: bool,
    pub chat_archived: bool,
    /// A prompt that the user hasn't sent yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<Message>,
    /// See [`project_of`]. `None` if that's the same as what the import says, or if it's a [chat](crate::chats). But
    /// whether it's one only depends on its folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<Project>,
    /// The user has moved it, so it has done something in another folder before.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub moved: bool,
    /// The folder that Sepulkit has made for it when it was a chat, or for the one whose agent has started it. It stays
    /// the same if the session moves to another one. See [`Chats::of`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_folder: Option<PathBuf>,
    /// If it was made for a run of an automation, which one that was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<RunOf>,
    /// Something else has happened in that session since then, so there's more in it than that run. Mostly
    /// it was the user who has gone on with it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub taken: bool,
    /// What has come of that run, see [`SessionExtra::run_result`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_result: Option<RunResult>,
    /// While a run is going on: whether the user had read everything before it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_before_run: Option<bool>,
    /// The user has put it into the archive, and it's only in the list for a run. If that has nothing to
    /// say, it goes back there.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub archived_before_run: bool,
    /// The same, but there's something to see, so it stays in the list. The user hasn't said that they want it
    /// there.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub brought_back: bool,
    /// If the user hadn't read everything before the last run, and that one has said nothing new.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unseen: Option<Unseen>,
    /// Nobody needs this session any more. But something still goes on here, maybe in the background, and the
    /// archive would end that.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub archive_later: bool,
    /// The agent that has started this session, if it was one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_by: Option<Starter>,
    /// If an agent has chosen the folder, and it isn't in the user's project. Versions before 0.8.0 haven't noted
    /// that, so whatever is from them counts as the user's choice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_from: Option<SentFrom>,
    /// See [`chain`](super::chain) for these two. `None` if the user has had the last word here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain: Option<Chain>,
    #[serde(skip_serializing_if = "is_zero")]
    pub given: u32,
    /// See [`together`](super::together) for these three. `None` if the user hasn't said anything here, or if nobody
    /// knows all that has been used since then, for example because an earlier version was at work.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used: Option<Used>,
    /// Where the user has asked for what the last turn does. `None` if that's here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asked_in: Option<SessionId>,
    /// The same for the turns from which something may still go on.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub asked_before: BTreeMap<PromptId, SessionId>,
    /// See [`SessionExtra::for_agents`].
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub for_agents: bool,
    /// The time zone of whoever has written the last prompt, if that's known. If they talk about
    /// 9:00, it's theirs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    /// What the user has said about "Allow all", see [`allow_all`](super::allow_all). `None` if the session goes by
    /// what counts for all of them. If it goes by the runs of an automation, this is only what has counted here the
    /// last time that somebody has looked. Versions before 0.7.1 don't know more than that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_all: Option<AllowAll>,
    /// Missing if it doesn't go by the runs of one, or if one of these versions has saved it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_all_in_run: Option<InRun>,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Unseen {
    /// What the session needed them for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub need: Option<Need>,
    /// The run has failed since then, but it goes on by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_outage: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunOf {
    /// The name that its client has given to it.
    pub automation: String,
    pub id: Uuid,
}

impl RunOf {
    fn origin(&self) -> SessionOrigin {
        SessionOrigin::Automation(AutomationSessionOrigin {
            automation: names::automation_uri(&self.automation),
            run: names::run_uri(self.id),
        })
    }
}

impl Marks {
    pub const KEY: &str = "host";

    pub fn of(info: &SessionInfo) -> Self {
        let marks = info.extra.get(Self::KEY).map(Self::deserialize);
        marks.and_then(Result::ok).unwrap_or_else(|| {
            // What another program has recorded isn't news for the user.
            let is_known = info.extra.contains_key(Source::KEY);
            Self {
                read: is_known,
                chat_read: is_known,
                ..Self::default()
            }
        })
    }

    pub fn to_json(&self) -> serde_json::Value {
        json!(self)
    }

    /// Whether an automation has made it for a run, and nothing else has happened there.
    pub fn is_only_for_run(&self) -> bool {
        self.run.is_some() && !self.taken
    }

    /// What clients may say about that run.
    pub fn result_of_run(&self) -> Option<RunResult> {
        self.run_result.clone().filter(|_| self.is_only_for_run())
    }

    /// The ID of the automation by whose runs this session goes in what's allowed there.
    pub fn runs_of(&self) -> Option<&str> {
        let own = self.run.as_ref().map(|run| run.automation.as_str());
        let in_run = self.allow_all_in_run.as_ref();
        own.or(in_run.and_then(|it| it.helps.as_deref()))
    }

    /// If it's from another program, that one says it until the user goes on with it in Sepulkit.
    pub fn is_archived(&self, info: &SessionInfo, source: Option<&Source>) -> bool {
        self.archived.unwrap_or_else(|| {
            source.is_some_and(|source| source.is_archived && !has_gone_on(info, source))
        })
    }
}

/// Whether the user has done something with an imported session since then.
pub fn has_gone_on(info: &SessionInfo, source: &Source) -> bool {
    info.changed > source.changed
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

/// What a session in this folder belongs to: the main checkout of its Git repository, also if the
/// agent works in another worktree. Without one, it's the folder itself. Asks the disk.
pub fn project_of(folder: &Path) -> Project {
    named(
        folder
            .ancestors()
            .find_map(repository)
            .as_deref()
            .unwrap_or(folder),
    )
}

fn named(folder: &Path) -> Project {
    let name = folder.file_name().unwrap_or(folder.as_os_str());
    let name = name.to_string_lossy();
    // A repository without a checkout is called like this.
    let name = name
        .strip_suffix(".git")
        .filter(|name| !name.is_empty())
        .unwrap_or(&name);
    Project {
        folder: folder.to_owned(),
        name: name.to_owned(),
    }
}

/// The main checkout of the repository that has its files in this folder.
fn repository(folder: &Path) -> Option<PathBuf> {
    let found = sepulkit_paths::repository(folder)?;
    if !found.is_worktree {
        return Some(folder.to_owned());
    }
    let common = files::real_path(&found.common).ok()?;
    match common.file_name() {
        Some(name) if name == ".git" => common.parent().map(Path::to_owned),
        _ => Some(common),
    }
}

fn project(
    chats: &Chats,
    info: &SessionInfo,
    marks: &Marks,
    source: Option<&Source>,
) -> Option<ProjectInfo> {
    let imported = || source.and_then(|source| source.project.clone());
    let project = marks.project.clone().or_else(imported);
    let was_chat = project.is_none() && source.is_some_and(|source| source.is_chat);
    if was_chat || chats.find(&info.folder).is_some() {
        return None;
    }
    // The list of all sessions shouldn't wait for the disk. When somebody opens this one, the
    // host finds out.
    let project = project.unwrap_or_else(|| named(&info.folder));
    // Nobody may know where another program has worked.
    let is_known = !project.folder.as_os_str().is_empty();
    is_known.then(|| ProjectInfo {
        uri: files::uri(&project.folder),
        display_name: project.name,
    })
}

/// `source` has to be what [`Source::of`] says about it. `add` is for what isn't in there.
pub fn summary(
    chats: &Chats,
    info: &SessionInfo,
    marks: &Marks,
    source: Option<&Source>,
    activity: Option<String>,
    add: impl FnOnce(&mut SessionExtra),
) -> SessionSummary {
    let name = name(info, marks);
    let chat = names::chat_uri(&name);
    let has_folder = !info.folder.as_os_str().is_empty();
    let own_chats = || {
        vec![SessionChatSummary {
            resource: chat.clone(),
            title: CHAT_TITLE.into(),
            origin: None,
            interactivity: None,
            provider: None,
            status: Some(status(info.status, marks.chat_read, marks.chat_archived)),
            changes: None,
        }]
    };
    let is_archived = marks.is_archived(info, source);
    let mut extra = SessionExtra {
        import: source.map(|source| import(info, source)),
        is_chat: chats.find(&info.folder).is_some(),
        chat_folder: chats.of(info).first().map(|folder| files::uri(folder)),
        started_by: marks.started_by.clone(),
        for_agents: marks.for_agents,
        allows_all: marks.allow_all.map(|said| said.on),
        only_run: marks.is_only_for_run(),
        run_result: marks.result_of_run(),
        ..SessionExtra::default()
    };
    add(&mut extra);
    SessionSummary {
        provider: PROVIDER.into(),
        title: title(info),
        status: status(info.status, marks.read, is_archived),
        activity,
        origin: marks.run.as_ref().map(RunOf::origin),
        project: project(chats, info, marks, source),
        working_directories: has_folder.then(|| vec![files::uri(&info.folder)]),
        annotations: None,
        resource: names::session_uri(&name),
        created_at: names::time(info.created),
        modified_at: names::time(info.changed),
        changes: None,
        meta: Some(extra)
            .filter(|extra| *extra != SessionExtra::default())
            .and_then(|extra| extension::to_meta(&extra)),
        // An imported session can have hundreds of them, one for each sub-agent. They're only in
        // its state.
        chats: source.is_none().then(own_chats),
        default_chat: Some(chat),
    }
}

/// What clients learn about who has started a session of another program.
pub fn starter(starter: &sepulkit_import::Starter) -> Starter {
    let id = || starter.session.to_string();
    let name = starter.name.clone().unwrap_or_else(id);
    Starter {
        session: Some(names::session_uri(&name)),
        title: starter.title.clone(),
    }
}

pub fn import(info: &SessionInfo, source: &Source) -> ImportExtra {
    ImportExtra {
        from: source.from.clone(),
        client: client(source.client),
        continued: has_gone_on(info, source),
        is_coming: false,
        problem: source.totals.missing(),
    }
}

fn client(client: Client) -> ImportClient {
    match client {
        Client::Desktop => ImportClient::Desktop,
        Client::Cli => ImportClient::Cli,
        Client::Other => ImportClient::Other,
    }
}

/// The one of a session that isn't open. Asks the disk.
pub fn of_closed(host: &Host, session: SessionId) -> Option<SessionSummary> {
    let info = host.store.read(session).and_then(|reader| reader.info());
    let info = info.ok()?;
    let source = Source::of(&info);
    let marks = Marks::of(&info);
    let source = source.as_ref();
    Some(summary(&host.chats, &info, &marks, source, None, |_| {}))
}

/// What the store says about it. That's not all, see [`listed_in`].
pub fn listed(chats: &Chats, listed: &Listed) -> SessionSummary {
    listed_with(chats, listed, |_, _, _| {})
}

/// What clients should see of it.
pub fn listed_in(host: &Host, listed: &Listed) -> SessionSummary {
    listed_with(&host.chats, listed, |marks, source, extra| {
        host.show_rest(marks, source, extra)
    })
}

fn listed_with(
    chats: &Chats,
    listed: &Listed,
    add: impl FnOnce(&Marks, Option<&Source>, &mut SessionExtra),
) -> SessionSummary {
    let info = &listed.info;
    let (marks, source) = (Marks::of(info), Source::of(info));
    let add = |extra: &mut SessionExtra| add(&marks, source.as_ref(), extra);
    let mut summary = summary(chats, info, &marks, source.as_ref(), None, add);
    if let Some(problem) = &listed.damaged {
        let known: SessionExtra = extension::from_meta(summary.meta.as_ref()).unwrap_or_default();
        summary.status = SessionStatus::Error.bits();
        summary.meta = extension::to_meta(&SessionExtra {
            damaged: Some(problem.clone()),
            is_chat: known.is_chat,
            chat_folder: known.chat_folder,
            import: known.import,
            started_by: known.started_by,
            ..SessionExtra::default()
        });
    }
    summary
}

impl Host {
    /// Adds to what clients see of a session what isn't in the store, because it can change without it.
    pub fn show_rest(&self, marks: &Marks, source: Option<&Source>, extra: &mut SessionExtra) {
        self.show_allow_all_in(marks, extra);
        let started_by = source.and_then(|source| self.imports.starter(source));
        extra.started_by = extra.started_by.take().or(started_by);
    }
}

/// A session of another program that isn't in the store yet. `problem` says why the import didn't
/// work.
pub fn found(chats: &Chats, found: &Found, problem: Option<String>) -> SessionSummary {
    let info = SessionInfo {
        id: found.id,
        title: match found.title.trim() {
            "" => "Session from Copilot".into(),
            title => title.into(),
        },
        folder: found.folder.clone(),
        created: found.created,
        changed: found.changed,
        status: Status::Idle,
        grants: Vec::new(),
        extra: BTreeMap::new(),
    };
    let marks = Marks {
        read: true,
        chat_read: true,
        archived: Some(found.is_archived),
        project: found.project.clone(),
        ..Marks::default()
    };
    let listed = summary(chats, &info, &marks, None, None, |_| {});
    SessionSummary {
        meta: extension::to_meta(&SessionExtra {
            import: Some(ImportExtra {
                from: COPILOT.into(),
                client: client(found.client),
                continued: false,
                is_coming: true,
                problem,
            }),
            started_by: found.started_by.as_ref().map(starter),
            ..SessionExtra::default()
        }),
        chats: None,
        project: listed.project.filter(|_| !found.is_chat),
        ..listed
    }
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
        // Nothing stands for no change, so it takes something empty to clear one of these.
        activity: news(&old.activity, &new.activity).map(Option::unwrap_or_default),
        meta: news(&old.meta, &new.meta).map(Option::unwrap_or_default),
        project: news(&old.project, &new.project).flatten(),
        working_directories: news(&old.working_directories, &new.working_directories).flatten(),
        chats: news(&old.chats, &new.chats).flatten(),
        ..PartialSessionSummary::default()
    };
    if changes == PartialSessionSummary::default() {
        return None;
    }
    changes.modified_at = Some(new.modified_at.clone());
    Some(changes)
}

/// The state of a session, as far as its place in the list says it.
pub fn state(summary: &SessionSummary, chats: Vec<ChatSummary>) -> SessionState {
    SessionState {
        provider: PROVIDER.into(),
        title: summary.title.clone(),
        status: summary.status,
        activity: None,
        origin: summary.origin.clone(),
        project: summary.project.clone(),
        working_directories: summary.working_directories.clone(),
        annotations: None,
        lifecycle: SessionLifecycle::Ready,
        creation_error: None,
        server_tools: None,
        active_clients: Vec::new(),
        chats,
        default_chat: summary.default_chat.clone(),
        config: None,
        customizations: None,
        changesets: None,
        input_needed: None,
        meta: summary.meta.clone(),
    }
}

/// A chat without any turns.
pub fn chat(resource: Uri, title: &str, status: u32, modified_at: String) -> ChatState {
    ChatState {
        resource,
        title: title.into(),
        status,
        activity: None,
        modified_at,
        changes: None,
        origin: None,
        movable: None,
        interactivity: None,
        provider: None,
        working_directories: None,
        changesets: None,
        background_work: None,
        canvases: None,
        config: None,
        turns: Vec::new(),
        turns_next_cursor: None,
        active_turn: None,
        steering_message: None,
        queued_messages: None,
        draft: None,
        meta: None,
    }
}

/// A chat as it is in the state of its session.
pub fn chat_summary(chat: &ChatState) -> ChatSummary {
    ChatSummary {
        resource: chat.resource.clone(),
        title: chat.title.clone(),
        status: chat.status,
        activity: chat.activity.clone(),
        modified_at: chat.modified_at.clone(),
        changes: None,
        origin: chat.origin.clone(),
        movable: None,
        interactivity: chat.interactivity,
        provider: None,
        working_directories: None,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn all_worktrees_of_a_repository_are_one_project() {
        let folder = tempfile::tempdir().unwrap();
        let root = files::real_path(folder.path()).unwrap();
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write("shop/src/main.rs", "");
        write("shop/.git/worktrees/fix/commondir", "../..\n");
        write("shop/.git/modules/lib/config", "");
        write("shop/lib/.git", "gitdir: ../.git/modules/lib\n");
        let own = root.join("shop/.git/worktrees/fix");
        write("trees/fix/.git", &format!("gitdir: {}\n", own.display()));
        write("bare.git/worktrees/a/commondir", "../..");
        write("trees/a/.git", "gitdir: ../../bare.git/worktrees/a");
        write("trees/broken/.git", "gitdir: ../../gone/worktrees/a");
        write("notes/today.md", "");

        for (place, project, name) in [
            ("shop", "shop", "shop"),
            ("shop/src", "shop", "shop"),
            ("trees/fix", "shop", "shop"),
            ("shop/lib", "shop/lib", "lib"),
            ("trees/a", "bare.git", "bare"),
            ("trees/broken", "trees/broken", "broken"),
        ] {
            let found = project_of(&root.join(place));
            let expected = root.join(project.replace('/', std::path::MAIN_SEPARATOR_STR));
            assert_eq!((found.folder, &*found.name), (expected, name), "{place}");
        }
        // The folder for temporary files may be in a repository.
        let alone = project_of(&root.join("notes")).folder;
        assert!(root.join("notes").starts_with(alone));
    }
}
