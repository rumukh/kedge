//! What's known about a host and its sessions. Everything that the window shows comes from here.
//!
//! It only follows what the host says, with AHP's own rules. So it's the same as in the host, and
//! nothing in here has to be saved.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    mem,
    time::{Duration, Instant},
};

use ahp::reducers::{apply_action_to_automation, apply_action_to_chat, apply_action_to_session};
use ahp_types::{
    actions::StateAction,
    common::{JsonObject, Uri},
    state::{
        AutomationEntry, AutomationRunLifecycle, AutomationRunSummary, AutomationState,
        ChatInteractivity, ChatState, ChatSummary, ChildCustomization, Customization,
        CustomizationLoadState, DirectoryCustomization, ModelSelection, ResponsePart,
        SessionModelInfo, SessionState, SessionSummary, ToolCallState,
    },
};
use jiff::Timestamp;
use sepulkit_link::{
    automations::AUTOMATIONS,
    client::NOT_WELCOME,
    devices::{DEVICES, DevicesState, Rights},
    extension::{
        self, CONTEXT_TIER, Cost, DEFAULT_CONTEXT, HostState, ModelSource, SessionExtra,
        THINKING_LEVEL, Welcome,
    },
    memory,
    remote::known,
    sources::{COPILOT, source_of},
};
use sepulkit_transcript::document::Document;

use crate::{
    folder::{Folder, Paths},
    key::{HostId, SessionKey},
    link::{Connection, Link, Update},
    sessions::{Moment, Sessions},
    update::{Progress, Step},
};

/// A host that was restarted is back within this time, and so is a connection that breaks. Nobody
/// has to know.
pub const PATIENCE: Duration = Duration::from_secs(2);

/// So much can happen while a connection is broken. More notifications at once would only annoy.
const MOST_MOMENTS: usize = 3;

/// So many runs are remembered of automations that are gone.
const MOST_LAST_RUNS: usize = 20;

/// Another device with a host.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// What the user calls it.
    pub name: String,
    /// What the user may do there from here.
    pub rights: Rights,
    /// When it was there for the last time.
    pub seen: Option<Timestamp>,
    /// If the user has forgotten it, there can still be drafts for its sessions.
    pub is_paired: bool,
    /// Where it was the last time.
    pub address: Option<String>,
}

impl Device {
    /// One that isn't in the list, so nobody knows what it's called.
    pub fn unknown() -> Self {
        Self {
            name: "another device".into(),
            rights: Rights::ViewOnly,
            seen: None,
            is_paired: false,
            address: None,
        }
    }
}

impl From<&known::Device> for Device {
    fn from(device: &known::Device) -> Self {
        let seen = device.last_seen;
        Self {
            name: device.name.clone(),
            rights: device.rights,
            seen: seen.and_then(|seen| seen.try_into().ok()),
            is_paired: true,
            address: device.addresses.first().map(ToString::to_string),
        }
    }
}

pub struct Host {
    pub id: HostId,
    pub link: Link,
    /// `None` for the host on this computer.
    pub device: Option<Device>,
    pub paths: Paths,
    pub connection: Connection,
    /// Since when it's like that.
    pub since: Instant,
    pub about: Option<HostState>,
    /// The folders that the user trusted there the last time, as long as nothing newer is known.
    trusted: Vec<String>,
    /// The same for whether it had chats.
    had_chats: bool,
    /// Since when it has been waiting for its agents, to change to another version of Sepulkit.
    pub waiting: Option<Instant>,
    /// How far it is on the way to the latest release.
    pub update: Progress,
    pub models: Vec<SessionModelInfo>,
    /// See [`Self::take_found`].
    found: Vec<SessionModelInfo>,
    /// The devices that get in there, as long as somebody wants to know that.
    pub guests: Option<DevicesState>,
    /// The prompts there that start by themselves. `None` until it says something about them.
    pub automations: Option<AutomationState>,
    /// It's a version that doesn't know what an automation is.
    pub lacks_automations: bool,
    /// The last runs of automations that aren't in the list any more. What runs a single time leaves it at
    /// once when it's done, and only then comes the notification about that.
    pub last_runs: VecDeque<AutomationRunSummary>,
    pub sessions: Sessions,
    /// See [`Self::said_in`].
    said: HashMap<Uri, Said>,
    /// Those that the user has seen, as long as the host doesn't know that.
    seen: HashSet<Uri>,
    /// The states of sessions that somebody looks at.
    open: HashMap<Uri, SessionState>,
    chats: HashMap<Uri, ChatState>,
    /// How chats look that were just opened, until somebody [takes](Self::take_document) it.
    documents: HashMap<Uri, Document>,
    /// Why the host can't show a session or a chat at the moment.
    trouble: HashMap<Uri, String>,
}

/// What the user has said about "Allow all" in one session, as the list has it, or what they want to say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Said {
    /// `None` if what they've said about all sessions counts there.
    pub allows_all: Option<bool>,
    /// See [`SessionExtra::for_all_runs`].
    pub for_all_runs: bool,
}

impl From<Option<&JsonObject>> for Said {
    fn from(meta: Option<&JsonObject>) -> Self {
        let extra: SessionExtra = extension::from_meta(meta).unwrap_or_default();
        Self {
            allows_all: extra.allows_all,
            for_all_runs: extra.for_all_runs,
        }
    }
}

/// What's different after an update.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    Connection,
    /// What the user calls the device, or what they may do there.
    Device,
    /// Who's signed in, which folders are trusted, and the like.
    About,
    Models,
    /// Which devices get in there.
    Guests,
    Automations,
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
            device: None,
            paths: Paths::here(),
            connection: Connection::Starting,
            since: Instant::now(),
            about: None,
            trusted: Vec::new(),
            had_chats: false,
            waiting: None,
            update: Progress::default(),
            models: Vec::new(),
            found: Vec::new(),
            guests: None,
            automations: None,
            lacks_automations: false,
            last_runs: VecDeque::new(),
            said: HashMap::new(),
            seen: HashSet::new(),
            open: HashMap::new(),
            chats: HashMap::new(),
            documents: HashMap::new(),
            trouble: HashMap::new(),
        }
    }

    /// One on another device.
    pub fn there(id: HostId, link: Link, device: Device) -> Self {
        let mut host = Self::new(id, link);
        host.set_device(device);
        host
    }

    /// Whether anything is different.
    pub fn set_device(&mut self, mut device: Device) -> bool {
        if let Some(known) = &self.device {
            // The list of devices only says what was true the last time.
            device.seen = device.seen.max(known.seen);
            if self.is_connected() {
                device.rights = known.rights;
            }
        }
        self.sessions.set_place(&device.name);
        let device = Some(device);
        let is_new = self.device != device;
        self.device = device;
        is_new
    }

    /// What the user calls the device. `None` for this computer.
    ///
    /// Whatever can be done with a host has to say this, so that nobody does it on the wrong one.
    pub fn place(&self) -> Option<&str> {
        self.device.as_ref().map(|device| device.name.as_str())
    }

    /// The same for a sentence: ` on server`, or nothing for this computer.
    pub fn on(&self) -> String {
        let place = self.place().map(|place| format!(" on {place}"));
        place.unwrap_or_default()
    }

    /// Whether the user may do more there than to watch.
    pub fn can_change(&self) -> bool {
        let device = self.device.as_ref();
        device.is_none_or(|device| device.is_paired && device.rights == Rights::Full)
    }

    /// What the user has to know if they can't write anything there.
    pub fn only_watched(&self) -> Option<String> {
        let device = self.device.as_ref().filter(|_| !self.can_change())?;
        Some(match device.is_paired {
            true => format!("From here, you can only watch what's on {}.", device.name),
            false => "This session is on a device that isn't paired with this one any more.".into(),
        })
    }

    /// Whether the other device doesn't let this one in. Then only pairing the two again helps.
    pub fn is_locked_out(&self) -> bool {
        matches!(&self.connection, Connection::NoHost(why) if why == NOT_WELCOME)
    }

    /// Why nothing can be changed there at the moment. It would only happen when the device is back,
    /// and nobody would expect it then.
    pub fn refusal(&self, now: Instant) -> Option<String> {
        let place = self.place()?;
        match self.is_there(now) {
            true => self.only_watched(),
            false if self.is_locked_out() => Some(format!("{place} doesn't let you in.")),
            false => Some(format!("{place} isn't there at the moment.")),
        }
    }

    /// Whether what's known about its sessions is true at the moment. The host on this computer is
    /// back before anybody would notice, or [`connection`](Self::connection) says what's wrong.
    pub fn is_there(&self, now: Instant) -> bool {
        let is_short = now.saturating_duration_since(self.since) < PATIENCE;
        self.device.is_none()
            || match self.connection {
                Connection::Connected { .. } => true,
                Connection::Starting | Connection::Lost { .. } => is_short,
                Connection::NoHost(_) => false,
            }
    }

    fn welcome(&mut self, welcome: &Welcome) -> Vec<News> {
        let Some(device) = &mut self.device else {
            return Vec::new();
        };
        let is_new = device.rights != welcome.rights;
        device.rights = welcome.rights;
        device.seen = Some(Timestamp::now());
        if let Some(paths) = Paths::of(welcome) {
            self.set_paths(paths);
        }
        is_new.then_some(News::Device).into_iter().collect()
    }

    fn set_paths(&mut self, paths: Paths) {
        self.sessions.set_paths(&paths);
        self.paths = paths;
    }

    /// The list also says that, see [`Self::said_in`].
    fn learn_what_was_said(&mut self, update: &Update) {
        let said = |it: &SessionSummary| (it.resource.clone(), it.meta.as_ref().into());
        match update {
            Update::Remembered { sessions, .. } if !self.sessions.is_complete => {
                self.said.extend(sessions.iter().map(said));
            }
            Update::Sessions(all) => self.said = all.iter().map(said).collect(),
            Update::SessionAdded(summary) => self.said.extend([said(summary)]),
            Update::SessionChanged { session, changes } if changes.meta.is_some() => {
                let said = changes.meta.as_ref().into();
                self.said.insert(session.clone(), said);
            }
            Update::SessionRemoved(session) => drop(self.said.remove(session)),
            _ => {}
        }
    }

    pub fn take(&mut self, update: Update) -> Vec<News> {
        self.learn_what_was_said(&update);
        match update {
            Update::Remembered {
                paths,
                sessions,
                trusted,
                has_chats,
            } => {
                if let Some(paths) = paths {
                    self.set_paths(paths);
                }
                self.trusted = trusted;
                self.had_chats = has_chats;
                self.sessions.remember(sessions);
                vec![News::List]
            }
            Update::Welcome(welcome) => self.welcome(&welcome),
            Update::Connection(connection) => {
                if self.connection == connection {
                    return Vec::new();
                }
                if let (Connection::Lost { since }, Some(device)) = (&connection, &mut self.device)
                {
                    device.seen = Some(*since);
                }
                // It has been away since then, whatever comes after it.
                if self.is_connected() || matches!(connection, Connection::Connected { .. }) {
                    self.since = Instant::now();
                }
                self.connection = connection;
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
                // It's over, however it has ended.
                if change.is_none() && matches!(self.update.step, Step::Coming(_)) {
                    self.update = Progress::default();
                }
                self.about = Some(*about);
                vec![News::About]
            }
            Update::Guests(guests) => {
                self.guests = Some(*guests);
                vec![News::Guests]
            }
            Update::Automations(automations) => {
                self.automations = Some(*automations);
                self.lacks_automations = false;
                vec![News::Automations]
            }
            Update::Sessions(summaries) => {
                let seen = self.only_seen_here();
                let mut moments = self.sessions.replace(summaries);
                for (session, changed) in seen {
                    let entry = self.sessions.get(&session);
                    if entry.is_some_and(|entry| entry.changed == changed) {
                        self.sessions.mark_read(&session);
                    }
                }
                moments.sort_by_key(|(_, moment)| *moment);
                moments.truncate(MOST_MOMENTS);
                let moments = moments
                    .into_iter()
                    .map(|(session, moment)| News::Moment(session, moment));
                [News::List].into_iter().chain(moments).collect()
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
            // These belong to others, see `Hosts::take`.
            Update::Extensions(_) | Update::Arrived(_) => Vec::new(),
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

    /// For the host, these are still new. So they would be new here, too, after each break of the
    /// connection.
    fn only_seen_here(&self) -> Vec<(Uri, Timestamp)> {
        let seen = self.seen.iter();
        let seen = seen.filter_map(|session| self.sessions.get(session));
        seen.filter(|entry| entry.is_read)
            .map(|entry| (entry.key.session.clone(), entry.changed))
            .collect()
    }

    /// The user has seen this session. The host has to hear that, too, see [`Self::take_seen`].
    pub fn mark_read(&mut self, session: &str) -> Vec<News> {
        self.keep_seen(session.to_owned());
        let moment = self.sessions.mark_read(session);
        in_the_list(session.to_owned(), moment)
    }

    /// The host doesn't know yet that the user has seen this session.
    pub fn keep_seen(&mut self, session: Uri) {
        self.seen.insert(session);
    }

    /// What the host has to hear about what the user has seen. As long as they may only watch there,
    /// that has to wait.
    pub fn take_seen(&mut self) -> Vec<Uri> {
        if !self.can_change() {
            return Vec::new();
        }
        let mut seen: Vec<Uri> = mem::take(&mut self.seen).into_iter().collect();
        // Something may have happened in the others since then.
        let is_seen = |session: &Uri| self.sessions.get(session).is_some_and(|it| it.is_read);
        seen.retain(is_seen);
        seen
    }

    fn change(&mut self, channel: &str, action: &StateAction) -> Vec<News> {
        if let Some(chat) = self.chats.get_mut(channel) {
            apply_action_to_chat(chat, action);
            return vec![News::Chat(channel.to_owned())];
        }
        if let Some(automations) = self.automations.as_mut().filter(|_| channel == AUTOMATIONS) {
            if let StateAction::AutomationRemoved(gone) = action {
                let mut all = automations.entries.iter_mut();
                let gone = all.find(|entry| entry.resource == gone.resource);
                // Nobody would hear of the end of one that's still at work. The one before that would only look
                // like the last one.
                let last = gone.and_then(|it| it.runs.drain(..).next());
                self.last_runs.extend(last.filter(has_ended));
                while self.last_runs.len() > MOST_LAST_RUNS {
                    self.last_runs.pop_front();
                }
            }
            apply_action_to_automation(automations, action);
            return vec![News::Automations];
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
        if channel == DEVICES {
            // The user may only watch there from now on.
            self.guests = None;
            return vec![News::Guests];
        }
        if channel == AUTOMATIONS {
            // It has changed to an older version.
            return self.lack_automations();
        }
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

    pub fn automation(&self, automation: &str) -> Option<&AutomationEntry> {
        let mut all = self.automations.iter().flat_map(|it| &it.entries);
        all.find(|entry| entry.resource == automation)
    }

    /// It's a version that doesn't know what an automation is.
    pub fn lack_automations(&mut self) -> Vec<News> {
        self.automations = None;
        self.lacks_automations = true;
        vec![News::Automations]
    }

    /// Nobody looks at this session or this chat any more.
    pub fn close(&mut self, channel: &str) {
        self.link.unsubscribe(channel);
        self.trouble.remove(channel);
        if channel == DEVICES {
            self.guests = None;
        }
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
    pub fn trusts(&self, folder: &Folder) -> bool {
        let about = self.about.as_ref();
        let trusted = about.map_or(&self.trusted, |about| &about.trusted_folders);
        let mut trusted = trusted.iter().map(Folder::new);
        trusted.any(|trusted| self.paths.is_in(folder, &trusted))
    }

    /// Whether commands are locked in there if the user doesn't trust the folder.
    pub fn locks_strangers(&self) -> bool {
        let about = self.about.as_ref();
        about.is_some_and(|about| about.locks_strangers)
    }

    /// Whether nothing asks in the sessions there, unless one of them says something else.
    pub fn allows_all(&self) -> bool {
        self.allows_all_in(&SessionExtra::default())
    }

    pub fn allows_all_in(&self, session: &SessionExtra) -> bool {
        let about = self.about.as_ref();
        about.is_some_and(|about| about.allows_all_in(session))
    }

    /// What the user has said about that in this session, also if nobody has it open. If somebody has, the list
    /// of all sessions may still be on its way.
    pub fn said_in(&self, session: &str) -> Said {
        let open = self.session(session).map(|it| it.meta.as_ref().into());
        let said = open.or_else(|| self.said.get(session).copied());
        said.unwrap_or_default()
    }

    /// Whether a session can go without a folder there. `None` if nobody knows that yet.
    pub fn has_chats(&self) -> Option<bool> {
        // On this computer, both are from the same version. Another one may have gone back to an older version, but
        // whoever creates one there makes sure of that.
        let is_certain = (self.id.is_here() || self.had_chats).then_some(true);
        let about = self.about.as_ref();
        about.map(|about| about.has_chats).or(is_certain)
    }

    /// Why there can't be a chat without a folder there, or not yet.
    pub fn chat_obstacle(&self) -> Option<String> {
        let place = self.place().unwrap_or("the host");
        match self.has_chats() {
            Some(true) => None,
            Some(false) => Some(too_old_for_chats(&self.on())),
            None => Some(format!(
                "Wait until {place} is there. It knows whether it can do that without a folder."
            )),
        }
    }

    /// Whether the user can choose that there. An older host doesn't know it yet.
    pub fn can_allow_all(&self) -> bool {
        let about = self.about.as_ref();
        self.can_change() && about.is_some_and(|about| about.allows_all.is_some())
    }

    // Models.

    pub fn model(&self, id: &str) -> Option<&SessionModelInfo> {
        let mut all = self.models.iter().chain(&self.found);
        all.find(|model| model.id == id)
    }

    /// The user has taken this one from a search. Before a session has it, it isn't in the list.
    pub fn take_found(&mut self, model: SessionModelInfo) {
        if self.model(&model.id).is_none() {
            self.found.push(model);
        }
    }

    /// What people call a model. If that isn't enough to know where it's from, it says so.
    pub fn name_of(&self, model: &SessionModelInfo) -> String {
        let source = self.source_of(&model.id);
        match source.filter(|_| self.has_several_sources()) {
            Some(source) => format!("{} · {}", model.name, source.name),
            None => model.name.clone(),
        }
    }

    /// The source that a model is from, by its ID. `None` if that's GitHub Copilot.
    pub fn source_of(&self, model: &str) -> Option<&ModelSource> {
        source_of(&self.about.as_ref()?.sources, model)
    }

    /// Whether somebody has to know where a model is from, because there can be two with the same name.
    pub fn has_several_sources(&self) -> bool {
        let mut sources = self.models.iter().map(|model| self.source_of(&model.id));
        let first = sources.next();
        first.is_some_and(|first| sources.any(|source| source != first))
    }

    /// What a conversation calls each model, by its ID.
    pub fn model_names(&self) -> impl Iterator<Item = (String, String)> {
        let models = self.models.iter();
        models.map(|model| (model.id.clone(), self.name_of(model)))
    }

    /// So many models aren't in the list, because their source has too many. Only a search finds them.
    pub fn unlisted(&self) -> usize {
        let sources = self.about.iter().flat_map(|about| &about.sources);
        let unlisted = sources.map(|source| {
            let models = self.models.iter();
            let listed = models.filter(|model| self.source_of(&model.id) == Some(source));
            (source.models as usize).saturating_sub(listed.count())
        });
        unlisted.sum()
    }

    /// What the user should know before a conversation goes on with another model, if that's from `to`. It may go to
    /// somebody else, and whoever gets it has to read all of it. `new_level` is what
    /// [that](SessionExtra::cost_of_new_level) costs with the model that it has now.
    pub fn about_moving(
        &self,
        from: &str,
        to: Option<&ModelSource>,
        new_level: Option<&Cost>,
    ) -> Option<String> {
        let name = |source: Option<&ModelSource>| {
            source.map_or_else(|| COPILOT.to_owned(), |source| source.name.clone())
        };
        let has_to_read = new_level.is_some_and(is_worth_a_word);
        match (name(self.source_of(from)) != name(to), has_to_read) {
            (true, true) => Some(format!(
                "This conversation would go to {}, which reads all of it first.",
                name(to)
            )),
            (true, false) => Some(format!("This conversation would go to {}.", name(to))),
            // Nobody should think that this is free.
            (false, true) => Some("This model would have to read everything first, too.".into()),
            (false, false) => None,
        }
    }

    /// The model that a session uses next, or the one for new sessions.
    pub fn chosen(&self, session: Option<&str>) -> Option<ModelSelection> {
        match session {
            Some(session) => extra(self.session(session)?).model,
            None => self.about.as_ref()?.model.clone(),
        }
    }
}

/// `on` says where, such as ` on server`.
pub fn too_old_for_chats(on: &str) -> String {
    format!(
        "Sepulkit{on} is too old for a chat without a folder. Update it first, or choose a folder."
    )
}

fn has_ended(run: &AutomationRunSummary) -> bool {
    use AutomationRunLifecycle::{Pending, Running};
    !matches!(run.lifecycle, Pending(_) | Running(_))
}

/// Taking a long chat apart takes a while, and the window shouldn't wait for that.
fn drop_elsewhere<T: Send + 'static>(old: Option<T>) {
    if let Some(old) = old {
        memory::free(old);
    }
}

fn in_the_list(session: Uri, moment: Option<Moment>) -> Vec<News> {
    let moment = moment.map(|moment| News::Moment(session, moment));
    [News::List].into_iter().chain(moment).collect()
}

/// What Sepulkit says about a session, besides what AHP has.
pub fn extra(session: &SessionState) -> SessionExtra {
    extension::from_meta(session.meta.as_ref()).unwrap_or_default()
}

/// Less than a hundredth of a credit isn't.
fn is_worth_a_word(price: &Cost) -> bool {
    price.nanos >= 10_000_000
}

/// What it costs if the model of a session thinks harder or less hard from now on.
pub fn about_new_level(session: &SessionExtra) -> Option<String> {
    let price = session.cost_of_new_level.as_ref();
    let price = price.filter(|price| is_worth_a_word(price))?.words();
    Some(format!(
        "Another level costs about {price}, because the model reads everything again."
    ))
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

/// A model, where it's from, how hard it thinks, and whether it may take long conversations, in words.
pub fn describe(choice: &ModelSelection, host: &Host) -> String {
    let model = host.model(&choice.id);
    let name = model.map_or_else(|| choice.id.clone(), |model| host.name_of(model));
    let contexts = model.map(contexts).unwrap_or_default();
    let context = context(choice, &contexts);
    // Only one that may cost more is worth a word.
    let context = context.filter(|context| context.tier != DEFAULT_CONTEXT);
    let context = context.map(|context| context.label.to_lowercase());
    let words = [Some(name), level(choice).map(str::to_owned), context];
    words.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// Whether the agent waits until the user allows something.
pub fn is_asking(chat: &ChatState) -> bool {
    asked(chat).is_some()
}

/// The ID of the call that waits for that.
pub fn asked(chat: &ChatState) -> Option<&str> {
    let parts = chat
        .active_turn
        .iter()
        .flat_map(|turn| &turn.response_parts);
    parts.rev().find_map(|part| {
        let ResponsePart::ToolCall(part) = part else {
            return None;
        };
        match &part.tool_call {
            ToolCallState::PendingConfirmation(call) => Some(&*call.tool_call_id),
            _ => None,
        }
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
    use ahp_types::{actions::ActionEnvelope, notifications::PartialSessionSummary};
    use serde_json::{Value, json};

    use super::*;

    const SESSION: &str = "ahp-session:/1";
    const CHAT: &str = "ahp-chat:/1";

    fn host() -> Host {
        Host::new(HostId::here(), Link::to_nowhere())
    }

    fn device(rights: Rights) -> Device {
        Device {
            name: "server".into(),
            rights,
            seen: None,
            is_paired: true,
            address: None,
        }
    }

    fn there(rights: Rights) -> Host {
        Host::there(HostId::nobody(), Link::to_nowhere(), device(rights))
    }

    fn welcome(rights: &str) -> Update {
        let welcome = json!({
            "instance": "018f0000-0000-7000-8000-000000000000", "version": "1", "process": 1,
            "rights": rights, "home": "file:///home/me", "pathStyle": "posix",
        });
        Update::Welcome(serde_json::from_value(welcome).unwrap())
    }

    fn connected() -> Update {
        Update::Connection(Connection::Connected { restarted: false })
    }

    fn summary(id: &str, status: u32, minute: u32) -> SessionSummary {
        let at = format!("2026-06-10T12:{minute:02}:00Z");
        serde_json::from_value(json!({
            "resource": format!("ahp-session:/{id}"), "title": id, "status": status,
            "provider": "sepulkit", "createdAt": at, "modifiedAt": at,
            "workingDirectories": ["file:///home/me/site"],
        }))
        .unwrap()
    }

    fn session() -> Update {
        let state = json!({
            "provider": "sepulkit",
            "title": "Fix it",
            "status": 1,
            "lifecycle": "ready",
            "activeClients": [],
            "chats": [{ "resource": CHAT, "title": "Chat", "status": 1,
                        "modifiedAt": "2026-06-10T12:00:00Z" }],
            "_meta": { "sepulkit": {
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

    /// Two companies can have the same model.
    #[test]
    fn a_model_has_the_name_of_its_source_only_if_there_are_several() {
        let models = |ids: &[&str]| {
            let models = ids
                .iter()
                .map(|id| json!({ "id": id, "provider": "sepulkit", "name": "Opus" }));
            Update::Models(serde_json::from_value(models.collect()).unwrap())
        };
        let about = |sources: Value| {
            let about = json!({
                "instance": "018f0000-0000-7000-8000-000000000000", "version": "1", "process": 1,
                "signIn": { "state": "unknown" }, "trustedFolders": [], "sources": sources,
            });
            Update::About(serde_json::from_value(about).unwrap())
        };
        let names = |host: &Host| {
            let mut names: Vec<_> = host.model_names().map(|(_, name)| name).collect();
            names.sort();
            names
        };
        let mut host = host();
        host.take(models(&["opus"]));
        assert_eq!((names(&host), host.unlisted()), (vec!["Opus".into()], 0));

        let one = json!({ "id": "one", "name": "One", "models": 1 });
        let many = json!({ "id": "many", "name": "Many", "models": 300 });
        host.take(about(json!([one, many])));
        host.take(models(&["one/opus"]));
        assert_eq!((names(&host), host.unlisted()), (vec!["Opus".into()], 300));

        host.take(models(&["opus", "one/opus", "many/opus", "many/haiku"]));
        let expected = ["Opus", "Opus · Many", "Opus · Many", "Opus · One"];
        assert_eq!(names(&host), expected);
        assert_eq!(host.unlisted(), 298);
        let choice = extension::select_model("one/opus", Some("high"));
        assert_eq!(describe(&choice, &host), "Opus · One · high");

        // Nobody but a search has shown this one.
        let choice = extension::select_model("many/rare", None);
        assert_eq!(describe(&choice, &host), "many/rare");
        let Update::Models(rare) = models(&["many/rare"]) else {
            unreachable!()
        };
        rare.into_iter().for_each(|rare| host.take_found(rare));
        assert_eq!(describe(&choice, &host), "Opus · Many");
        assert_eq!(names(&host).len(), 4);
    }

    #[test]
    fn a_device_says_what_the_user_may_do_and_where_they_are() {
        let mut host = there(Rights::ViewOnly);
        assert_eq!(host.on(), " on server");
        assert!(!host.can_change());
        assert_eq!(host.take(welcome("full")), [News::Device]);
        host.take(connected());
        assert!(host.can_change());
        let folder = Folder::new("/home/me/site");
        assert_eq!(host.paths.show(&folder), "~/site");
        let now = Instant::now();
        assert_eq!(host.refusal(now), None);
        // The list only knows what was right at the last connection.
        assert!(!host.set_device(device(Rights::ViewOnly)));
        assert!(host.can_change());

        let since: Timestamp = "2026-06-10T12:00:00Z".parse().unwrap();
        host.take(Update::Connection(Connection::Lost { since }));
        assert_eq!(host.refusal(now), None, "it may be back in a moment");
        let later = Instant::now() + PATIENCE;
        let refusal = host.refusal(later).unwrap();
        assert_eq!(refusal, "server isn't there at the moment.");
        assert_eq!(host.device.as_ref().unwrap().seen, Some(since));

        host.take(welcome("viewOnly"));
        host.take(connected());
        assert_eq!(host.refusal(later), host.only_watched());
        host.set_device(Device {
            is_paired: false,
            ..device(Rights::Full)
        });
        assert!(!host.can_change());
        assert_eq!(self::host().on(), "");
        assert_eq!(self::host().refusal(later), None);
    }

    #[test]
    fn trust_from_the_last_time_counts_until_the_device_is_there() {
        let mut host = there(Rights::Full);
        host.take(welcome("full"));
        let site = Folder::new("/srv/site/blog");
        assert!(!host.trusts(&site));
        host.take(Update::Remembered {
            paths: None,
            sessions: Vec::new(),
            trusted: vec!["/srv/site".into()],
            has_chats: true,
        });
        assert!(host.trusts(&site));
        assert_eq!(host.has_chats(), Some(true));
        let about = json!({
            "instance": "018f0000-0000-7000-8000-000000000000", "version": "1", "process": 1,
            "signIn": { "state": "unknown" }, "trustedFolders": [],
        });
        host.take(Update::About(serde_json::from_value(about).unwrap()));
        assert!(!host.trusts(&site), "the user has taken it back there");
        assert_eq!(host.has_chats(), Some(false), "it says so itself");
    }

    #[test]
    fn a_host_says_which_automations_it_has_unless_it_is_too_old() {
        let entry = |id: &str, title: &str| {
            json!({
                "resource": id, "runs": [], "operations": [],
                "createdAt": "2026-06-10T12:00:00Z", "modifiedAt": "2026-06-10T12:00:00Z",
                "definition": {
                    "title": title, "enabled": true, "triggers": [], "session": {},
                    "message": { "text": "Look", "origin": { "kind": "automation" } },
                },
            })
        };
        let set = |id: &str, title: &str| {
            let action = json!({ "type": "automation/set", "automation": entry(id, title) });
            changed(AUTOMATIONS, action)
        };
        let mut host = there(Rights::Full);
        assert_eq!(host.take(set("a", "Too early")), []);
        let all = json!({ "entries": [entry("a", "News")] });
        let news = host.take(Update::Automations(serde_json::from_value(all).unwrap()));
        assert_eq!(news, [News::Automations]);
        assert_eq!(host.take(set("b", "Backups")), [News::Automations]);
        assert_eq!(host.take(set("a", "Issues")), [News::Automations]);
        let title = |host: &Host, id: &str| Some(host.automation(id)?.definition.title.clone());
        assert_eq!(title(&host, "a").as_deref(), Some("Issues"));
        assert_eq!(title(&host, "b").as_deref(), Some("Backups"));
        let removed = json!({ "type": "automation/removed", "resource": "a" });
        host.take(changed(AUTOMATIONS, removed));
        assert_eq!(title(&host, "a"), None);

        // It goes back to an older version.
        assert!(!host.lacks_automations);
        assert_eq!(
            host.take(Update::Gone(AUTOMATIONS.into())),
            [News::Automations]
        );
        assert!(host.lacks_automations && host.automations.is_none());
    }

    #[test]
    fn whoever_only_watches_sees_what_is_new_once() {
        const IDLE: u32 = 1;
        const NOTHING: [Uri; 0] = [];
        let is_read = |host: &Host| host.sessions.get(SESSION).unwrap().is_read;
        let list = |time| Update::Sessions(vec![summary("1", IDLE, time)]);
        let mut host = there(Rights::ViewOnly);
        host.take(list(1));
        host.mark_read(SESSION);
        assert_eq!(host.take_seen(), NOTHING);
        host.take(list(1));
        assert!(is_read(&host), "the host doesn't know it yet");
        host.take(list(2));
        assert!(!is_read(&host), "something has happened in it");

        host.take(welcome("full"));
        assert_eq!(host.take_seen(), NOTHING, "nobody has seen that");
        host.mark_read(SESSION);
        host.take(welcome("viewOnly"));
        host.take(list(2));
        assert_eq!((is_read(&host), host.take_seen()), (true, Vec::new()));
        // Now the host hears it, and from then on, it has the last word.
        host.take(welcome("full"));
        assert_eq!(host.take_seen(), [SESSION]);
        assert_eq!(host.take_seen(), NOTHING);
        host.take(list(2));
        assert!(!is_read(&host));
    }

    /// An automation goes by what the user has said in another session, and nobody has to have that open.
    #[test]
    fn the_list_says_where_everything_is_allowed() {
        let meta = |own: Value| {
            let meta: JsonObject = serde_json::from_value(json!({ "sepulkit": own })).unwrap();
            Some(meta)
        };
        let with = |id: &str, own: Value| SessionSummary {
            meta: meta(own),
            ..summary(id, 1, 1)
        };
        let change = |meta: Option<JsonObject>| Update::SessionChanged {
            session: SESSION.into(),
            changes: Box::new(PartialSessionSummary {
                title: Some("New".into()),
                meta,
                ..PartialSessionSummary::default()
            }),
        };
        let said = |host: &Host| host.said_in(SESSION).allows_all;
        let mut host = there(Rights::Full);
        host.take(Update::Remembered {
            paths: None,
            sessions: vec![with("1", json!({ "allowsAll": true }))],
            trusted: Vec::new(),
            has_chats: false,
        });
        assert_eq!(said(&host), Some(true));
        host.take(change(None));
        assert_eq!(said(&host), Some(true), "that's about something else");
        host.take(change(meta(json!({}))));
        assert_eq!(said(&host), None);
        let run = json!({ "allowsAll": false, "forAllRuns": true });
        host.take(change(meta(run)));
        let expected = Said {
            allows_all: Some(false),
            for_all_runs: true,
        };
        assert_eq!(host.said_in(SESSION), expected);
        // Somebody has come here from a notification, and the list is still on its way.
        let mut early = there(Rights::Full);
        early.take(session());
        let run = json!({
            "type": "session/metaChanged",
            "_meta": { "sepulkit": { "allowsAll": false, "forAllRuns": true } },
        });
        early.take(changed(SESSION, run));
        assert_eq!(early.said_in(SESSION), expected);
        // It was deleted while there was no connection.
        host.take(Update::Sessions(vec![summary("2", 1, 1)]));
        assert_eq!(host.said_in(SESSION), Said::default());
        let added = with("1", json!({ "allowsAll": true }));
        host.take(Update::SessionAdded(added.into()));
        assert_eq!(said(&host), Some(true));
        host.take(Update::SessionRemoved(SESSION.into()));
        assert_eq!(said(&host), None);
    }

    #[test]
    fn a_long_break_brings_only_a_few_notifications() {
        let (works, idle, asks, failed) = (8, 1, 24, 2);
        let mut host = there(Rights::Full);
        let all = |status: [u32; 5]| {
            let status = status.into_iter().enumerate();
            let all = status.map(|(id, status)| summary(&id.to_string(), status, 1));
            Update::Sessions(all.collect())
        };
        host.take(all([works; 5]));
        let news = host.take(all([idle, idle, failed, idle, asks]));
        let moments: Vec<Moment> = news
            .iter()
            .filter_map(|news| match news {
                News::Moment(_, moment) => Some(*moment),
                _ => None,
            })
            .collect();
        assert_eq!(moments, [Moment::Asks, Moment::Failed, Moment::Done]);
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
