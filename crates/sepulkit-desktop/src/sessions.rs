//! The list of sessions.
//!
//! A session keeps its place while its agent works, asks and ends. It only moves to the top when a
//! turn starts, or the list would never be still with several agents at work.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

use ahp_types::{
    common::{JsonObject, Uri},
    notifications::PartialSessionSummary,
    state::{ProjectInfo, SessionChatSummary, SessionOrigin, SessionStatus, SessionSummary},
};
use jiff::{Timestamp, Zoned};
use sepulkit_link::extension::{self, ImportExtra, SessionExtra};

use crate::{
    folder::{Folder, Paths},
    key::{HostId, SessionKey},
    words::Period,
};

/// What the user should know about a session at a glance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    /// The agent waits for an answer.
    Asks,
    Works,
    Failed,
    /// The agent is done, and the user hasn't seen it yet.
    New,
    Quiet,
    /// The host can't open it.
    Damaged,
}

/// What sessions belong together. Those without one are only talks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Project {
    /// The same for all sessions of a project.
    pub key: String,
    pub name: String,
    pub folder: Option<Folder>,
}

/// A session in the list.
#[derive(Clone, Debug)]
pub struct Entry {
    pub key: SessionKey,
    pub title: String,
    pub state: State,
    pub is_read: bool,
    pub is_archived: bool,
    /// Whether an automation has made it, and not the user.
    pub is_automatic: bool,
    /// Where the agent works.
    pub folder: Option<Folder>,
    pub project: Project,
    /// What the agent is doing, if the host says so.
    pub activity: Option<String>,
    /// When something has happened in it.
    pub changed: Timestamp,
    /// Decides about its place in the list. The latest comes first.
    pub started: Timestamp,
    pub chats: Vec<SessionChatSummary>,
    /// Why the host can't open it.
    pub damage: Option<String>,
    /// If another program has recorded it.
    pub import: Option<ImportExtra>,
    pub background: Background,
    /// Something in the background is going to end, and the agent goes on then.
    will_go_on: bool,
    /// Another agent waits for the end of this one, and the user doesn't.
    for_agents: bool,
    /// The bits of AHP that `state` and others come from.
    status: u32,
    /// Everything that can be searched for, in lower case.
    words: String,
}

/// What goes on in a session next to its agent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Background {
    #[default]
    Nothing,
    Runs,
    /// Something has ended that should have stayed. Its agent only hears that when it works again.
    HasEnded,
}

/// Something that the user may want to know, also while looking at something else. The most urgent
/// comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Moment {
    Asks,
    Failed,
    /// The agent has come to an end.
    Done,
    /// The agent works again, or somebody has seen what there was.
    Over,
}

impl Moment {
    /// What it means if a session was in one state and is in another one now.
    fn of(before: State, after: State) -> Option<Self> {
        let was_busy = matches!(before, State::Asks | State::Works);
        match after {
            _ if before == after => None,
            State::Asks => Some(Self::Asks),
            State::Failed if was_busy => Some(Self::Failed),
            State::New | State::Quiet if was_busy => Some(Self::Done),
            _ => Some(Self::Over),
        }
    }
}

/// How many sessions need the user or do something.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub asks: usize,
    pub works: usize,
    pub failed: usize,
    pub new: usize,
    /// Those with something in the background, whatever else they do.
    pub background: usize,
}

impl Counts {
    pub fn add(&mut self, more: Self) {
        self.asks += more.asks;
        self.works += more.works;
        self.failed += more.failed;
        self.new += more.new;
        self.background += more.background;
    }
}

/// All sessions of a host.
#[derive(Clone, Debug)]
pub struct Sessions {
    about: About,
    all: HashMap<Uri, Entry>,
    /// Whether the host has sent all of them.
    pub is_complete: bool,
}

/// The host of the sessions.
#[derive(Clone, Debug)]
struct About {
    host: HostId,
    paths: Paths,
    /// What the user calls the device, unless it's this one.
    place: Option<String>,
}

impl Entry {
    fn new(about: &About, summary: SessionSummary) -> Self {
        let changed = time(&summary.modified_at);
        let mut entry = Self {
            key: SessionKey::new(&about.host, &summary.resource),
            title: summary.title,
            state: State::Quiet,
            is_read: true,
            is_archived: false,
            is_automatic: matches!(summary.origin, Some(SessionOrigin::Automation(_))),
            folder: None,
            project: Project::default(),
            activity: summary.activity,
            changed,
            started: changed,
            chats: summary.chats.unwrap_or_default(),
            damage: None,
            import: None,
            background: Background::Nothing,
            will_go_on: false,
            for_agents: false,
            status: summary.status,
            words: String::new(),
        };
        entry.set_place(summary.project, summary.working_directories, &about.paths);
        entry.set_extra(summary.meta.as_ref());
        entry.read_status();
        entry.collect_words(about.place.as_deref());
        entry
    }

    fn set_place(
        &mut self,
        project: Option<ProjectInfo>,
        folders: Option<Vec<Uri>>,
        paths: &Paths,
    ) {
        if let Some(project) = project {
            self.project = Project {
                folder: paths.folder(&project.uri),
                key: project.uri,
                name: project.display_name,
            };
        }
        if let Some(folders) = folders {
            let folder = folders.first();
            self.folder = folder.and_then(|uri| paths.folder(uri));
        }
    }

    fn set_extra(&mut self, meta: Option<&JsonObject>) {
        let extra: SessionExtra = extension::from_meta(meta).unwrap_or_default();
        self.will_go_on = extra.will_go_on();
        self.for_agents = extra.for_agents;
        self.damage = extra.damaged;
        self.import = extra.import;
        let has_ended = extra.background.iter().any(|it| it.ended.is_some());
        self.background = match extra.background.is_empty() {
            true => Background::Nothing,
            false if has_ended && !self.will_go_on => Background::HasEnded,
            false => Background::Runs,
        };
    }

    fn read_status(&mut self) {
        let status = SessionStatus(self.status);
        self.is_read = status.contains(SessionStatus::IsRead);
        self.is_archived = status.contains(SessionStatus::IsArchived);
        self.state = if self.damage.is_some() {
            State::Damaged
        } else if status.contains(SessionStatus::InputNeeded) {
            State::Asks
        } else if status.contains(SessionStatus::InProgress) || self.will_go_on {
            State::Works
        } else if status.contains(SessionStatus::Error) {
            State::Failed
        } else if !self.is_read {
            State::New
        } else {
            State::Quiet
        };
    }

    fn collect_words(&mut self, place: Option<&str>) {
        let folder = self.folder.as_ref().map(Folder::as_str);
        let (title, project) = (&self.title, &self.project.name);
        let (folder, place) = (folder.unwrap_or_default(), place.unwrap_or_default());
        self.words = format!("{title}\n{project}\n{folder}\n{place}").to_lowercase();
    }

    /// What it means that it was in this state before.
    fn moment_after(&self, before: State) -> Option<Moment> {
        let moment = Moment::of(before, self.state);
        moment.filter(|moment| *moment != Moment::Done || !self.for_agents)
    }

    /// Whether an agent is at work in it, also one that waits for an answer.
    pub fn is_busy(&self) -> bool {
        matches!(self.state, State::Asks | State::Works)
    }

    /// Whether the user should have a look, now or when there's time.
    pub fn needs_attention(&self) -> bool {
        match self.state {
            State::Asks | State::Works | State::New => true,
            State::Failed => !self.is_read,
            State::Quiet | State::Damaged => false,
        }
    }
}

fn time(text: &str) -> Timestamp {
    text.parse().unwrap_or(Timestamp::UNIX_EPOCH)
}

impl Sessions {
    pub fn new(host: HostId) -> Self {
        Self {
            about: About {
                host,
                paths: Paths::here(),
                place: None,
            },
            all: HashMap::new(),
            is_complete: false,
        }
    }

    /// Counts for sessions that come from now on.
    pub fn set_paths(&mut self, paths: &Paths) {
        self.about.paths = paths.clone();
    }

    /// What the user calls the device. They can look for that, too.
    pub fn set_place(&mut self, place: &str) {
        self.about.place = Some(place.to_owned());
        for entry in self.all.values_mut() {
            entry.collect_words(Some(place));
        }
    }

    pub fn get(&self, session: &str) -> Option<&Entry> {
        self.all.get(session)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Entry> {
        self.all.values()
    }

    /// Whether the user has already worked with one, and not only another program.
    pub fn has_own(&self) -> bool {
        let mut imports = self.all.values().map(|entry| &entry.import);
        imports.any(|import| import.as_ref().is_none_or(|import| import.continued))
    }

    /// Takes the whole list. Sessions that are known already keep their places. Returns what has
    /// happened while there was no connection.
    pub fn replace(&mut self, summaries: Vec<SessionSummary>) -> Vec<(Uri, Moment)> {
        // Before that, it's only what the app remembers from the last time.
        let was_known = self.is_complete;
        let mut old = std::mem::take(&mut self.all);
        let mut moments = Vec::new();
        for summary in summaries {
            let mut entry = Entry::new(&self.about, summary);
            if let Some(old) = old.remove(&entry.key.session) {
                if old.changed <= entry.changed && !(entry.is_busy() && !old.is_busy()) {
                    entry.started = old.started;
                }
                let moment = entry.moment_after(old.state).filter(|_| was_known);
                moments.extend(moment.map(|moment| (entry.key.session.clone(), moment)));
            }
            self.all.insert(entry.key.session.clone(), entry);
        }
        self.is_complete = true;
        moments
    }

    /// Takes what was there the last time, until the host says what's there now.
    pub fn remember(&mut self, summaries: Vec<SessionSummary>) {
        if !self.is_complete {
            summaries.into_iter().for_each(|summary| self.add(summary));
        }
    }

    pub fn add(&mut self, summary: SessionSummary) {
        let entry = Entry::new(&self.about, summary);
        self.all.insert(entry.key.session.clone(), entry);
    }

    pub fn remove(&mut self, session: &str) -> bool {
        self.all.remove(session).is_some()
    }

    pub fn change(&mut self, session: &str, changes: PartialSessionSummary) -> Option<Moment> {
        let entry = self.all.get_mut(session)?;
        let (before, was_busy) = (entry.state, entry.is_busy());
        if let Some(title) = changes.title {
            entry.title = title;
        }
        if let Some(activity) = changes.activity {
            entry.activity = Some(activity).filter(|it| !it.is_empty());
        }
        if let Some(chats) = changes.chats {
            entry.chats = chats;
        }
        entry.set_place(
            changes.project,
            changes.working_directories,
            &self.about.paths,
        );
        if changes.meta.is_some() {
            entry.set_extra(changes.meta.as_ref());
        }
        let last = entry.changed;
        if let Some(changed) = changes.modified_at {
            entry.changed = time(&changed);
        }
        entry.status = changes.status.unwrap_or(entry.status);
        entry.read_status();
        // Another program may have gone on with it. Nobody says when it starts a turn.
        let is_from_elsewhere = entry.import.as_ref().is_some_and(|it| !it.continued);
        let is_news = is_from_elsewhere && entry.changed > last;
        if entry.is_busy() && !was_busy || is_news && !entry.is_busy() {
            entry.started = entry.changed;
        }
        entry.collect_words(self.about.place.as_deref());
        entry.moment_after(before)
    }

    /// The user has seen it. The host gets to know that, too, but its answer takes a moment.
    pub fn mark_read(&mut self, session: &str) -> Option<Moment> {
        let status = self.get(session)?.status | SessionStatus::IsRead.bits();
        let changes = PartialSessionSummary {
            status: Some(status),
            ..PartialSessionSummary::default()
        };
        self.change(session, changes)
    }

    /// Archived sessions only count if something is going on in them.
    pub fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        for entry in self.all.values() {
            counts.background += usize::from(entry.background != Background::Nothing);
            let counter = match entry.state {
                State::Asks => &mut counts.asks,
                State::Works => &mut counts.works,
                State::Failed if !entry.is_archived && !entry.is_read => &mut counts.failed,
                State::New if !entry.is_archived => &mut counts.new,
                _ => continue,
            };
            *counter += 1;
        }
        counts
    }

    /// Folders for a new session, the latest first. Copilot gives each of its sessions a copy of
    /// the project or an empty folder. So for those, it's the project itself.
    pub fn folders(&self) -> Vec<Folder> {
        let mut entries: Vec<&Entry> = self.all.values().collect();
        entries.sort_by_key(|entry| Reverse(entry.started));
        let mut seen = HashSet::new();
        let folders = entries.into_iter().filter_map(|entry| match &entry.import {
            Some(_) => entry.project.folder.clone(),
            None => entry.folder.clone(),
        });
        folders
            .filter(|folder| seen.insert(folder.clone()))
            .collect()
    }
}

/// How the user wants to see the list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wish {
    pub search: String,
    pub only: Option<Only>,
    pub by: By,
    pub shows_archived: bool,
    /// The groups that the user has closed, by their keys.
    pub closed: HashSet<String>,
    /// The groups of which the user wants to see everything.
    pub full: HashSet<String>,
}

/// The user doesn't want to see any others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Only {
    In(State),
    WithBackground,
}

impl Only {
    fn fits(self, entry: &Entry) -> bool {
        match self {
            Self::In(State::Failed) => entry.state == State::Failed && !entry.is_read,
            Self::In(state) => entry.state == state,
            Self::WithBackground => entry.background != Background::Nothing,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum By {
    Time,
    /// Also stands for anything that only a newer version knows.
    #[default]
    #[serde(other)]
    Project,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Head {
        key: String,
        name: String,
        /// How many sessions it has, also those that aren't shown.
        count: usize,
        is_open: bool,
        /// For a project: where a new session would work.
        folder: Option<(HostId, Folder)>,
        /// The host of all these sessions, if they have the same one.
        host: Option<HostId>,
    },
    Session(SessionKey),
    /// Shows the rest of the group with this key.
    More {
        key: String,
        count: usize,
    },
}

/// The group of sessions that don't belong to a project.
const CHATS: &str = "Chats";

/// A project shows so many sessions at first, so that others can be seen, too.
const FEW: usize = 6;

/// The rows of the list, from top to bottom.
pub fn arrange<'a>(entries: impl Iterator<Item = &'a Entry>, wish: &Wish, now: &Zoned) -> Vec<Row> {
    let search = wish.search.to_lowercase();
    let words: Vec<&str> = search.split_whitespace().collect();
    let is_searching = !words.is_empty();
    let is_wanted = |entry: &&Entry| {
        // Somebody who searches wants to find it, wherever it is.
        let is_there = is_searching || wish.shows_archived == entry.is_archived || entry.is_busy();
        let fits = wish.only.is_none_or(|only| only.fits(entry));
        is_there && fits && words.iter().all(|word| entry.words.contains(word))
    };
    let mut entries: Vec<&Entry> = entries.filter(is_wanted).collect();
    entries.sort_by(|a, b| {
        let order = b.started.cmp(&a.started);
        order.then_with(|| b.key.cmp(&a.key))
    });
    let session = |entry: &Entry| Row::Session(entry.key.clone());
    if is_searching || wish.only.is_some() {
        return entries.into_iter().map(session).collect();
    }

    let mut groups: Vec<Group> = Vec::new();
    let mut known: HashMap<String, usize> = HashMap::new();
    for entry in entries {
        let (key, name, host) = match wish.by {
            By::Project => {
                let (project, host) = (&entry.project, &entry.key.host);
                // Two hosts can have a project at the same place.
                let key = format!("{} {}", host.name(), project.key);
                let name = match project.key.is_empty() {
                    true => CHATS.to_owned(),
                    false => project.name.clone(),
                };
                (key, name, Some(host.clone()))
            }
            By::Time => {
                let name = Period::of(entry.started, now).name();
                (name.to_owned(), name.to_owned(), None)
            }
        };
        let group = *known.entry(key.clone()).or_insert_with(|| {
            let folder = host.clone().zip(entry.project.folder.clone());
            groups.push(Group {
                key,
                name,
                folder,
                host,
                entries: Vec::new(),
            });
            groups.len() - 1
        });
        groups[group].entries.push(entry);
    }
    let mut rows = Vec::new();
    for group in groups {
        let is_open = !wish.closed.contains(&group.key);
        let count = group.entries.len();
        rows.push(Row::Head {
            key: group.key.clone(),
            name: group.name,
            count,
            is_open,
            folder: group.folder,
            host: group.host,
        });
        let is_full = wish.by == By::Time || wish.full.contains(&group.key);
        // One more line says that there are more, so it should hide at least two.
        let is_full = is_full || count <= FEW + 1;
        let mut shown = 0;
        for (index, entry) in group.entries.into_iter().enumerate() {
            let is_few = is_full || index < FEW;
            // What needs the user is always there, also in a closed group.
            if entry.needs_attention() || is_open && is_few {
                rows.push(session(entry));
                shown += 1;
            }
        }
        if is_open && shown < count {
            let (key, count) = (group.key, count - shown);
            rows.push(Row::More { key, count });
        }
    }
    rows
}

struct Group<'a> {
    key: String,
    name: String,
    folder: Option<(HostId, Folder)>,
    host: Option<HostId>,
    entries: Vec<&'a Entry>,
}

#[cfg(test)]
mod tests {
    use sepulkit_link::files;
    use serde_json::{Value, json};

    use super::*;

    const IDLE: u32 = 1;
    const WORKS: u32 = 8;
    const ASKS: u32 = 24;
    const FAILED: u32 = 2;
    const READ: u32 = 32;
    const ARCHIVED: u32 = 64;

    fn summary(id: &str, status: u32, day: u32, project: &str) -> SessionSummary {
        let at = format!("2026-06-{day:02}T12:00:00Z");
        serde_json::from_value(json!({
            "resource": format!("ahp-session:/{id}"),
            "title": format!("Title of {id}"),
            "status": status,
            "provider": "sepulkit",
            "createdAt": at,
            "modifiedAt": at,
            "project": { "uri": format!("file:///{project}"), "displayName": project },
        }))
        .unwrap()
    }

    fn change(status: u32, day: u32) -> PartialSessionSummary {
        PartialSessionSummary {
            status: Some(status),
            modified_at: Some(format!("2026-06-{day:02}T12:00:00Z")),
            ..PartialSessionSummary::default()
        }
    }

    fn now() -> Zoned {
        "2026-06-10T15:00:00+00:00[UTC]".parse().unwrap()
    }

    #[test]
    fn a_new_session_starts_in_a_project_and_not_in_a_copy_of_it() {
        let folder = |name: &str| std::env::temp_dir().join(name);
        let session = |id: &str, day: u32, project: Option<&str>, place: &str, meta: &Value| {
            let mut summary = summary(id, IDLE, day, "");
            summary.project = project.map(|project| ProjectInfo {
                uri: files::uri(&folder(project)),
                display_name: project.into(),
            });
            summary.working_directories = Some(vec![files::uri(&folder(place))]);
            summary.meta = meta.as_object().cloned();
            summary
        };
        let own = json!({});
        let copilot =
            json!({ "sepulkit": { "import": { "from": "copilot", "client": "desktop" } } });
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(vec![
            session("a", 1, Some("site"), "site", &own),
            session("b", 2, Some("app"), "copy-of-app", &copilot),
            session("c", 3, None, "a-chat", &copilot),
            session("d", 4, Some("app"), "app", &own),
            session("e", 5, Some("app"), "another-copy", &copilot),
        ]);
        let folder = |name: &str| Folder::from_path(&folder(name));
        assert_eq!(sessions.folders(), [folder("app"), folder("site")]);
    }

    /// `# name` for a head, the ID of a session, and `+3` for three more.
    fn rows(sessions: &Sessions, wish: &Wish) -> Vec<String> {
        let rows = arrange(sessions.iter(), wish, &now()).into_iter();
        rows.map(|row| match row {
            Row::Head { name, .. } => format!("# {name}"),
            Row::Session(key) => key.id().to_owned(),
            Row::More { count, .. } => format!("+{count}"),
        })
        .collect()
    }

    fn by_time() -> Wish {
        Wish {
            by: By::Time,
            ..Wish::default()
        }
    }

    #[test]
    fn a_session_moves_up_when_a_turn_starts_and_then_stays() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(vec![
            summary("a", IDLE | READ, 9, "p"),
            summary("b", IDLE | READ, 8, "p"),
        ]);
        let order = |sessions: &Sessions| rows(sessions, &Wish::default())[1..].join(" ");
        assert_eq!(order(&sessions), "a b");
        let b = "ahp-session:/b";
        assert_eq!(sessions.change(b, change(WORKS, 10)), Some(Moment::Over));
        assert_eq!(order(&sessions), "b a");
        // While b goes on, a starts. The end of b changes nothing about their order.
        sessions.change("ahp-session:/a", change(WORKS, 11));
        assert_eq!(sessions.change(b, change(ASKS, 12)), Some(Moment::Asks));
        assert_eq!(sessions.change(b, change(WORKS, 13)), Some(Moment::Over));
        assert_eq!(sessions.change(b, change(IDLE, 14)), Some(Moment::Done));
        assert_eq!(order(&sessions), "a b");
        assert_eq!(sessions.get(b).unwrap().state, State::New);
        // The user looks at it, and a moment later the host has heard of that.
        assert_eq!(sessions.mark_read(b), Some(Moment::Over));
        assert_eq!(sessions.get(b).unwrap().state, State::Quiet);
        assert_eq!(sessions.change(b, change(IDLE | READ, 14)), None);
        // Neither does a new connection.
        sessions.replace(vec![
            summary("a", WORKS, 14, "p"),
            summary("b", IDLE | READ, 15, "p"),
        ]);
        assert_eq!(order(&sessions), "a b");
        assert_eq!(sessions.change("ahp-session:/x", change(IDLE, 1)), None);
    }

    /// But the user should hear of it if that one asks something or couldn't go on.
    #[test]
    fn nobody_hears_that_an_agent_is_done_if_only_another_one_waits_for_it() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.add(summary("a", IDLE | READ, 9, "p"));
        let mut change = |status, meta: Value| {
            let changes = PartialSessionSummary {
                meta: meta.as_object().cloned(),
                ..change(status, 9)
            };
            let moment = sessions.change("ahp-session:/a", changes);
            (moment, sessions.get("ahp-session:/a").unwrap().state)
        };
        let for_agents = json!({ "sepulkit": { "forAgents": true } });
        change(WORKS, for_agents);
        assert_eq!(change(ASKS, Value::Null).0, Some(Moment::Asks));
        change(WORKS, Value::Null);
        // It's still new in the list.
        assert_eq!(change(IDLE, Value::Null), (None, State::New));
        change(WORKS, Value::Null);
        assert_eq!(change(FAILED, Value::Null).0, Some(Moment::Failed));
        change(WORKS, json!({}));
        assert_eq!(change(IDLE, Value::Null).0, Some(Moment::Done));
    }

    #[test]
    fn a_failure_is_urgent_until_somebody_has_seen_it() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.add(summary("a", WORKS, 9, "p"));
        let a = "ahp-session:/a";
        assert_eq!(sessions.change(a, change(FAILED, 9)), Some(Moment::Failed));
        assert!(sessions.get(a).unwrap().needs_attention());
        assert_eq!(sessions.counts().failed, 1);
        assert_eq!(sessions.change(a, change(FAILED | READ, 9)), None);
        assert_eq!(sessions.get(a).unwrap().state, State::Failed);
        assert!(!sessions.get(a).unwrap().needs_attention());
        assert_eq!(sessions.counts(), Counts::default());
    }

    #[test]
    fn groups_follow_their_latest_session() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(vec![
            summary("a1", IDLE | READ, 2, "a"),
            summary("b1", IDLE | READ, 10, "b"),
            summary("a2", IDLE | READ, 9, "a"),
            summary("old", IDLE | READ | ARCHIVED, 10, "a"),
        ]);
        let shown = rows(&sessions, &Wish::default());
        assert_eq!(shown, ["# b", "b1", "# a", "a2", "a1"]);
        let shown = rows(&sessions, &by_time());
        assert_eq!(
            shown,
            ["# Today", "b1", "# Yesterday", "a2", "# Last 30 days", "a1"]
        );
        let archived = Wish {
            shows_archived: true,
            ..Wish::default()
        };
        assert_eq!(rows(&sessions, &archived), ["# a", "old"]);
    }

    #[test]
    fn talks_without_a_project_are_together() {
        let talk = |id: &str, day| {
            let mut summary = summary(id, IDLE | READ, day, "");
            summary.project = None;
            summary
        };
        let mut sessions = Sessions::new(HostId::here());
        let work = summary("work", IDLE | READ, 2, "p");
        sessions.replace(vec![talk("a", 1), work, talk("b", 3)]);
        assert_eq!(
            rows(&sessions, &Wish::default()),
            ["# Chats", "b", "a", "# p", "work"]
        );
    }

    #[test]
    fn a_large_project_hides_what_nobody_needs() {
        let mut sessions = Sessions::new(HostId::here());
        let quiet = (1..10).map(|day| summary(&day.to_string(), IDLE | READ, day, "p"));
        sessions.replace(quiet.collect());
        let mut wish = Wish::default();
        assert_eq!(
            rows(&sessions, &wish),
            ["# p", "9", "8", "7", "6", "5", "4", "+3"]
        );
        // This one is far down, but has something new.
        sessions.change("ahp-session:/2", change(IDLE, 2));
        assert_eq!(rows(&sessions, &wish)[7..], ["2", "+2"]);
        wish.full.insert("here file:///p".into());
        assert_eq!(rows(&sessions, &wish).len(), 10);
        wish.closed.insert("here file:///p".into());
        assert_eq!(rows(&sessions, &wish), ["# p", "2"]);
    }

    #[test]
    fn a_search_finds_everything() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(vec![
            summary("Fix", IDLE | READ, 1, "Größe"),
            summary("Other", IDLE | READ | ARCHIVED, 2, "größe"),
            summary("Third", ASKS, 3, "p"),
        ]);
        let find = |search: &str| {
            let wish = Wish {
                search: search.into(),
                ..Wish::default()
            };
            rows(&sessions, &wish)
        };
        assert_eq!(find("GRÖSSE"), [""; 0]);
        assert_eq!(find("GRÖßE"), ["Other", "Fix"]);
        assert_eq!(find(" fix größe "), ["Fix"]);
        assert_eq!(find("of").len(), 3);
        let only = Wish {
            only: Some(Only::In(State::Asks)),
            ..Wish::default()
        };
        assert_eq!(rows(&sessions, &only), ["Third"]);
        assert_eq!(sessions.counts().asks, 1);
    }

    #[test]
    fn a_session_can_get_another_folder() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.add(summary("a", IDLE | READ, 1, "old"));
        let folder = std::env::temp_dir();
        let project = json!({ "uri": files::uri(&folder), "displayName": "new" });
        let change = PartialSessionSummary {
            project: serde_json::from_value(project).unwrap(),
            working_directories: Some(vec![files::uri(&folder)]),
            ..PartialSessionSummary::default()
        };
        sessions.change("ahp-session:/a", change);
        let entry = sessions.get("ahp-session:/a").unwrap();
        assert_eq!(entry.folder, Some(Folder::from_path(&folder)));
        assert_eq!(entry.project.name, "new");
        // It can be found by it, too.
        assert_eq!(
            rows(
                &sessions,
                &Wish {
                    search: "new".into(),
                    ..Wish::default()
                }
            ),
            ["a"]
        );
    }

    #[test]
    fn the_same_project_on_two_devices_isnt_one() {
        let mut here = Sessions::new(HostId::here());
        here.replace(vec![summary("a", IDLE | READ, 2, "p")]);
        let mut there = Sessions::new(HostId::nobody());
        there.set_place("Server");
        there.replace(vec![
            summary("b", IDLE | READ, 1, "p"),
            summary("c", IDLE | READ, 3, "p"),
        ]);
        let rows = |wish: &Wish| {
            let entries = here.iter().chain(there.iter());
            let rows = arrange(entries, wish, &now()).into_iter();
            let rows = rows.map(|row| match row {
                Row::Head { name, host, .. } => match host.is_some_and(|it| it.is_here()) {
                    true => format!("# {name} here"),
                    false => format!("# {name}"),
                },
                Row::Session(key) => key.id().to_owned(),
                Row::More { .. } => "more".into(),
            });
            rows.collect::<Vec<_>>()
        };
        assert_eq!(
            rows(&Wish::default()),
            ["# p", "c", "b", "# p here", "a"],
            "each has its own group"
        );
        let search = Wish {
            search: "server".into(),
            ..Wish::default()
        };
        assert_eq!(rows(&search), ["c", "b"], "it can be found by the device");
        there.set_place("Attic");
        let entries: Vec<_> = arrange(there.iter(), &search, &now());
        assert_eq!(entries, []);
    }

    #[test]
    fn what_was_there_the_last_time_only_counts_until_the_host_answers() {
        let mut sessions = Sessions::new(HostId::nobody());
        sessions.remember(vec![
            summary("a", WORKS, 1, "p"),
            summary("b", IDLE | READ, 1, "p"),
        ]);
        assert!(!sessions.is_complete);
        assert_eq!(rows(&sessions, &Wish::default()), ["# p", "b", "a"]);
        // It's no news that the agent isn't at work any more. That was days ago.
        let moments = sessions.replace(vec![summary("a", IDLE, 2, "p")]);
        assert_eq!(moments, []);
        assert_eq!(rows(&sessions, &Wish::default()), ["# p", "a"]);
        sessions.remember(vec![summary("b", IDLE, 1, "p")]);
        assert_eq!(rows(&sessions, &Wish::default()), ["# p", "a"]);
        sessions.change("ahp-session:/a", change(WORKS, 3));
        // After a break of the connection, it is.
        let moments = sessions.replace(vec![summary("a", ASKS, 4, "p")]);
        assert_eq!(moments, [("ahp-session:/a".to_owned(), Moment::Asks)]);
    }

    #[test]
    fn a_session_moves_up_when_another_program_goes_on_with_it() {
        let imported = |id: &str, is_continued: bool| {
            let mut summary = summary(id, IDLE | READ, 1, "p");
            let import = json!({ "from": "copilot", "client": "cli", "continued": is_continued });
            summary.meta = extension::to_meta(&json!({ "import": import }));
            summary
        };
        let mut sessions = Sessions::new(HostId::here());
        let ours = summary("ours", IDLE | READ, 5, "p");
        sessions.replace(vec![ours, imported("a", false), imported("b", true)]);
        let change = |day| change(IDLE | READ, day);
        assert_eq!(sessions.change("ahp-session:/a", change(6)), None);
        // In these, Sepulkit would have said that a turn starts.
        sessions.change("ahp-session:/b", change(7));
        assert_eq!(rows(&sessions, &Wish::default())[1..], ["a", "ours", "b"]);
    }

    #[test]
    fn a_damaged_session_says_so() {
        let mut damaged = summary("a", FAILED, 1, "p");
        damaged.meta = extension::to_meta(&json!({ "damaged": "The file is broken." }));
        let mut sessions = Sessions::new(HostId::here());
        sessions.add(damaged);
        let entry = sessions.get("ahp-session:/a").unwrap();
        assert_eq!(entry.state, State::Damaged);
        assert_eq!(entry.damage.as_deref(), Some("The file is broken."));
    }
}
