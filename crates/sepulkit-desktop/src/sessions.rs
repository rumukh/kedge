//! The list of sessions.
//!
//! A session keeps its place while its agent works, asks and ends. It only moves to the top when a
//! turn starts, or the list would never be still with several agents at work.
//!
//! What an agent has started is below its own session, see [`Member`]. Together, they're a family, and that moves
//! like a single session: when somebody in there starts to work after all of them were at rest. An archived one stays as
//! long as something below it is there, because nobody would see otherwise what belongs together.

use std::{
    cmp::{Ordering, Reverse},
    collections::{HashMap, HashSet},
    iter,
    sync::Arc,
};

use ahp_types::{
    common::{JsonObject, Uri},
    notifications::PartialSessionSummary,
    state::{ProjectInfo, SessionChatSummary, SessionOrigin, SessionStatus, SessionSummary},
};
use jiff::{Timestamp, Zoned};
use sepulkit_link::{
    automations::RunResult,
    extension::{self, ImportExtra, SessionExtra, Starter},
};

use crate::{
    folder::{Folder, Paths, Workplace},
    key::{HostId, SessionKey},
    mentions::Place,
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
    /// The automation that has made it, if it was one.
    pub automation: Option<Uri>,
    /// The agent that has started it, if it was one.
    pub starter: Option<Starter>,
    /// There's nothing in it but what has come of the run that it was made for.
    pub only_run: bool,
    /// What that was, if the host says it.
    pub result: Option<RunResult>,
    /// Where the agent works.
    pub folder: Option<Folder>,
    /// The one that the host has made for it, if it's a chat or was one.
    pub chat_folder: Option<Uri>,
    pub project: Project,
    /// What the agent is doing, if the host says so.
    pub activity: Option<String>,
    pub created: Timestamp,
    /// When something has happened in it.
    pub changed: Timestamp,
    /// The last time that a turn has started.
    pub started: Timestamp,
    /// The same, unless somebody else in its family was at work by then. The latest one of them decides about the
    /// place of the family.
    moved: Timestamp,
    pub chats: Vec<SessionChatSummary>,
    /// Why the host can't open it.
    pub damage: Option<String>,
    /// If another program has recorded it.
    pub import: Option<ImportExtra>,
    pub background: Background,
    /// Something in the background hasn't ended yet, also if something else has.
    pub has_running: bool,
    /// Something in the background is going to end, and the agent goes on then.
    will_go_on: bool,
    /// Another agent waits for the end of this one, and the user doesn't.
    for_agents: bool,
    /// The bits of AHP that `state` and others come from.
    status: u32,
    /// Everything that can be searched for, in lower case.
    words: String,
}

/// What goes on in a session next to its agent. What the user has to know most comes last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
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
    /// As many as the list has rows if the user only wants to see these. So several runs of an automation count
    /// once, and what's in the archive doesn't.
    pub fn of<'a>(entries: impl Iterator<Item = &'a Entry>, wish: &Wish, now: &Zoned) -> Self {
        let mut counts = Self::default();
        let mut known = HashSet::new();
        for entry in entries.filter(|entry| entry.is_listed()) {
            let all = [
                (Only::In(State::Asks), &mut counts.asks),
                (Only::In(State::Works), &mut counts.works),
                (Only::In(State::Failed), &mut counts.failed),
                (Only::In(State::New), &mut counts.new),
                (Only::WithBackground, &mut counts.background),
            ];
            for (only, count) in all.into_iter().filter(|(only, _)| only.fits(entry)) {
                let part = part(entry, entry.moved, wish.by, now);
                let runs = runs_key(entry, &part, wish);
                let is_new_row = runs.is_none_or(|runs| known.insert((only, runs)));
                *count += usize::from(is_new_row);
            }
        }
        counts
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
            automation: match summary.origin {
                Some(SessionOrigin::Automation(origin)) => Some(origin.automation),
                _ => None,
            },
            starter: None,
            only_run: false,
            result: None,
            folder: None,
            chat_folder: None,
            project: Project::default(),
            activity: summary.activity,
            created: time(&summary.created_at),
            changed,
            started: changed,
            moved: changed,
            chats: summary.chats.unwrap_or_default(),
            damage: None,
            import: None,
            background: Background::Nothing,
            has_running: false,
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
        if extra.is_chat {
            self.project = Project::default();
        }
        self.chat_folder = extra.chat_folder.clone();
        self.will_go_on = extra.will_go_on();
        self.for_agents = extra.for_agents;
        self.starter = extra.started_by;
        self.only_run = extra.only_run;
        self.result = extra.run_result;
        self.damage = extra.damaged;
        self.import = extra.import;
        self.has_running = extra.background.iter().any(|it| it.ended.is_none());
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
        let (title, project) = (&self.title, self.project.name.as_str());
        let project = if self.is_chat() { CHATS } else { project };
        let (folder, place) = (folder.unwrap_or_default(), place.unwrap_or_default());
        self.words = format!("{title}\n{project}\n{folder}\n{place}").to_lowercase();
    }

    /// What it means that it was in this state before.
    fn moment_after(&self, before: State) -> Option<Moment> {
        let moment = Moment::of(before, self.state);
        moment.filter(|moment| *moment != Moment::Done || !self.for_agents)
    }

    /// Whether it belongs to no project.
    pub fn is_chat(&self) -> bool {
        self.project.key.is_empty()
    }

    /// The name of its project, or what it is instead.
    pub fn about(&self) -> &str {
        match self.is_chat() {
            true => CHAT,
            false => &self.project.name,
        }
    }

    /// Whether an agent is at work in it, also one that waits for an answer.
    pub fn is_busy(&self) -> bool {
        matches!(self.state, State::Asks | State::Works)
    }

    /// Whether it has come to an end that the user hasn't seen yet, for better or worse.
    pub fn is_news(&self) -> bool {
        self.state == State::New || self.state == State::Failed && !self.is_read
    }

    /// Whether the user should have a look, now or when there's time.
    pub fn needs_attention(&self) -> bool {
        self.is_busy() || self.is_news()
    }

    /// An archived one is only in the list if something is going on in it.
    pub fn is_listed(&self) -> bool {
        !self.is_archived || self.is_busy()
    }

    /// Whether the session of the agent that has started it was on the same device and is gone. `known` are all that
    /// are there.
    pub fn is_lost(&self, known: &HashSet<&SessionKey>) -> bool {
        let starter = self.starter.as_ref().and_then(|it| it.session.as_ref());
        let starter = starter.map(|uri| SessionKey::new(&self.key.host, uri));
        starter.is_some_and(|starter| !known.contains(&starter))
    }

    /// What the user should know about it, even if it has no row. `None` if that can wait.
    pub fn need(&self) -> Option<State> {
        self.needs_attention().then_some(self.state)
    }

    /// Of several, the user needs the one with the lowest number first.
    pub fn rank(&self) -> u8 {
        match self.state {
            State::Asks => 0,
            State::Failed if !self.is_read => 1,
            State::New => 2,
            State::Works => 3,
            State::Failed | State::Quiet | State::Damaged => 4,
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
                    (entry.started, entry.moved) = (old.started, old.moved);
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
        let starts = entry.is_busy() && !was_busy || is_news && !entry.is_busy();
        if starts {
            entry.started = entry.changed;
        }
        entry.collect_words(self.about.place.as_deref());
        let moment = entry.moment_after(before);
        if starts && !self.works_around(session) {
            let entry = self.all.get_mut(session)?;
            entry.moved = entry.started;
        }
        moment
    }

    /// Whether anybody else in the family of this session is at work.
    fn works_around(&self, session: &str) -> bool {
        let family = self.top_of(session);
        let others = self.all.iter().filter(|(uri, _)| *uri != session);
        let mut busy = others.filter(|(_, entry)| entry.is_busy());
        busy.any(|(uri, _)| self.top_of(uri) == family)
    }

    /// The topmost session of its family.
    fn top_of<'a>(&'a self, session: &'a str) -> &'a str {
        self.all_above(session).last().unwrap_or(session)
    }

    /// How many others are above this one.
    pub fn level(&self, session: &str) -> usize {
        self.all_above(session).count()
    }

    /// The session whose agent has started this one, the one whose agent has started that, and so on.
    fn all_above<'a>(&'a self, session: &'a str) -> impl Iterator<Item = &'a str> {
        let all = iter::successors(self.above(session), |above| self.above(above));
        // Nobody can start themselves, but it's the host that says so.
        let all = all.take_while(move |above| *above != session);
        all.take(self.all.len())
    }

    fn above(&self, session: &str) -> Option<&str> {
        let starter = self.all.get(session)?.starter.as_ref()?;
        let (uri, _) = self.all.get_key_value(starter.session.as_ref()?)?;
        Some(uri)
    }

    pub fn has_below(&self, session: &str) -> bool {
        let mut starters = self.all.values().filter_map(|it| it.starter.as_ref());
        starters.any(|starter| starter.session.as_deref() == Some(session))
    }

    /// Everything that's below this session, whatever list it's in.
    pub fn below(&self, session: &str) -> Vec<&Entry> {
        let Some(top) = self.all.get(session) else {
            return Vec::new();
        };
        let mut families = Families::new(self.all.values());
        families.take_out(top).all().skip(1).collect()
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

    /// Folders for a new session, the latest first. Copilot gives each of its sessions a copy of
    /// the project or an empty folder. So for those, it's the project itself. The folder of a chat is only for that.
    pub fn folders(&self) -> Vec<Folder> {
        let entries = self.all.values();
        let mut entries: Vec<&Entry> = entries.filter(|it| !it.is_chat()).collect();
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
    /// Whether several runs of an automation are [one row](Runs).
    pub joins_runs: bool,
    /// The ones that the user has opened, by their keys. The same goes for [`Lost`].
    pub open_runs: HashSet<String>,
    /// The sessions of which the user wants to see what's below them.
    pub open: HashSet<SessionKey>,
}

impl Wish {
    /// Whether the user wants to see sessions like this one.
    pub fn fits(&self, entry: &Entry) -> bool {
        self.only.is_none_or(|only| only.fits(entry))
    }

    /// The same for the whole list, but without what they search for.
    pub fn shows(&self, entry: &Entry) -> bool {
        // Somebody who searches wants to find it, wherever it is.
        let is_searching = !self.search.trim().is_empty();
        let is_there = is_searching || self.shows_archived == entry.is_archived || entry.is_busy();
        is_there && self.fits(entry)
    }
}

/// The user doesn't want to see any others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
        /// Where a new session would work, if all of them work there.
        place: Option<(HostId, Workplace)>,
        /// The host of all these sessions, if they have the same one.
        host: Option<HostId>,
    },
    Session(Member),
    Runs(Runs),
    /// One of the [`Runs`] above it, which the user has opened.
    Run(Member),
    Lost(Lost),
    /// Shows the rest of the group with this key.
    More {
        key: String,
        /// How many rows that is.
        count: usize,
    },
    /// The next part of the list begins, and this is above it. This row and everything below is from
    /// [`Mentions`](crate::mentions::Mentions).
    Said(&'static str),
    /// The session in which somebody has said it. The next row says what it was.
    Talk(SessionKey, Arc<Place>),
    Place(SessionKey, Arc<Place>),
    /// Somebody has said it elsewhere, too.
    Missing {
        /// In so many other conversations. That's too many to show them.
        rest: usize,
        /// How many others the host still has to read.
        left: usize,
    },
}

/// A session, and where it is in its family.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub key: SessionKey,
    /// How many rows it's below: the session whose agent has started it, the one whose agent has started that, and
    /// so on.
    pub level: usize,
    /// `None` if its agent hasn't started any.
    pub below: Option<Below>,
    /// What its title begins with, and the titles of others next to it do, too. That can be all that there's room for,
    /// so the row is easier to find without it.
    pub shared: Option<Arc<str>>,
}

impl Member {
    /// One that's alone.
    pub fn new(key: SessionKey) -> Self {
        Self {
            key,
            level: 0,
            below: None,
            shared: None,
        }
    }

    /// Those below it that have no row, because the user hasn't opened it.
    pub fn hidden(&self) -> &[SessionKey] {
        let below = self.below.as_ref().filter(|below| !below.is_open);
        below.map_or(&[], |below| &below.all)
    }
}

/// The sessions that the agent of another one has started, and those that their agents have started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Below {
    /// From top to bottom, as if everything was open.
    pub all: Vec<SessionKey>,
    /// Whether they have rows below this one.
    pub is_open: bool,
}

/// Sessions that agents have started whose own ones were deleted since then. As soon as a part of the list has two of
/// them, they're together, because nobody would find them otherwise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lost {
    pub key: String,
    /// What the session was called that had started them, if it was only one.
    pub starter: Option<String>,
    /// From top to bottom, with everything that's below them.
    pub all: Vec<SessionKey>,
    pub is_open: bool,
}

/// Sessions that an automation has made for its runs, and in which the user hasn't done anything. They'd all look
/// the same. So as soon as a part of the list has two of them, they're one row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runs {
    pub key: String,
    /// The one that the user needs most. The row looks like it, and leads there.
    pub first: SessionKey,
    /// The latest comes first. What's below them isn't in here.
    pub all: Vec<SessionKey>,
    /// What's below them.
    pub below: Vec<SessionKey>,
    /// How many of them the user hasn't read yet, also of those that have failed.
    pub new: usize,
    pub background: Background,
    /// Whether each of them also has a row below this one.
    pub is_open: bool,
}

impl Row {
    /// The session that the keys lead to here. Above open runs, that's none, because each of them has a row.
    pub fn target(&self) -> Option<&SessionKey> {
        match self {
            Self::Session(Member { key, .. }) | Self::Run(Member { key, .. }) => Some(key),
            Self::Place(key, _) => Some(key),
            Self::Runs(runs) => (!runs.is_open).then_some(&runs.first),
            Self::Lost(_)
            | Self::Head { .. }
            | Self::More { .. }
            | Self::Said(_)
            | Self::Talk(..)
            | Self::Missing { .. } => None,
        }
    }

    /// The sessions that it stands for. If it's closed, that's also everything in there.
    pub fn sessions(&self) -> impl Iterator<Item = &SessionKey> {
        let (first, others): (_, [&[SessionKey]; 2]) = match self {
            Self::Session(member) | Self::Run(member) => {
                (Some(&member.key), [member.hidden(), &[]])
            }
            Self::Talk(key, _) => (Some(key), [&[], &[]]),
            Self::Runs(runs) => (None, [&runs.all, &runs.below]),
            Self::Lost(lost) => (None, [&lost.all, &[]]),
            _ => (None, [&[], &[]]),
        };
        first.into_iter().chain(others.into_iter().flatten())
    }

    /// Whether this is the row of that session, or stands for it because the user hasn't opened it.
    pub fn is_of(&self, session: &SessionKey) -> bool {
        match self {
            Self::Session(member) | Self::Run(member) => {
                member.key == *session || member.hidden().contains(session)
            }
            Self::Runs(runs) => {
                !runs.is_open && (runs.all.contains(session) || runs.below.contains(session))
            }
            Self::Lost(lost) => !lost.is_open && lost.all.contains(session),
            // The one above it is enough.
            Self::Place(..) => false,
            Self::Talk(key, _) => key == session,
            row => row.target() == Some(session),
        }
    }
}

/// The group of sessions that don't belong to a project.
const CHATS: &str = "Chats";
/// A single one of them.
pub const CHAT: &str = "Chat";

/// A project shows so many sessions at first, so that others can be seen, too.
const FEW: usize = 6;

/// The rows of the list, from top to bottom.
pub fn arrange<'a>(entries: impl Iterator<Item = &'a Entry>, wish: &Wish, now: &Zoned) -> Vec<Row> {
    let search = wish.search.to_lowercase();
    let words: Vec<&str> = search.split_whitespace().collect();
    let is_searching = !words.is_empty();
    let is_wanted =
        |entry: &Entry| wish.shows(entry) && words.iter().all(|it| entry.words.contains(it));
    let all: Vec<&Entry> = entries.collect();
    let wanted = || all.iter().copied().filter(|entry| is_wanted(entry));
    let mut rows = Vec::new();
    if is_searching {
        let mut found: Vec<&Entry> = wanted().collect();
        found.sort_by(|a, b| latest_first((a.started, &a.key), (b.started, &b.key)));
        let found = found.into_iter().map(|entry| entry.key.clone());
        rows.extend(found.map(Member::new).map(Row::Session));
        return rows;
    }
    if wish.only.is_some() {
        // It's about each of them alone.
        let alone = wanted().map(Family::alone).collect();
        let lines = join(alone, &HashSet::new(), wish, now);
        lines
            .into_iter()
            .for_each(|line| line.show(wish, &mut rows));
        return rows;
    }

    let known: HashSet<&SessionKey> = all.iter().map(|entry| &entry.key).collect();
    let lines = join(families(&all, is_wanted), &known, wish, now);
    let mut groups: Vec<Group> = Vec::new();
    let mut places: HashMap<String, usize> = HashMap::new();
    for line in lines {
        let entry = line.families[0].top();
        let key = line.part.clone();
        let group = *places.entry(key.clone()).or_insert_with(|| {
            let host = (wish.by == By::Project).then(|| entry.key.host.clone());
            let name = match (&host, entry.is_chat()) {
                (None, _) => key.clone(),
                (Some(_), true) => CHATS.to_owned(),
                (Some(_), false) => entry.project.name.clone(),
            };
            let place = match entry.is_chat() {
                true => Some(Workplace::Chat),
                false => entry.project.folder.clone().map(Workplace::Folder),
            };
            groups.push(Group {
                key,
                name,
                place: host.clone().zip(place),
                host,
                lines: Vec::new(),
            });
            groups.len() - 1
        });
        groups[group].lines.push(line);
    }
    for group in groups {
        let is_open = !wish.closed.contains(&group.key);
        let count = group.lines.len();
        rows.push(Row::Head {
            key: group.key.clone(),
            name: group.name,
            count: group.lines.iter().map(|line| line.members().count()).sum(),
            is_open,
            place: group.place,
            host: group.host,
        });
        let is_full = wish.by == By::Time || wish.full.contains(&group.key);
        // One more line says that there are more, so it should hide at least two.
        let is_full = is_full || count <= FEW + 1;
        let mut shown = 0;
        for (index, line) in group.lines.into_iter().enumerate() {
            let is_few = is_full || index < FEW;
            // What needs the user is always there, also in a closed group.
            if line.needs_attention() || is_open && is_few {
                line.show(wish, &mut rows);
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

fn latest_first(a: (Timestamp, &SessionKey), b: (Timestamp, &SessionKey)) -> Ordering {
    b.cmp(&a)
}

struct Group<'a> {
    key: String,
    name: String,
    place: Option<(HostId, Workplace)>,
    host: Option<HostId>,
    lines: Vec<Line<'a>>,
}

/// A session and everything below it, from top to bottom, each with its level. There's always one.
pub struct Family<'a>(Vec<(usize, &'a Entry)>);

/// What several titles begin with, and those that do, see [`Member::shared`].
pub type Shared<'a> = HashMap<&'a SessionKey, Arc<str>>;

impl<'a> Family<'a> {
    /// Whatever is below this one isn't in there.
    pub fn alone(entry: &'a Entry) -> Self {
        Self(vec![(0, entry)])
    }

    pub fn top(&self) -> &'a Entry {
        self.0[0].1
    }

    pub fn all(&self) -> impl Iterator<Item = &'a Entry> {
        self.0.iter().map(|(_, entry)| *entry)
    }

    /// Decides about its place in the list. The latest comes first.
    pub fn moved(&self) -> Timestamp {
        let all = self.all().map(|entry| entry.moved);
        all.max().unwrap_or_default()
    }

    /// Those that have rows, because the ones above them are `open`. The first one is on this level. `shared` is what's
    /// known about the titles so far.
    pub fn members(
        &self,
        level: usize,
        open: &HashSet<SessionKey>,
        shared: &mut Shared<'a>,
    ) -> Vec<Member> {
        let mut members = Vec::new();
        let mut rest = &self.0[..];
        while let [(at, entry), others @ ..] = rest {
            let count = others.iter().take_while(|(level, _)| level > at).count();
            let is_open = open.contains(&entry.key);
            let below = &others[..count];
            if is_open {
                let next = below.iter().filter(|(level, _)| *level == at + 1);
                shared.extend(shared_starts(next.map(|(_, entry)| *entry)));
            }
            members.push(Member {
                key: entry.key.clone(),
                level: level + at,
                below: (count > 0).then(|| Below {
                    all: below.iter().map(|(_, it)| it.key.clone()).collect(),
                    is_open,
                }),
                shared: shared.remove(&entry.key),
            });
            rest = &others[if is_open { 0 } else { count }..];
        }
        members
    }
}

/// Finds out who's below whom among those that the user wants to see. The ones above them are there, too, whatever they
/// are. The family that has moved last comes first.
pub fn families<'a>(all: &[&'a Entry], is_wanted: impl Fn(&Entry) -> bool) -> Vec<Family<'a>> {
    let known: HashMap<_, _> = all
        .iter()
        .map(|entry| ((&entry.key.host, &*entry.key.session), *entry))
        .collect();
    let mut shown: Vec<&Entry> = all.iter().copied().filter(|it| is_wanted(it)).collect();
    let mut taken: HashSet<&SessionKey> = shown.iter().map(|entry| &entry.key).collect();
    let mut next = 0;
    while let Some(entry) = shown.get(next) {
        let starter = entry.starter.as_ref().and_then(|it| it.session.as_deref());
        let above = starter.and_then(|uri| known.get(&(&entry.key.host, uri)));
        shown.extend(above.filter(|entry| taken.insert(&entry.key)));
        next += 1;
    }
    Families::new(shown.into_iter()).all()
}

/// What the titles of some of these begin with, up to the end of a word. An agent that tests something may give all of
/// them nearly the same prompt.
pub fn shared_starts<'a>(
    entries: impl Iterator<Item = &'a Entry>,
) -> impl Iterator<Item = (&'a SessionKey, Arc<str>)> {
    /// With fewer letters in common, there's enough room for what's different.
    const LEAST: usize = 16;
    let long = |title: &str| title.char_indices().nth(LEAST).map(|(end, _)| end);
    let mut alike: HashMap<&str, Vec<&Entry>> = HashMap::new();
    for entry in entries {
        if let Some(end) = long(&entry.title) {
            let start = &entry.title[..end];
            alike.entry(start).or_default().push(entry);
        }
    }
    let shared = alike.into_values().filter_map(move |alike| {
        let first = &*alike[0].title;
        let all = alike.iter().fold(first, |shared, entry| {
            let same = shared.chars().zip(entry.title.chars());
            let same = same.take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8());
            &shared[..same.sum()]
        });
        // At least the last word of each stays.
        let is_whole = |entry: &&Entry| entry.title.trim_end().len() <= all.len();
        let all = match alike.iter().any(is_whole) {
            true => all.trim_end(),
            false => all,
        };
        let (end, last) = all.char_indices().rfind(|(_, it)| it.is_whitespace())?;
        let shared = &all[..end + last.len_utf8()];
        let is_different = alike.iter().any(|entry| entry.title != first);
        let is_worth_it = is_different && long(shared).is_some();
        is_worth_it.then(|| (Arc::<str>::from(shared), alike))
    });
    shared.flat_map(|(shared, alike)| {
        let alike = alike.into_iter();
        alike.map(move |entry| (&entry.key, shared.clone()))
    })
}

struct Families<'a> {
    /// Those that are the first of their family.
    tops: Vec<&'a Entry>,
    /// By the one whose agent has started them, the newest first. They don't change places while they work, because
    /// whoever has opened a large family looks for somebody in there.
    below: HashMap<&'a SessionKey, Vec<&'a Entry>>,
}

impl<'a> Families<'a> {
    fn new(entries: impl Iterator<Item = &'a Entry>) -> Self {
        let mut entries: Vec<&Entry> = entries.collect();
        entries.sort_by(|a, b| latest_first((a.created, &a.key), (b.created, &b.key)));
        let known: HashMap<_, _> = entries
            .iter()
            .map(|entry| ((&entry.key.host, &*entry.key.session), &entry.key))
            .collect();
        let (mut tops, mut below) = (Vec::new(), HashMap::<_, Vec<_>>::new());
        for entry in &entries {
            let starter = entry.starter.as_ref().and_then(|it| it.session.as_deref());
            let above = starter.and_then(|uri| known.get(&(&entry.key.host, uri)));
            match above.filter(|above| **above != &entry.key) {
                Some(above) => below.entry(*above).or_default().push(*entry),
                None => tops.push(*entry),
            }
        }
        Self { tops, below }
    }

    /// Takes a session and everything that's still below it.
    fn take(&mut self, top: &'a Entry) -> Family<'a> {
        let mut family = Vec::new();
        let mut next = vec![(0, top)];
        while let Some((level, entry)) = next.pop() {
            family.push((level, entry));
            let below = self.below.remove(&entry.key).unwrap_or_default();
            next.extend(below.into_iter().rev().map(|it| (level + 1, it)));
        }
        Family(family)
    }

    /// The same for one that may be below another one. If a host says that two of them have started each other, it's
    /// even below itself.
    fn take_out(&mut self, top: &'a Entry) -> Family<'a> {
        let all = self.below.values_mut();
        all.for_each(|all| all.retain(|it| it.key != top.key));
        self.below.retain(|_, all| !all.is_empty());
        self.take(top)
    }

    /// The family that has moved last comes first.
    fn all(mut self) -> Vec<Family<'a>> {
        let tops = std::mem::take(&mut self.tops);
        let mut all: Vec<_> = tops.into_iter().map(|top| self.take(top)).collect();
        // Those that have started each other would be nowhere.
        while let Some(top) = self
            .below
            .values()
            .flatten()
            .min_by_key(|it| &it.key)
            .copied()
        {
            all.push(self.take_out(top));
        }
        let place = |family: &Family<'a>| (family.moved(), &family.top().key);
        all.sort_by(|a, b| latest_first(place(a), place(b)));
        all
    }
}

/// The key of the group that a session belongs to. `at` decides if it's by time.
fn part(entry: &Entry, at: Timestamp, by: By, now: &Zoned) -> String {
    match by {
        // Two hosts can have a project at the same place.
        By::Project => format!("{} {}", entry.key.host.name(), entry.project.key),
        By::Time => Period::of(at, now).name().to_owned(),
    }
}

/// The key of the row that a run of an automation shares with others in this part. `None` for all other sessions.
fn runs_key(entry: &Entry, part: &str, wish: &Wish) -> Option<String> {
    let is_joined = wish.joins_runs && entry.only_run;
    let automation = entry.automation.as_ref().filter(|_| is_joined)?;
    // Two hosts can have automations with the same name.
    Some(format!("{part} {} {automation}", entry.key.host.name()))
}

/// What's in one row of the list: a session with everything below it, or several of them that share a row.
struct Line<'a> {
    part: String,
    shares: Option<Shares>,
    /// The latest comes first, and decides about the place of the row. There's always one.
    families: Vec<Family<'a>>,
}

/// Why several sessions share a row, and the key of that one.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Shares {
    /// See [`Runs`].
    Runs(String),
    /// See [`Lost`].
    Lost(String),
}

/// The families have to be in the order of the list. `known` are all sessions, also those that aren't in there.
fn join<'a>(
    mut families: Vec<Family<'a>>,
    known: &HashSet<&SessionKey>,
    wish: &Wish,
    now: &Zoned,
) -> Vec<Line<'a>> {
    let place = |family: &Family<'a>| (family.moved(), &family.top().key);
    families.sort_by(|a, b| latest_first(place(a), place(b)));
    let mut lines: Vec<Line> = Vec::new();
    let mut shared: HashMap<Shares, usize> = HashMap::new();
    for family in families {
        let (top, next) = (family.top(), lines.len());
        let part = part(top, family.moved(), wish.by, now);
        let runs = runs_key(top, &part, wish).map(Shares::Runs);
        let is_lost = || !known.is_empty() && top.is_lost(known);
        let shares = runs.or_else(|| is_lost().then(|| Shares::Lost(format!("{part} lost"))));
        let line = shares.clone().map(|it| *shared.entry(it).or_insert(next));
        match lines.get_mut(line.unwrap_or(next)) {
            Some(line) => line.families.push(family),
            None => lines.push(Line {
                part,
                shares,
                families: vec![family],
            }),
        }
    }
    lines
}

impl<'a> Line<'a> {
    fn members(&self) -> impl Iterator<Item = &'a Entry> {
        self.families.iter().flat_map(Family::all)
    }

    fn needs_attention(&self) -> bool {
        self.members().any(Entry::needs_attention)
    }

    /// Adds its row, and those below it if the user has opened it.
    fn show(self, wish: &Wish, rows: &mut Vec<Row>) {
        let keys = |entries: &mut dyn Iterator<Item = &'a Entry>| {
            entries.map(|entry| entry.key.clone()).collect::<Vec<_>>()
        };
        let mut shared = HashMap::new();
        let (shares, [_, _, ..]) = (&self.shares, &self.families[..]) else {
            let alone = self.families.iter();
            let members = alone.flat_map(|it| it.members(0, &wish.open, &mut shared));
            return rows.extend(members.map(Row::Session));
        };
        let is_open = |key| wish.open_runs.contains(key);
        let (is_open, row): (_, fn(Member) -> Row) = match shares {
            Some(Shares::Runs(key)) => {
                let tops = || self.families.iter().map(Family::top);
                // Of several that the user needs as much, it's the latest.
                let Some(first) = tops().min_by_key(|entry| entry.rank()) else {
                    return;
                };
                let mut below = self.families.iter().flat_map(|it| it.all().skip(1));
                let background = tops().map(|entry| entry.background).max();
                rows.push(Row::Runs(Runs {
                    key: key.clone(),
                    first: first.key.clone(),
                    all: keys(&mut tops()),
                    below: keys(&mut below),
                    new: tops().filter(|entry| entry.is_news()).count(),
                    background: background.unwrap_or_default(),
                    is_open: is_open(key),
                }));
                (is_open(key), Row::Run)
            }
            Some(Shares::Lost(key)) => {
                let starters = self
                    .families
                    .iter()
                    .filter_map(|it| it.top().starter.as_ref());
                let mut titles = starters.map(|starter| starter.title.trim());
                let first = titles.next().filter(|title| !title.is_empty());
                let starter = first.filter(|first| titles.all(|title| title == *first));
                rows.push(Row::Lost(Lost {
                    key: key.clone(),
                    starter: starter.map(str::to_owned),
                    all: keys(&mut self.members()),
                    is_open: is_open(key),
                }));
                shared.extend(shared_starts(self.families.iter().map(Family::top)));
                (is_open(key), Row::Session)
            }
            None => return,
        };
        if is_open {
            let all = self.families.iter();
            let members = all.flat_map(|it| it.members(1, &wish.open, &mut shared));
            rows.extend(members.map(|member| match member.level {
                1 => row(member),
                _ => Row::Session(member),
            }));
        }
    }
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

    fn rows(sessions: &Sessions, wish: &Wish) -> Vec<String> {
        show(arrange(sessions.iter(), wish, &now()))
    }

    fn ids(keys: &[SessionKey]) -> String {
        let ids: Vec<&str> = keys.iter().map(SessionKey::id).collect();
        ids.join(" ")
    }

    /// `# name` for a head, the ID of a session, and `+3` for three more. `b (c b a)` are three runs in one row that
    /// stands for `b`. If they're open, `- c` and so on come next. `a >2` has two others below it. If that's open,
    /// it's `a v2`, and `. b` comes next. `lost (b c)` are left over from sessions that are gone.
    fn show(rows: Vec<Row>) -> Vec<String> {
        let rows = rows.into_iter();
        let below = |member: &Member| match &member.below {
            None => String::new(),
            Some(below) if below.is_open => format!(" v{}", below.all.len()),
            Some(below) => format!(" >{}", below.all.len()),
        };
        rows.map(|row| match row {
            Row::Head { name, .. } => format!("# {name}"),
            Row::Session(it) => {
                let level = ". ".repeat(it.level);
                format!("{level}{}{}", it.key.id(), below(&it))
            }
            Row::Runs(runs) => format!("{} ({})", runs.first.id(), ids(&runs.all)),
            Row::Run(it) => format!("- {}{}", it.key.id(), below(&it)),
            Row::Lost(lost) => format!("lost ({})", ids(&lost.all)),
            Row::More { count, .. } => format!("+{count}"),
            row => panic!("{row:?} doesn't come from here"),
        })
        .collect()
    }

    fn counts(sessions: &Sessions, wish: &Wish) -> Counts {
        Counts::of(sessions.iter(), wish, &now())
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
        assert_eq!(counts(&sessions, &Wish::default()).failed, 1);
        assert_eq!(sessions.change(a, change(FAILED | READ, 9)), None);
        assert_eq!(sessions.get(a).unwrap().state, State::Failed);
        assert!(!sessions.get(a).unwrap().needs_attention());
        assert_eq!(counts(&sessions, &Wish::default()), Counts::default());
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
        assert_eq!(counts(&sessions, &Wish::default()).asks, 1);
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
                Row::Session(member) => member.key.id().to_owned(),
                row => format!("{row:?}"),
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

    /// A session in the project `p` that this automation has made for a run. The user hasn't done anything there.
    fn run(id: &str, status: u32, day: u32, automation: &str) -> SessionSummary {
        let mut summary = summary(id, status, day, "p");
        let origin = json!({
            "kind": "automation", "run": format!("ahp-automation-run:/{id}"),
            "automation": format!("ahp-automation:/{automation}"),
        });
        summary.origin = serde_json::from_value(origin).unwrap();
        summary.meta = extension::to_meta(&json!({ "onlyRun": true }));
        summary
    }

    /// How the window wants the list.
    fn joined() -> Wish {
        Wish {
            joins_runs: true,
            ..Wish::default()
        }
    }

    /// The only row of runs in there.
    fn runs(sessions: &Sessions) -> Runs {
        let rows = arrange(sessions.iter(), &joined(), &now()).into_iter();
        let mut runs = rows.filter_map(|row| match row {
            Row::Runs(runs) => Some(runs),
            _ => None,
        });
        let first = runs.next().expect("there are some");
        assert_eq!(runs.next(), None);
        first
    }

    #[test]
    fn several_runs_of_an_automation_are_one_row() {
        let mut sessions = Sessions::new(HostId::here());
        let elsewhere = SessionSummary {
            project: summary("", IDLE, 1, "q").project,
            ..run("a0", IDLE, 1, "a")
        };
        sessions.replace(vec![
            elsewhere,
            run("a1", IDLE | READ, 2, "a"),
            summary("mine", IDLE | READ, 3, "p"),
            run("b1", IDLE | READ, 4, "b"),
        ]);
        let alone = ["# p", "b1", "mine", "a1", "# q", "a0"];
        assert_eq!(rows(&sessions, &joined()), alone);
        sessions.add(run("a2", IDLE | READ, 5, "a"));
        let together = ["# p", "a2 (a2 a1)", "b1", "mine", "# q", "a0"];
        assert_eq!(rows(&sessions, &joined()), together);
        // Otherwise, each has its own row.
        let each = ["# p", "a2", "b1", "mine", "a1", "# q", "a0"];
        assert_eq!(rows(&sessions, &Wish::default()), each);

        // The user goes on with one of them.
        let taken = PartialSessionSummary {
            meta: extension::to_meta(&json!({})),
            ..PartialSessionSummary::default()
        };
        sessions.change("ahp-session:/a2", taken);
        assert_eq!(rows(&sessions, &joined()), each);
        // The archive is another list, unless something is going on there.
        let archived = [(6, IDLE | READ), (7, IDLE), (8, WORKS)];
        for (day, status) in archived {
            sessions.add(run(&format!("a{day}"), status | ARCHIVED, day, "a"));
        }
        let shown = rows(&sessions, &joined());
        assert_eq!(shown[1..], ["a8 (a8 a1)", "a2", "b1", "mine", "# q", "a0"]);
        let archive = Wish {
            shows_archived: true,
            ..joined()
        };
        assert_eq!(rows(&sessions, &archive), ["# p", "a7 (a8 a7 a6)"]);
    }

    /// By time, both are in the same part of the list.
    #[test]
    fn the_same_automation_on_two_devices_is_two_rows() {
        let mut here = Sessions::new(HostId::here());
        here.replace(vec![run("h1", IDLE, 9, "a"), run("h2", IDLE, 9, "a")]);
        let mut there = Sessions::new(HostId::nobody());
        there.replace(vec![run("t1", IDLE, 9, "a"), run("t2", IDLE, 9, "a")]);
        let wish = Wish {
            by: By::Time,
            ..joined()
        };
        let both = || here.iter().chain(there.iter());
        let mut rows = show(arrange(both(), &wish, &now()));
        rows.sort();
        assert_eq!(rows, ["# Yesterday", "h2 (h2 h1)", "t2 (t2 t1)"]);
        assert_eq!(Counts::of(both(), &wish, &now()).new, 2);
    }

    #[test]
    fn a_row_of_runs_stands_for_the_one_that_the_user_needs_most() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(vec![
            run("asks", ASKS, 1, "a"),
            run("failed", FAILED, 2, "a"),
            run("new", IDLE, 3, "a"),
            run("newer", IDLE, 4, "a"),
            run("works", WORKS, 5, "a"),
            run("last", IDLE | READ, 6, "a"),
        ]);
        // Each time, the user does what it's about.
        let expected = [
            ("asks", 3),
            ("failed", 3),
            ("newer", 2),
            ("new", 1),
            ("works", 0),
            ("last", 0),
        ];
        for (id, new) in expected {
            let runs = runs(&sessions);
            assert_eq!((runs.first.id(), runs.new), (id, new));
            let done = PartialSessionSummary {
                status: Some(IDLE | READ),
                ..PartialSessionSummary::default()
            };
            sessions.change(&runs.first.session, done);
        }
        assert_eq!(runs(&sessions).all.len(), 6);
    }

    #[test]
    fn a_row_of_runs_is_where_its_latest_one_would_be() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(vec![
            run("a1", IDLE, 1, "a"),
            summary("mine", IDLE | READ, 2, "p"),
            run("a2", IDLE | READ, 3, "a"),
            summary("other", IDLE | READ, 4, "p"),
        ]);
        let order = |sessions: &Sessions| rows(sessions, &joined())[1..].join(", ");
        assert_eq!(order(&sessions), "other, a1 (a2 a1), mine");
        let mut change = |id: &str, status, day| {
            sessions.change(&format!("ahp-session:/{id}"), change(status, day));
            order(&sessions)
        };
        assert_eq!(change("other", WORKS, 5), "other, a1 (a2 a1), mine");
        // It's not the last one that begins again.
        assert_eq!(change("a1", WORKS, 6), "a1 (a1 a2), other, mine");
        assert_eq!(change("other", ASKS, 7), "a1 (a1 a2), other, mine");
        assert_eq!(change("a1", IDLE, 8), "a1 (a1 a2), other, mine");
        assert_eq!(change("mine", WORKS, 9), "mine, a1 (a1 a2), other");
        assert_eq!(change("a2", IDLE, 10), "mine, a1 (a1 a2), other");
    }

    #[test]
    fn a_count_is_the_number_of_rows_that_it_leads_to() {
        let mut sessions = Sessions::new(HostId::here());
        let with_background = |mut summary: SessionSummary| {
            let server = json!({
                "id": "1", "kind": "server", "command": "serve", "startedAt": "2026-06-01T12:00:00Z",
            });
            let meta = json!({ "onlyRun": true, "background": [server] });
            summary.meta = extension::to_meta(&meta);
            summary
        };
        sessions.replace(vec![
            run("a1", IDLE, 8, "a"),
            run("a2", IDLE, 9, "a"),
            run("a3", IDLE, 10, "a"),
            run("a4", FAILED, 10, "a"),
            run("a5", FAILED, 10, "a"),
            run("a6", FAILED | READ, 10, "a"),
            run("a7", ASKS, 10, "a"),
            with_background(run("b1", WORKS, 10, "b")),
            with_background(run("b2", IDLE | READ, 10, "b")),
            run("b3", WORKS | ARCHIVED, 10, "b"),
            run("b4", IDLE | ARCHIVED, 10, "b"),
            with_background(run("b5", IDLE | READ | ARCHIVED, 10, "b")),
            summary("mine", IDLE, 10, "p"),
        ]);
        // One of the automation, and one of the user.
        let by_project = Counts {
            asks: 1,
            works: 1,
            failed: 1,
            new: 2,
            background: 1,
        };
        assert_eq!(counts(&sessions, &joined()), by_project);
        let by_time = Wish {
            by: By::Time,
            ..joined()
        };
        // There, each day has a row of its own.
        let new = 4;
        let expected = Counts { new, ..by_project };
        assert_eq!(counts(&sessions, &by_time), expected);
        let each = counts(&sessions, &Wish::default());
        assert_eq!((each.new, each.failed, each.background), (4, 2, 2));
        for wish in [joined(), by_time, Wish::default()] {
            let counts = counts(&sessions, &wish);
            for (only, count) in [
                (Only::In(State::Asks), counts.asks),
                (Only::In(State::Works), counts.works),
                (Only::In(State::Failed), counts.failed),
                (Only::In(State::New), counts.new),
                (Only::WithBackground, counts.background),
            ] {
                let wish = Wish {
                    only: Some(only),
                    ..wish.clone()
                };
                let rows = rows(&sessions, &wish);
                assert_eq!(rows.len(), count, "{wish:?}: {rows:?}");
            }
        }
        // It only has what the user wants to see.
        let only = Only::In(State::New);
        let new = Wish {
            only: Some(only),
            ..joined()
        };
        assert_eq!(rows(&sessions, &new), ["mine", "a3 (a3 a2 a1)"]);
    }

    #[test]
    fn a_search_finds_each_run() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(vec![
            run("a1", IDLE | READ | ARCHIVED, 1, "a"),
            run("a2", IDLE | READ, 2, "a"),
            run("a3", IDLE, 3, "a"),
        ]);
        let search = Wish {
            search: "title of a".into(),
            ..joined()
        };
        assert_eq!(rows(&sessions, &search), ["a3", "a2", "a1"]);
    }

    #[test]
    fn whoever_opens_a_row_of_runs_sees_each_of_them() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(vec![
            summary("first", IDLE | READ, 1, "p"),
            run("a1", IDLE | READ, 2, "a"),
            run("a2", IDLE, 3, "a"),
            run("a3", IDLE | READ, 4, "a"),
            summary("last", IDLE | READ, 5, "p"),
        ]);
        let mut wish = joined();
        // Where the keys lead, and the row with the oldest run.
        let keys = |wish: &Wish| {
            let rows = arrange(sessions.iter(), wish, &now());
            let a1 = SessionKey::new(&HostId::here(), "ahp-session:/a1");
            let a1: Vec<usize> = (0..rows.len()).filter(|it| rows[*it].is_of(&a1)).collect();
            let targets = rows.iter().filter_map(Row::target);
            (targets.map(|it| it.id().to_owned()).collect::<Vec<_>>(), a1)
        };
        let closed = ["# p", "last", "a2 (a3 a2 a1)", "first"];
        assert_eq!(rows(&sessions, &wish), closed);
        let (targets, a1) = keys(&wish);
        assert_eq!((targets.join(" ").as_str(), a1), ("last a2 first", vec![2]));

        wish.open_runs.insert(runs(&sessions).key);
        let row = closed[2];
        let open = ["# p", "last", row, "- a3", "- a2", "- a1", "first"];
        assert_eq!(rows(&sessions, &wish), open);
        let (targets, a1) = keys(&wish);
        let expected = "last a3 a2 a1 first";
        assert_eq!((targets.join(" ").as_str(), a1), (expected, vec![5]));
        // One that's alone has nothing to open.
        sessions.remove("ahp-session:/a1");
        sessions.remove("ahp-session:/a2");
        assert_eq!(rows(&sessions, &wish), ["# p", "last", "a3", "first"]);
    }

    #[test]
    fn a_row_of_runs_is_one_of_the_few_that_a_large_project_shows() {
        let mut sessions = Sessions::new(HostId::here());
        let quiet = (2..10).map(|day| summary(&day.to_string(), IDLE | READ, day, "p"));
        let runs = (1..4).map(|id| run(&format!("a{id}"), IDLE | READ, 10, "a"));
        sessions.replace(quiet.chain(runs).collect());
        let mut wish = joined();
        let shown = rows(&sessions, &wish);
        assert_eq!(
            shown,
            ["# p", "a3 (a3 a2 a1)", "9", "8", "7", "6", "5", "+3"]
        );
        let head = &arrange(sessions.iter(), &wish, &now())[0];
        assert!(matches!(head, Row::Head { count: 11, .. }), "{head:?}");
        // With something new in one of them, it's always there.
        wish.closed.insert("here file:///p".into());
        assert_eq!(rows(&sessions, &wish), ["# p"]);
        sessions.add(run("a1", IDLE, 1, "a"));
        assert_eq!(rows(&sessions, &wish), ["# p", "a1 (a3 a2 a1)"]);
    }

    fn key(id: &str) -> SessionKey {
        SessionKey::new(&HostId::here(), &format!("ahp-session:/{id}"))
    }

    /// The agent of the session `by` has started it.
    fn started(by: &str, mut summary: SessionSummary) -> SessionSummary {
        let title = format!("Title of {by}");
        let starter = json!({ "session": format!("ahp-session:/{by}"), "title": title });
        summary.meta = extension::to_meta(&json!({ "startedBy": starter }));
        summary
    }

    /// The same, and nobody has to look at it.
    fn quiet(by: &str, id: &str, day: u32) -> SessionSummary {
        started(by, summary(id, IDLE | READ, day, "p"))
    }

    #[test]
    fn what_an_agent_has_started_is_below_its_session() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(vec![
            summary("other", IDLE | READ, 8, "p"),
            summary("a", IDLE | READ, 1, "p"),
            quiet("a", "b", 2),
            quiet("b", "b1", 3),
            quiet("b", "b2", 5),
            // This one works somewhere else.
            started("a", summary("c", IDLE | READ, 4, "q")),
        ]);
        let mut wish = Wish::default();
        assert_eq!(rows(&sessions, &wish), ["# p", "other", "a >4"]);
        let all = arrange(sessions.iter(), &wish, &now());
        assert!(matches!(all[0], Row::Head { count: 6, .. }), "{all:?}");
        let is_of = |rows: &[Row], id| rows.iter().position(|row| row.is_of(&key(id)));
        assert_eq!(is_of(&all, "b2"), Some(2), "its row stands for all of them");
        wish.open.insert(key("b"));
        assert_eq!(rows(&sessions, &wish), ["# p", "other", "a >4"]);
        // The newest comes first.
        wish.open.insert(key("a"));
        let open = ["# p", "other", "a v4", ". c", ". b v2", ". . b2", ". . b1"];
        assert_eq!(rows(&sessions, &wish), open);
        let all = arrange(sessions.iter(), &wish, &now());
        assert_eq!((is_of(&all, "a"), is_of(&all, "b2")), (Some(2), Some(5)));

        let below = sessions.below("ahp-session:/a").into_iter();
        let below: Vec<_> = below.map(|entry| entry.key.clone()).collect();
        assert_eq!(ids(&below), "c b b2 b1");
        let level = |id: &str| sessions.level(&format!("ahp-session:/{id}"));
        assert_eq!((level("a"), level("c"), level("b2")), (0, 1, 2));
        // Whoever looks for something or only wants to see some of them sees each alone.
        let search = Wish {
            search: "title of b".into(),
            ..wish.clone()
        };
        assert_eq!(rows(&sessions, &search), ["b2", "b1", "b"]);
        sessions.change("ahp-session:/b1", change(WORKS, 3));
        let only = Wish {
            only: Some(Only::In(State::Works)),
            ..wish
        };
        assert_eq!(rows(&sessions, &only), ["b1"]);
    }

    #[test]
    fn a_family_moves_like_a_single_session() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(vec![
            summary("a", IDLE | READ, 1, "p"),
            quiet("a", "b", 2),
            quiet("b", "c", 2),
            summary("mine", IDLE | READ, 3, "p"),
            summary("other", IDLE | READ, 4, "p"),
        ]);
        let order = |sessions: &Sessions| rows(sessions, &Wish::default())[1..].join(", ");
        assert_eq!(order(&sessions), "other, mine, a >2");
        let mut change = |id: &str, status, day| {
            sessions.change(&format!("ahp-session:/{id}"), change(status, day));
            order(&sessions)
        };
        assert_eq!(change("c", WORKS, 5), "a >2, other, mine");
        assert_eq!(change("other", WORKS, 6), "other, a >2, mine");
        // As long as one of them is at work, nobody else in there begins anything new.
        assert_eq!(change("a", WORKS, 7), "other, a >2, mine");
        assert_eq!(change("c", IDLE, 8), "other, a >2, mine");
        assert_eq!(change("b", WORKS, 9), "other, a >2, mine");
        assert_eq!(change("a", IDLE, 10), "other, a >2, mine");
        assert_eq!(change("b", IDLE, 11), "other, a >2, mine");
        assert_eq!(change("b", WORKS, 12), "a >2, other, mine");
    }

    #[test]
    fn what_needs_the_user_is_there_although_it_has_no_row() {
        let mut sessions = Sessions::new(HostId::here());
        let others = (2..11).map(|day| summary(&day.to_string(), IDLE | READ, day, "p"));
        let family = [summary("a", IDLE | READ, 1, "p"), quiet("a", "b", 1)];
        sessions.replace(others.chain(family).collect());
        let mut wish = Wish::default();
        let few = ["# p", "10", "9", "8", "7", "6", "5", "+4"];
        assert_eq!(rows(&sessions, &wish), few);
        sessions.change("ahp-session:/b", change(FAILED, 1));
        assert_eq!(rows(&sessions, &wish)[7..], ["a >1", "+3"]);
        wish.closed.insert("here file:///p".into());
        assert_eq!(rows(&sessions, &wish), ["# p", "a >1"]);
        assert_eq!(counts(&sessions, &wish).failed, 1);
    }

    #[test]
    fn what_deleted_sessions_have_started_is_together() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(vec![
            summary("mine", IDLE | READ, 3, "p"),
            quiet("gone", "b", 2),
            quiet("b", "c", 1),
            started("gone", summary("elsewhere", IDLE | READ, 1, "q")),
        ]);
        // One that's alone is easy to find.
        let alone = ["# p", "mine", "b >1", "# q", "elsewhere"];
        assert_eq!(rows(&sessions, &Wish::default()), alone);
        sessions.add(quiet("other", "d", 4));
        let mut wish = Wish::default();
        let together = ["# p", "lost (d b c)", "mine"];
        assert_eq!(rows(&sessions, &wish)[..3], together);
        let starter = |sessions: &Sessions| {
            let rows = arrange(sessions.iter(), &Wish::default(), &now());
            rows.into_iter().find_map(|row| match row {
                Row::Lost(lost) => Some(lost.starter),
                _ => None,
            })
        };
        assert_eq!(starter(&sessions), Some(None), "they're from two");
        let mut from_one = sessions.clone();
        from_one.add(quiet("gone", "d", 4));
        assert_eq!(starter(&from_one), Some(Some("Title of gone".into())));
        wish.open_runs.insert("here file:///p lost".into());
        let open = ["# p", "lost (d b c)", ". d", ". b >1", "mine"];
        assert_eq!(rows(&sessions, &wish)[..5], open);
        // What's in the archive isn't gone.
        for id in ["gone", "other"] {
            sessions.add(summary(id, IDLE | READ | ARCHIVED, 1, "p"));
        }
        let each = ["# p", "other >1", "mine", "gone >3"];
        assert_eq!(rows(&sessions, &wish), each);
        // Nobody knows what's on another device.
        sessions.replace(Vec::from(["e", "f"].map(|id| {
            let mut summary = summary(id, IDLE | READ, 1, "p");
            summary.meta = extension::to_meta(&json!({ "startedBy": { "title": "There" } }));
            summary
        })));
        assert_eq!(rows(&sessions, &wish), ["# p", "f", "e"]);
    }

    #[test]
    fn several_runs_have_everything_below_them() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(vec![
            run("a1", IDLE | READ, 1, "a"),
            run("a2", IDLE | READ, 2, "a"),
            quiet("a1", "b", 3),
        ]);
        let mut wish = joined();
        // It's where the latest one of them would be.
        assert_eq!(rows(&sessions, &wish), ["# p", "a1 (a1 a2)"]);
        let runs = runs(&sessions);
        assert_eq!(ids(&runs.below), "b");
        wish.open_runs.insert(runs.key);
        wish.open.insert(key("a1"));
        let open = ["# p", "a1 (a1 a2)", "- a1 v1", ". . b", "- a2"];
        assert_eq!(rows(&sessions, &wish), open);
    }

    /// That can't be, but it's a host that says so.
    #[test]
    fn nobody_is_missing_if_two_have_started_each_other() {
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(vec![
            quiet("b", "a", 1),
            quiet("c", "b", 2),
            quiet("a", "c", 3),
            quiet("self", "self", 4),
        ]);
        assert_eq!(rows(&sessions, &Wish::default()), ["# p", "self", "a >2"]);
        sessions.change("ahp-session:/a", change(WORKS, 5));
        assert_eq!(sessions.below("ahp-session:/b").len(), 2);
        assert_eq!(sessions.level("ahp-session:/b"), 2);
    }

    /// A test of something often begins with the same words as all others, and there's only room for these.
    #[test]
    fn titles_in_a_family_show_what_is_different() {
        let titles = [
            "You can listen to audio. Which instrument is it?",
            "You can listen to audio. What does she say?",
            "You can listen to audio.",
            "You can listen to music, too",
            "Write down all that you hear: bells",
            "Write down all that you hear: a voice",
            "The same once more",
            "The same once more",
            "Short: a",
            "Short: b",
        ];
        let mut sessions = Sessions::new(HostId::here());
        let all = (1..).zip(titles).map(|(day, title)| SessionSummary {
            title: title.into(),
            ..quiet("a", &day.to_string(), day)
        });
        let top = summary("a", IDLE | READ, 1, "p");
        sessions.replace([top].into_iter().chain(all).collect());
        let wish = Wish {
            open: [key("a")].into(),
            ..Wish::default()
        };
        let rows = arrange(sessions.iter(), &wish, &now()).into_iter();
        let shared = rows.filter_map(|row| match row {
            Row::Session(member) if member.level == 1 => {
                let title = &sessions.get(&member.key.session).unwrap().title;
                let shared = member.shared.as_deref().unwrap_or_default();
                Some(title.strip_prefix(shared).unwrap().to_owned())
            }
            _ => None,
        });
        let mut shown: Vec<String> = shared.collect();
        shown.reverse();
        let expected = [
            "audio. Which instrument is it?",
            "audio. What does she say?",
            "audio.",
            "music, too",
            "bells",
            "a voice",
            "The same once more",
            "The same once more",
            "Short: a",
            "Short: b",
        ];
        assert_eq!(shown, expected);
    }

    #[test]
    fn an_archived_session_stays_with_what_is_below_it() {
        let archived = |by: &str, id: &str, day| {
            let summary = summary(id, IDLE | READ | ARCHIVED, day, "p");
            if by.is_empty() {
                summary
            } else {
                started(by, summary)
            }
        };
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(vec![
            archived("", "top", 1),
            archived("top", "middle", 2),
            quiet("middle", "here", 3),
            archived("top", "away", 4),
            archived("", "alone", 5),
        ]);
        let mut wish = Wish {
            open: [key("top"), key("middle")].into(),
            ..Wish::default()
        };
        let shown = ["# p", "top v2", ". middle v1", ". . here"];
        assert_eq!(rows(&sessions, &wish), shown);
        // In the archive, it's the other way round.
        sessions.change("ahp-session:/top", change(IDLE | READ, 1));
        wish.shows_archived = true;
        let shown = ["# p", "alone", "top v2", ". away", ". middle"];
        assert_eq!(rows(&sessions, &wish), shown);
    }
}
