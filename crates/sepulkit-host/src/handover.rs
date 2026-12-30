//! Changing Sepulkit to another version while it runs, as far as the host has a part in it.
//!
//! A supervisor makes the change, see `sepulkit_supervisor::machine`. The host tells it what agents and
//! users want. When it's time, all agents stop at the end of what they're doing, so that nothing is
//! lost when this host ends. The agent that wants the new version starts nothing new from the
//! beginning. It goes on in the new version, or here if there's no change after all, and gets a note
//! that says how it went.
//!
//! Nobody waits for commands that can go on in the next host, see [`heir`](crate::heir).
//!
//! What the next host has to know is in `host.json`. How a change has ended is something that every
//! host hears from the supervisor again.

use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use sepulkit_core::{
    agent::{Delivery, Failure, FailureKind, Prompt, TurnEnd},
    id::{ExecutionId, GrantId, PromptId, SessionId},
    message::{Author, Part, UserMessage},
};
use sepulkit_link::versions::{
    ChangeEnd, ChangeVersion, ChangeWanted, Decision, RunningCommand, RunningVersion,
    VersionChange, Waiting,
};
use sepulkit_supervisor::{
    link::Link,
    message::{Order, Phase, ToHost},
    state::{self, Outcome, Request, Version},
    version::Versions,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::{
    sync::Notify,
    task::spawn_blocking,
    time::{sleep, timeout},
};
use uuid::Uuid;

use crate::{
    heir,
    host::Host,
    hub::ConnectionId,
    names::{self, Channel},
    rpc::Fault,
    session::Job,
    settings::Memory,
};

/// How long commands get at most, if nobody answers. It doubles each time.
const LONGEST_PATIENCE: Duration = Duration::from_secs(30 * 60);

/// How often to look what's still running.
const ROUND: Duration = Duration::from_millis(100);

/// So many wishes are remembered.
const MOST_WISHES: usize = 10;

/// In milliseconds. The supervisor may not know a wish any more that's older than this. Then nobody
/// should wait for it, or be surprised by it.
const LONGEST_WISH: u64 = 24 * 60 * 60 * 1000;

/// Somebody wants another version. It's kept for a while after the change, because the trouble of a
/// new version may only come later.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wish {
    pub request: Request,
    /// The session whose agent wants it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// The right of the device that wants it, if it's another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<GrantId>,
    /// The user had a window, so the new version has to show one, too.
    #[serde(default)]
    pub had_window: bool,
    /// The turn of the agent that has failed in the new version, maybe because of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_turn: Option<PromptId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<WishEnd>,
    /// In milliseconds since 1970.
    pub at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WishEnd {
    Fulfilled,
    Failed,
    /// It was fine at first.
    FailedLater,
    /// Something that only a newer version knows.
    #[serde(other)]
    Other,
}

pub struct Handover {
    /// `None` if nobody looks after this host.
    link: Option<Link>,
    versions: Versions,
    own: Version,
    /// How long commands may go on before the user is asked about them. If there's no answer for as
    /// long again, the other agents go on.
    patience: Duration,
    inner: Mutex<Inner>,
    /// Counts how often the agents were told to look whether they may go on. It never starts again,
    /// because sessions remember the last number that they've seen.
    round: AtomicU64,
    /// Whoever waits should look again.
    news: Notify,
}

#[derive(Default)]
struct Inner {
    /// The supervisor wants this host to pause.
    is_pausing: bool,
    /// The next host takes over commands that are running.
    takes_commands: bool,
    /// Somebody is taking care of that.
    has_task: bool,
    /// No agent starts anything new.
    is_still: bool,
    /// The change for which this host has to pause, and what's new in that version.
    change: Option<(Request, Option<String>)>,
    /// What the user has said about the change with this ID.
    decision: Option<(Uuid, Decision)>,
    /// How changes have ended, by the ID of their request.
    ended: BTreeMap<Uuid, Outcome>,
    is_trusted: bool,
    /// The agent that wanted this version has got an answer from the model, or needs none.
    agent_works: bool,
    window_works: bool,
    /// The connections of Sepulkit's app.
    windows: HashSet<ConnectionId>,
}

/// What a session is doing while somebody waits for it to come to rest.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Business {
    /// The [round](Handover::round) that it knows about.
    pub round: u64,
    /// The name of its channel.
    pub session: String,
    /// The model is just answering, or something else that takes a moment.
    pub is_waiting: bool,
    /// What's running, also in the background.
    pub calls: Vec<RunningCall>,
    /// Why it isn't saved.
    pub unsaved: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunningCall {
    pub id: ExecutionId,
    pub title: String,
    /// Its command could go on in another host.
    pub can_move: bool,
}

impl Business {
    fn is_at_rest(&self) -> bool {
        !self.is_waiting && self.calls.is_empty() && self.unsaved.is_none()
    }

    /// What's left if this next host comes. A session that only waits for commands of that kind is at
    /// rest, because its agent starts nothing new.
    fn for_next(self, takes_commands: bool) -> Self {
        let mut calls = self.calls;
        calls.retain(|call| !(takes_commands && call.can_move));
        Self { calls, ..self }
    }
}

impl Handover {
    /// `folder` is where Sepulkit keeps everything, and `own` where this program is.
    pub fn new(folder: &Path, own: &Path, link: Option<Link>, patience: Duration) -> Self {
        let versions = Versions::of(folder);
        Self {
            own: versions.at(own),
            versions,
            link,
            patience,
            inner: Mutex::default(),
            round: AtomicU64::new(0),
            news: Notify::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// For [`Business::round`]. `None` while nobody waits for the agents.
    pub fn round(&self) -> Option<u64> {
        let is_needed = self.lock().has_task;
        is_needed.then(|| self.round.load(Ordering::SeqCst))
    }

    /// What clients should know about this version. Blocks for a moment.
    pub fn about(&self) -> Option<RunningVersion> {
        self.link.as_ref()?;
        let manifest = self.versions.manifest(&self.own).unwrap_or_default();
        let state = state::read(&self.versions.state()).ok().flatten();
        let state = state.filter(|state| state.current.as_ref() == Some(&self.own));
        Some(RunningVersion {
            name: self.own.name.clone(),
            about: manifest.about,
            is_release: manifest.is_release,
            source: manifest.source.map(|source| source.display().to_string()),
            branch: manifest.branch,
            commit: manifest.commit,
            has_changes: manifest.has_changes,
            built: Some(manifest.built).filter(|built| *built > 0),
            since: state.map_or_else(state::now, |state| state.since),
            is_on_probation: !self.lock().is_trusted,
        })
    }

    // What agents have to know.

    /// Whether the change is still to come.
    fn is_open(&self, wish: &Wish) -> bool {
        wish.end.is_none()
            && wish.request.to != self.own
            && self.link.is_some()
            && !self.lock().ended.contains_key(&wish.request.id)
            && state::now().saturating_sub(wish.at) < LONGEST_WISH
    }

    /// Whether the agent of this session has to wait before it starts anything new.
    pub fn holds(&self, memory: &Memory, session: SessionId) -> bool {
        let mut wishes = memory.wishes.iter();
        self.lock().is_still
            || wishes.any(|wish| wish.session == Some(session) && self.is_open(wish))
    }

    /// What this agent has to know by now. It takes each note only once, because they have IDs.
    pub fn notes(&self, memory: &Memory, session: SessionId) -> Vec<Prompt> {
        let wishes = memory.wishes.iter();
        let wishes = wishes.filter(|wish| wish.session == Some(session));
        let notes = wishes.flat_map(|wish| {
            let (id, to) = (wish.request.id, &wish.request.to);
            let arrived = match wish.end {
                None => *to == self.own,
                // If the agent had nothing to do in the meantime, it doesn't know that yet.
                Some(WishEnd::Fulfilled) => true,
                Some(_) => false,
            };
            let arrived = arrived.then(|| (id, words::arrived(&to.name, &self.own.name)));
            let ended = self.lock().ended.get(&id).cloned();
            let failed = ended.and_then(|ended| {
                let problem = ended.problem.as_deref()?;
                let number = if ended.was_fine { 2 } else { 1 };
                Some((another(id, number), words::failed(&ended, problem)))
            });
            arrived.into_iter().chain(failed)
        });
        let notes = notes.map(|(id, text)| Prompt {
            id: PromptId(id),
            message: UserMessage {
                author: Author::Sepulkit,
                parts: vec![Part::Text(text)],
            },
            delivery: Delivery::Note,
            model: None,
            by: None,
            ended: None,
            silent: None,
            extra: Value::Null,
        });
        notes.collect()
    }

    /// The turn that this agent should go on with. It has failed in a version that's gone, so that
    /// was probably not the agent's fault.
    pub fn turn_to_resume(&self, host: &Host, session: SessionId) -> Option<PromptId> {
        let is_it = |wish: &Wish| {
            wish.session == Some(session)
                && wish.request.to != self.own
                && self.lock().ended.contains_key(&wish.request.id)
        };
        let wishes = host.remembered.get().wishes;
        let mut wishes = wishes.iter().rev().filter(|wish| is_it(wish));
        let turn = wishes.find_map(|wish| wish.failed_turn)?;
        let changed = host.remembered.change(|memory| {
            for wish in memory.wishes.iter_mut().filter(|wish| is_it(wish)) {
                wish.failed_turn = None;
            }
        });
        // Otherwise it would start again and again.
        changed.is_ok().then_some(turn)
    }

    // The proof.

    fn is_watched(&self) -> bool {
        self.link.is_some() && !self.lock().is_trusted
    }

    /// The wish that has brought this version, while it's on probation.
    fn own_wish(&self, host: &Host) -> Option<Wish> {
        let wishes = host.remembered.get().wishes.into_iter().rev();
        let mut wishes = wishes.filter(|wish| wish.request.to == self.own);
        wishes.find(|wish| wish.end.is_none())
    }

    /// Which sessions go on after the start. If the one that has brought this version isn't among
    /// them, nobody has to wait for its agent.
    pub fn sessions_go_on(&self, host: &Host, sessions: &[SessionId]) {
        let agent = self.own_wish(host).and_then(|wish| wish.session);
        if !agent.is_some_and(|agent| sessions.contains(&agent)) {
            self.lock().agent_works = true;
        }
        self.look_at_proof(host);
    }

    /// The model has answered, so this agent works in this version.
    pub fn has_answer(&self, host: &Host, session: SessionId) {
        if self.is_watched() && self.own_wish(host).and_then(|wish| wish.session) == Some(session) {
            self.lock().agent_works = true;
            self.look_at_proof(host);
        }
    }

    /// If the agent that has brought this version can't go on, that may be the fault of the version.
    pub fn turn_ended(&self, host: &Host, session: SessionId, turn: PromptId, end: &TurnEnd) {
        if !self.is_watched() || self.own_wish(host).and_then(|wish| wish.session) != Some(session)
        {
            return;
        }
        match end {
            TurnEnd::Failed(failure) if is_real(failure) => {
                let changed = host.remembered.change(|memory| {
                    let wishes = memory.wishes.iter_mut();
                    for wish in wishes.filter(|wish| wish.request.to == self.own) {
                        wish.failed_turn = Some(turn);
                    }
                });
                if let Err(error) = changed {
                    tracing::warn!(%error, "couldn't remember which turn has failed");
                }
                let problem = format!("The agent can't go on in it. {}", failure.message);
                tracing::error!("this version has to go: {problem}");
                if let Some(link) = &self.link {
                    link.set_phase(Phase::Failed(problem));
                }
            }
            // Without a network or a sign-in, no version would work. A later answer still counts,
            // and without one, this version counts all the same after some minutes.
            TurnEnd::Failed(_) => {}
            _ => {
                self.lock().agent_works = true;
                self.look_at_proof(host);
            }
        }
    }

    /// The app shows a chat.
    pub fn window_works(&self, host: &Host, connection: ConnectionId, version: &str) {
        tracing::info!(connection, version, "a window works");
        {
            let mut inner = self.lock();
            inner.windows.insert(connection);
            inner.window_works |= version == self.own.name;
        }
        self.look_at_proof(host);
    }

    pub fn left(&self, connection: ConnectionId) {
        self.lock().windows.remove(&connection);
    }

    fn look_at_proof(&self, host: &Host) {
        let Some(link) = self.link.as_ref().filter(|_| self.is_watched()) else {
            return;
        };
        let needs_window = self.own_wish(host).is_some_and(|wish| wish.had_window);
        let inner = self.lock();
        if inner.agent_works && (inner.window_works || !needs_window) {
            link.set_proven();
        }
    }

    // What agents and users want.

    /// `by` is the right of the device that wants it, if it's another one. Blocks until it's saved.
    pub fn want(
        &self,
        host: &Host,
        params: &ChangeVersion,
        by: Option<GrantId>,
    ) -> Result<ChangeWanted, Fault> {
        let Some(link) = &self.link else {
            return Err(Fault::invalid(
                "Nobody looks after this host, so it can't change to another version by itself. End \
                 Sepulkit, and start the new version by hand.",
            ));
        };
        let to = Version::named(&params.version);
        if self.versions.manifest(&to).is_none() {
            let message = format!("There's no version \"{}\".", params.version);
            return Err(Fault::invalid(message));
        }
        let session = match params.session.as_deref().map(Channel::parse) {
            None => None,
            Some(Some(Channel::Session(name))) => Some(names::session_id(name)),
            Some(_) => return Err(Fault::invalid("That isn't a session.")),
        };
        let request = Request {
            id: params.id,
            to,
            at_once: params.at_once,
        };
        let had_window = !self.lock().windows.is_empty();
        let mut overtaken_by = None;
        let changed = host.remembered.change(|memory| {
            let mut wishes = memory.wishes.iter_mut();
            if let Some(known) = wishes.find(|wish| wish.request.id == request.id) {
                known.request.at_once |= request.at_once;
                return;
            }
            let mut coming = memory.wishes.iter().rev().filter(|wish| self.is_open(wish));
            let last = coming.next().map_or(&self.own, |wish| &wish.request.to);
            let is_compared = |after: &String| *after == last.name || *last == request.to;
            if !params.after.as_ref().is_none_or(is_compared) {
                overtaken_by = Some(last.name.clone());
                return;
            }
            memory.wishes.push(Wish {
                request: request.clone(),
                session,
                by,
                had_window,
                failed_turn: None,
                end: None,
                at: state::now(),
            });
            let surplus = memory.wishes.len().saturating_sub(MOST_WISHES);
            memory.wishes.drain(..surplus);
        });
        changed
            .map_err(|error| Fault::internal(format!("The change couldn't be saved: {error}.")))?;
        if overtaken_by.is_some() {
            return Ok(ChangeWanted { overtaken_by });
        }
        // Whoever takes the right away finds the wish if that comes later.
        if let Err(fault) = host.devices.check(by) {
            link.call_off(request.id);
            return Err(fault);
        }
        tracing::info!(
            version = request.to.name,
            ?session,
            "somebody wants another version"
        );
        link.want(request);
        if let Some(session) = session {
            host.sessions.tell(session, Job::LookAtChange);
        }
        self.show(host, None);
        Ok(ChangeWanted::default())
    }

    pub fn decide(&self, host: &Host, id: Uuid, decision: Decision) -> Result<(), Fault> {
        let change = self.lock().change.clone().map(|(change, _)| change);
        let change = change.or_else(|| self.next_wish(host));
        let change = change.filter(|change| change.id == id);
        let (Some(link), Some(change)) = (&self.link, change) else {
            return Err(Fault::invalid("This change isn't to come any more."));
        };
        tracing::info!(version = change.to.name, ?decision, "the user has decided");
        self.lock().decision = Some((id, decision));
        match decision {
            Decision::Wait => {}
            Decision::Interrupt => link.want(Request {
                at_once: true,
                ..change
            }),
            Decision::CallOff => link.call_off(id),
        }
        self.news.notify_waiters();
        Ok(())
    }

    /// Calls off what a device wants that may not do that any more. Returns the name of the version.
    pub fn take_back(&self, host: &Host, grant: GrantId) -> Option<String> {
        self.call_off(host, |wish| wish.by == Some(grant))
    }

    /// The same for what the agent of this session has brought in for it.
    pub fn take_back_from(&self, host: &Host, session: SessionId) -> Option<String> {
        self.call_off(host, |wish| wish.session == Some(session))
    }

    fn call_off(&self, host: &Host, is_it: impl Fn(&Wish) -> bool) -> Option<String> {
        let link = self.link.as_ref()?;
        let wishes = host.remembered.get().wishes.into_iter();
        let lost = wishes.filter(|wish| is_it(wish) && self.is_open(wish));
        let called_off = lost.map(|wish| {
            tracing::info!(version = wish.request.to.name, "a lost device wants this");
            link.call_off(wish.request.id);
            wish.request.to.name
        });
        called_off.last()
    }

    /// Whether somebody has asked for this change, maybe before this host was there.
    pub fn knows(&self, host: &Host, id: Uuid) -> bool {
        let wishes = host.remembered.get().wishes;
        wishes.iter().any(|wish| wish.request.id == id)
    }

    /// Waits until this change is over. Returns the name of the version that works then, or why it
    /// isn't the new one, for the user.
    pub async fn end_of(&self, host: &Host, id: Uuid) -> Result<String, String> {
        let end = loop {
            match self.end_so_far(host, id) {
                Some(end) => break end,
                None => self.wait_for_news(ROUND * 5).await,
            }
        };
        end.map_err(|problem| format!("It's still the version {}. {problem}", self.own.name))
    }

    fn end_so_far(&self, host: &Host, id: Uuid) -> Option<Result<String, String>> {
        if let Some(ended) = self.lock().ended.get(&id).cloned() {
            return Some(match ended.problem {
                Some(problem) => Err(problem),
                None => Ok(ended.to.name),
            });
        }
        let mut wishes = host.remembered.get().wishes.into_iter();
        let wish = wishes.find(|wish| wish.request.id == id);
        let works = |wish: &Wish| {
            wish.request.to == self.own || matches!(wish.end, Some(WishEnd::Fulfilled))
        };
        match wish {
            Some(wish) if works(&wish) => Some(Ok(wish.request.to.name)),
            Some(wish) if self.is_open(&wish) => None,
            _ => Some(Err("Nobody knows any more why.".into())),
        }
    }

    /// The user wants this host to end, and no other one to start.
    pub fn leave(&self) {
        if let Some(link) = &self.link {
            link.leave();
        }
    }

    fn next_wish(&self, host: &Host) -> Option<Request> {
        let wishes = host.remembered.get().wishes.into_iter();
        let mut wishes = wishes.filter(|wish| self.is_open(wish));
        wishes.next().map(|wish| wish.request)
    }

    /// Shows clients what's going on. Blocks for a moment, unless this host has to pause.
    fn show(&self, host: &Host, waiting: Option<Waiting>) {
        let change = self.lock().change.clone();
        let change = change.or_else(|| {
            let change = self.next_wish(host)?;
            let about = self.whats_new(&change.to);
            Some((change, about))
        });
        let shown = change.map(|(change, about)| VersionChange {
            id: change.id,
            to: change.to.name,
            about,
            waiting,
        });
        host.about.change(&host.hub, |state| state.change = shown);
    }

    fn whats_new(&self, version: &Version) -> Option<String> {
        self.versions.manifest(version)?.about
    }

    // What the supervisor says.

    fn ended(&self, host: &Arc<Host>, outcome: Outcome) {
        let id = outcome.id;
        if self.lock().ended.insert(id, outcome.clone()) == Some(outcome.clone()) {
            return;
        }
        let end = match outcome {
            Outcome { was_fine: true, .. } => WishEnd::FailedLater,
            Outcome { problem: None, .. } => WishEnd::Fulfilled,
            _ => WishEnd::Failed,
        };
        let wishes = host.remembered.get().wishes;
        let wish = wishes.into_iter().find(|wish| wish.request.id == id);
        if let Some(wish) = wish.filter(|wish| wish.end != Some(end)) {
            tracing::info!(?end, problem = outcome.problem, "the change has ended");
            let changed = host.remembered.change(|memory| {
                let wishes = memory.wishes.iter_mut();
                for wish in wishes.filter(|wish| wish.request.id == id) {
                    wish.end = Some(end);
                }
            });
            if let Err(error) = changed {
                // The supervisor says it again to the next host.
                tracing::warn!(%error, "couldn't remember how a change has ended");
            }
            if let Some(session) = wish.session {
                host.sessions.send(host, session, Job::LookAtChange);
            }
        }
        if let Some(link) = &self.link {
            link.forget(id);
        }
        let last = self.lock().ended.values().max_by_key(|it| it.at).cloned();
        let last = last.map(|last| ChangeEnd {
            id: last.id,
            about: self.whats_new(&last.to),
            from: last.from.name,
            to: last.to.name,
            problem: last.problem,
            was_fine: last.was_fine,
            is_wanted: last.is_wanted,
            at: last.at,
        });
        host.about
            .change(&host.hub, |state| state.last_change = last);
        self.show(host, None);
        self.news.notify_waiters();
    }

    /// From now on, agents start nothing new. Or they go on, except for the one that wants the new
    /// version.
    fn keep_still(&self, host: &Host, is_still: bool) -> u64 {
        self.lock().is_still = is_still;
        let round = self.round.fetch_add(1, Ordering::SeqCst) + 1;
        host.sessions.tell_all(|| Job::LookAtChange);
        round
    }

    fn is_pausing(&self) -> bool {
        self.lock().is_pausing
    }

    /// What all sessions are doing that keeps this host from ending.
    fn business(&self, host: &Host) -> Vec<Business> {
        let takes_commands = self.lock().takes_commands;
        let all = host.sessions.business().into_iter();
        all.map(|it| it.for_next(takes_commands)).collect()
    }

    fn has_decision(&self) -> bool {
        self.lock().decision.is_some()
    }

    fn set_phase(&self, phase: Phase) {
        if let Some(link) = &self.link {
            link.set_phase(phase);
        }
    }

    async fn wait_for_news(&self, patience: Duration) {
        let _ = timeout(patience, self.news.notified()).await;
    }
}

/// Whether the version could be the reason. Everything else happens to all versions now and then.
fn is_real(failure: &Failure) -> bool {
    matches!(failure.kind, FailureKind::Rejected | FailureKind::Protocol)
}

/// For several notes about one change.
fn another(id: Uuid, number: u128) -> Uuid {
    Uuid::from_u128(id.as_u128() ^ number)
}

/// Tells the supervisor what's still to come, in case it doesn't know. Blocks for a moment.
pub fn go_on(host: &Host) {
    let handover = &host.handover;
    let Some(link) = &handover.link else { return };
    let wishes = host.remembered.get().wishes.into_iter();
    for wish in wishes.filter(|wish| handover.is_open(wish)) {
        match host.devices.check(wish.by) {
            Ok(()) => link.want(wish.request),
            // The last host has ended before it could say so.
            Err(_) => link.call_off(wish.request.id),
        }
    }
    handover.show(host, None);
}

/// What the supervisor says while the host works, except that it should end.
pub async fn hear(host: &Arc<Host>, message: ToHost) {
    let handover = &host.handover;
    match message {
        ToHost::Do {
            order: Order::Pause,
            heir,
        } => {
            // It can come again with something else, for example if the next host has died.
            let takes_commands = match &heir {
                Some(heir) => heir::can_take(heir).await,
                None => false,
            };
            let has_task = {
                let mut inner = handover.lock();
                inner.is_pausing = true;
                inner.takes_commands = takes_commands;
                std::mem::replace(&mut inner.has_task, true)
            };
            if !has_task {
                tokio::spawn(pause(host.clone()));
            }
        }
        ToHost::Do {
            order: Order::GoOn, ..
        } => {
            let has_task = {
                let mut inner = handover.lock();
                inner.is_pausing = false;
                inner.has_task
            };
            handover.news.notify_waiters();
            // Otherwise, it does that when all agents know.
            if !has_task {
                handover.set_phase(Phase::Serving);
            }
        }
        ToHost::Trusted => {
            handover.lock().is_trusted = true;
            host.about.change(&host.hub, |state| {
                if let Some(running) = &mut state.running {
                    running.is_on_probation = false;
                }
            });
        }
        ToHost::Ended { outcome } => {
            let host = host.clone();
            let _ = spawn_blocking(move || host.handover.ended(&host, outcome)).await;
        }
        _ => {}
    }
}

/// Brings all agents to rest, and keeps them there until the supervisor ends this host or doesn't
/// need that any more.
///
/// Running commands get some time. After that, the user decides. If nobody answers, the others go
/// on for a while, so that nothing stands still all night because of one command.
async fn pause(host: Arc<Host>) {
    let handover = &host.handover;
    loop {
        let change = {
            let host = host.clone();
            spawn_blocking(move || {
                let versions = &host.handover.versions;
                let state = state::read(&versions.state()).ok()??;
                let change = state.change?.request;
                let about = host.handover.whats_new(&change.to);
                Some((change, about))
            })
        };
        let change = change.await.ok().flatten();
        {
            let mut inner = handover.lock();
            // The user may have said it before anyone has asked.
            let id = change.as_ref().map(|(change, _)| change.id);
            inner.decision.take_if(|(about, _)| Some(*about) != id);
            inner.change = change;
        }
        let mut patience = handover.patience;
        while handover.is_pausing() {
            let blockers = come_to_rest(&host, patience).await;
            if !handover.is_pausing() {
                break;
            }
            tracing::warn!(
                ?blockers,
                "nobody says what to do about these, so the others go on"
            );
            handover.keep_still(&host, false);
            let is_there = || {
                let business = handover.business(&host).into_iter();
                let mut left = business.flat_map(Blocker::of);
                left.any(|left| blockers.contains(&left))
            };
            while handover.is_pausing() && !handover.has_decision() && is_there() {
                handover.wait_for_news(ROUND * 5).await;
            }
            patience = (patience * 2).min(LONGEST_PATIENCE);
        }
        handover.keep_still(&host, false);
        let is_over = {
            let mut inner = handover.lock();
            inner.change = None;
            inner.decision = None;
            // The supervisor may want it again by now.
            inner.has_task = inner.is_pausing;
            !inner.has_task
        };
        if is_over {
            tracing::info!("the agents go on");
            handover.set_phase(Phase::Serving);
            let host = host.clone();
            let _ = spawn_blocking(move || host.handover.show(&host, None)).await;
            return;
        }
    }
}

/// What keeps the host from ending.
#[derive(Debug, PartialEq, Eq, Hash)]
enum Blocker {
    Call(ExecutionId),
    /// This session can't be saved.
    Unsaved(String),
}

impl Blocker {
    fn of(business: Business) -> impl Iterator<Item = Self> {
        let calls = business.calls.into_iter();
        let unsaved = business.unsaved.map(|_| Self::Unsaved(business.session));
        calls.map(|call| Self::Call(call.id)).chain(unsaved)
    }
}

/// Returns when nobody needs that any more, or with what takes too long.
async fn come_to_rest(host: &Arc<Host>, patience: Duration) -> HashSet<Blocker> {
    let handover = &host.handover;
    let round = handover.keep_still(host, true);
    let start = Instant::now();
    let mut has_stopped_models = false;
    loop {
        let business = handover.business(host);
        let is_done = |it: &Business| it.round >= round && it.is_at_rest();
        handover.set_phase(match business.iter().all(is_done) {
            true => Phase::Paused,
            false => Phase::Pausing,
        });
        let is_late = start.elapsed() > patience;
        if is_late && !std::mem::replace(&mut has_stopped_models, true) {
            // The next host asks again. Only the beginning of an answer is lost.
            host.sessions.tell_all(|| Job::StopAsking);
        }
        let commands = business.iter().flat_map(|it| {
            let calls = it.calls.iter().map(|call| call.title.clone());
            let unsaved = it.unsaved.iter();
            let unsaved = unsaved.map(|problem| format!("Save this session: {problem}"));
            calls.chain(unsaved).map(|title| RunningCommand {
                session: it.session.clone(),
                title,
            })
        });
        let commands: Vec<_> = commands.collect();
        let asks = is_late && !commands.is_empty() && !handover.has_decision();
        let gives_up = asks && start.elapsed() > patience + handover.patience;
        handover.show(host, Some(Waiting { commands, asks }));
        if !handover.is_pausing() || gives_up {
            return business.into_iter().flat_map(Blocker::of).collect();
        }
        sleep(ROUND / 5).await;
        handover.wait_for_news(ROUND).await;
    }
}

/// What the agent that has wanted a version gets to know.
mod words {
    use sepulkit_supervisor::state::Outcome;

    /// `now` is the version that runs. By now, that can be a later one.
    pub fn arrived(to: &str, now: &str) -> String {
        if to != now {
            return format!(
                "Sepulkit had changed to the version {to}, as you wanted. By now, it's the version \
                 {now}, and this conversation goes on in that."
            );
        }
        format!(
            "Sepulkit has changed to the version {to}, and this conversation goes on in it. Your tools \
             are the ones of this version now. It's on probation for some minutes: if it fails, the \
             last version comes back, and you'll hear about it. So look now whether what you've \
             changed works, as far as you can see that from here."
        )
    }

    pub fn failed(outcome: &Outcome, problem: &str) -> String {
        let (from, to) = (&outcome.from.name, &outcome.to.name);
        let what = match (outcome.was_fine, outcome.has_worked) {
            (true, _) => format!(
                "The version {to} of Sepulkit, which you had brought in, was fine at first. Now it had \
                 to go, and the version {from} is back."
            ),
            (false, true) => format!(
                "The version {to} of Sepulkit had to go again, and the version {from} is back. What \
                 you've done in the meantime still counts."
            ),
            (false, false) => format!(
                "Sepulkit hasn't changed to the version {to}. It's still the version {from}, and \
                 nothing else has happened."
            ),
        };
        format!(
            "{what} The reason: {problem}\nIf that doesn't say enough, `supervisor.log` and \
             `host.log` do. `sepulkit versions` says where they are. If the user has called it off, \
             don't try it again unless they want that."
        )
    }
}
