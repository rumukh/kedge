//! The thread of a session.
//!
//! Each open session has one. It owns the agent and does one [`Job`] after the other, so nothing
//! in here needs a lock, and a slow disk only holds up the one session that writes to it.

pub mod allow_all;
mod background;
mod carry_out;
pub mod chain;
pub mod changes;
mod coming;
pub mod giving;
mod kept;
mod open;
mod pictures;
pub mod run;
pub mod sent;
pub mod summary;
#[cfg(test)]
mod testing;
mod together;
pub mod undo;
mod work;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

use ahp_types::{
    actions::{ActionOrigin, SessionChatRemovedAction, StateAction},
    commands::SubscribeResult,
    common::{ROOT_RESOURCE_URI, Uri},
    errors::ahp_error_codes as ahp,
    notifications::{SessionAddedParams, SessionRemovedParams},
    state::{ModelSelection, SessionActiveClient, Snapshot, SnapshotState},
};
use sepulkit_changes::watch::{Found, UntilNow};
use sepulkit_core::{
    agent::{Input, ModelChoice, NoteReason, Prompt, Stopped},
    id::{ExecutionId, GrantId, PromptId, RequestId, SessionId},
    message::UserMessage,
    tool::Workplace,
};
use sepulkit_extensions as extensions;
use sepulkit_link::{
    devices::TakenBackIn,
    extension::{AddFile, Chain, Dispatched, FromAgent, Starter},
    files, memory,
};
use sepulkit_store::{Care, NewSession, StoreError};
use serde_json::Value;
use tokio::sync::{OwnedSemaphorePermit, mpsc::UnboundedSender, oneshot};

use self::{
    allow_all::Like,
    carry_out::{Accepted, Trouble},
    chain::Wish,
    coming::{Arrival, Coming},
    open::Open,
    run::{About, RunJob},
    sent::SentFrom,
    summary::{Marks, RunOf},
    together::OfOthers,
};
pub use self::{carry_out::Part, open::now};
use crate::{
    automations::{Lost, Whereabouts},
    handover::Business,
    history::{self, Limit},
    host::Host,
    hub::{ConnectionId, Hub, Place, Reply},
    names,
    rpc::Fault,
    sessions::{Inbox, Pulse},
};

/// How long a session may take to stop everything before it's closed all the same. Agents give up
/// a little earlier.
const LONGEST_END: Duration = Duration::from_secs(25);

/// The longest pause before trying again to open a session that has something left to do.
const LONGEST_PAUSE: Duration = Duration::from_secs(300);

pub enum Job {
    Create {
        name: String,
        /// `None` means the user's home folder.
        folder: Option<PathBuf>,
        client: Option<(SessionActiveClient, ConnectionId)>,
        /// If it isn't the user who creates it.
        from: Option<FromAgent>,
        reply: Reply,
    },
    Delete {
        name: String,
        /// The folders of chats that may go along with everything in them.
        with_folders: Vec<PathBuf>,
        reply: Reply,
    },
    /// Sends the state, and from then on everything that changes it.
    Subscribe {
        connection: ConnectionId,
        part: Part,
        /// How many turns the client wants. `None` means all.
        turns: Option<usize>,
        to: Subscriber,
    },
    Unsubscribe {
        connection: ConnectionId,
        part: Part,
        /// One of those that a device can have, held until this is done.
        _permit: Option<OwnedSemaphorePermit>,
    },
    /// Something that another device wants. It only happens if the device may still do that when its
    /// turn comes, and what follows from it has this grant.
    By(GrantId, Box<Job>),
    /// An action of a client.
    Act {
        part: Part,
        action: Box<StateAction>,
        connection: ConnectionId,
        origin: ActionOrigin,
        /// See [`Marks::zone`].
        zone: Option<Arc<str>>,
        answer: Answer,
    },
    /// See [`USE_MODEL`](extension::USE_MODEL).
    UseModel {
        model: ModelSelection,
        by_agent: bool,
        reply: Reply,
    },
    /// From now on, the agent works in this folder. See [`Open::move_to`].
    MoveTo(Option<PathBuf>, Reply),
    /// See [`Open::allow_all`].
    AllowAll {
        on: Option<bool>,
        call: Option<String>,
        for_all_runs: bool,
        reply: Reply,
    },
    /// A file for the agent.
    AddFile(AddFile, Reply),
    /// This goes on in the background, and shouldn't any more. `None` means everything there.
    StopBackground {
        call: Option<ExecutionId>,
        why: Stopped,
        reply: Reply,
    },
    /// What this has printed in the background.
    ReadBackground(ExecutionId, Reply),
    /// An extension has started a program for this session that keeps running, or one has ended.
    RunningChanged,
    /// Something that needs all of the session on the disk. It mustn't block.
    Then(Box<dyn FnOnce() + Send>),
    /// The same for something that has to know where the session works.
    Where(Box<dyn FnOnce(Result<extensions::Place, Fault>) + Send>),
    /// An agent wants to give work to another one.
    GiveWork(Wish),
    /// A command of this agent wants to ask a model something, see [`ask`](crate::ask). The answer is the
    /// model of the session, or `None` if there's no such session.
    MayAsk {
        /// See [`Wish::work`].
        work: Option<PromptId>,
        answer: oneshot::Sender<Result<Option<ModelChoice>, Fault>>,
    },
    /// What that has used, see [`Input::Spent`].
    Spent(Input),
    /// Others work for what the user has said here. That's no reason to import a session.
    HearOfOthers(OfOthers),
    /// The user has done something in an extension that sends this.
    Prompt { prompt: Prompt, answer: Answer },
    /// From an automation.
    Run(Box<RunJob>),
    /// An automation wants to know this, or this call of the agent that sets one up.
    About(Option<ExecutionId>, oneshot::Sender<Result<About, Fault>>),
    /// An automation goes on in this session from now on.
    Keep { repeats: bool },
    /// The next run of the automation has begun that had made this session. Or this one had only said why it can't
    /// begin, and that `is_outdated`.
    TidyUp { is_outdated: bool },
    /// The automation doesn't know anything of this session any more, and there was nothing to report.
    /// The text is the name of the session.
    Forget(String),
    /// A client that took part in the session has gone.
    Left {
        client: String,
        connection: ConnectionId,
    },
    /// From a model or a tool.
    Report(Input),
    /// What extensions have to say. `news` is what the agent knows about them once it has got that.
    Advised {
        request: RequestId,
        notes: Vec<(NoteReason, UserMessage)>,
        news: Option<extensions::News>,
    },
    /// A running call has printed something.
    Output(ExecutionId),
    /// Somebody wants to know what had this grant when it was taken away.
    TakeBack {
        grant: GrantId,
        answer: UnboundedSender<TakenBack>,
    },
    /// The user trusts other folders now.
    TrustChanged,
    /// The user has said something else about all sessions, see [`allow_all`].
    AllowAllChanged,
    /// There are other models now.
    ModelsChanged,
    /// The user has said whether long conversations are kept in the server's cache.
    KeepingChanged,
    /// The agent may have to wait for another version of Sepulkit, or not any more. And it may have
    /// to know something about that.
    LookAtChange,
    /// Nobody can wait any longer for the answer of the model. The next host asks again.
    StopAsking,
    /// The next host can have the commands of this session. The answer says which ones go on without
    /// their calls by now.
    LetGo(UnboundedSender<Vec<ExecutionId>>),
    /// The program that has recorded this session has more of it now.
    Outdated,
    /// This session was imported in the background.
    Imported,
    /// Something else is known about who has started it in the program that it comes from.
    StarterChanged,
    /// From the import of this session.
    Arrived(Arrival),
    /// What has come of a turn.
    Found(Found),
    /// Somebody wants to know that, too, as soon as all of it is saved.
    WaitForChanges {
        turn: PromptId,
        answer: mpsc::Sender<()>,
    },
    /// The same at any time in the running turn. `call` is the one that wants to know it.
    ShowChanges {
        call: Option<ExecutionId>,
        answer: mpsc::Sender<Option<UntilNow>>,
    },
    /// Where the agent works, and whether the user has agreed to this call of it, or to all.
    Place {
        call: ExecutionId,
        answer: mpsc::Sender<(Workplace, bool)>,
    },
    /// Somebody has taken back something that the agent had done, or has put it back again. The answer is whether
    /// that's saved.
    Undone {
        done: Box<undo::Done>,
        answer: mpsc::Sender<bool>,
    },
    /// The agent may have something left to do. Counts how often that didn't work.
    GoOn { failures: u32 },
    /// The host ends. The agent goes on when it starts again.
    Stop,
}

/// What a session had to end. The error means that it can't say so at the moment.
pub type TakenBack = Result<Option<TakenBackIn>, StoreError>;

impl Job {
    /// The same job from whoever has this grant. `None` is the user of this computer.
    pub fn by(self, grant: Option<GrantId>) -> Self {
        match grant {
            Some(grant) => Self::By(grant, Box::new(self)),
            None => self,
        }
    }

    /// Whether it needs all of the session.
    fn needs_session(&self) -> bool {
        match self {
            Self::By(_, job) => job.needs_session(),
            Self::Subscribe { .. }
            | Self::Act { .. }
            | Self::UseModel { .. }
            | Self::MoveTo(..)
            | Self::AllowAll { .. }
            | Self::AddFile(..)
            | Self::StopBackground { .. }
            | Self::ReadBackground(..)
            | Self::Then(_)
            | Self::Where(_)
            | Self::GiveWork(_)
            | Self::Prompt { .. }
            | Self::Run(_)
            | Self::WaitForChanges { .. }
            | Self::Undone { .. }
            | Self::About(..) => true,
            _ => false,
        }
    }
}

/// Who gets the state of a channel.
pub enum Subscriber {
    /// AHP's `subscribe`.
    One(Reply),
    /// AHP's `initialize` and `reconnect` collect several before they answer.
    Several {
        collector: oneshot::Sender<(Snapshot, Place)>,
        /// See [`Job::Unsubscribe`].
        _permit: Option<OwnedSemaphorePermit>,
    },
}

impl Subscriber {
    /// Not on the thread of the session, because writing a long chat as JSON takes a while.
    pub fn send(self, snapshot: Snapshot, place: Place) {
        match self {
            Self::One(reply) => {
                let answer = reply.into_frame(Ok(SubscribeResult {
                    snapshot: Some(snapshot),
                    flow_control: None,
                }));
                if let Some(answer) = answer {
                    place.fill(answer);
                }
            }
            Self::Several { collector, .. } => {
                let _ = collector.send((snapshot, place));
            }
        }
    }

    pub fn refuse(self, fault: Fault) {
        if let Self::One(reply) = self {
            reply.send(Err::<(), _>(fault));
        }
    }
}

/// How a client learns what came of something it wants.
pub enum Answer {
    Reply(Reply),
    /// An extension has sent a prompt. The error is for the user.
    Extension(oneshot::Sender<Result<(), String>>),
    /// AHP's `dispatchAction` has no answer. If something is refused, the action comes back.
    Rejection {
        connection: ConnectionId,
        channel: Uri,
        action: Box<StateAction>,
        origin: ActionOrigin,
        /// See [`Job::Unsubscribe`].
        _permit: Option<OwnedSemaphorePermit>,
    },
}

impl Answer {
    pub fn send(self, hub: &Hub, done: Result<Accepted, Fault>) {
        match self {
            Self::Reply(reply) => reply.send(done.map(|accepted| Dispatched {
                already: accepted == Accepted::Already,
            })),
            // It may not wait any more.
            Self::Extension(answer) => {
                let refused = |fault: Fault| format!("The prompt wasn't sent: {}", fault.message);
                let _ = answer.send(done.map(drop).map_err(refused));
            }
            Self::Rejection {
                connection,
                channel,
                action,
                origin,
                ..
            } => {
                let problem = match done {
                    Ok(Accepted::Done) => return,
                    Ok(Accepted::Already) => "This was already done.".to_owned(),
                    // AHP says to ignore this.
                    Err(fault) if fault.code == ahp::SESSION_NOT_FOUND => return,
                    Err(fault) => fault.message,
                };
                hub.reject(connection, &channel, &action, &origin, &problem);
            }
        }
    }
}

/// A new session.
struct Create {
    name: String,
    /// `None` means that it's a chat.
    folder: Option<PathBuf>,
    client: Option<(SessionActiveClient, ConnectionId)>,
    /// Empty if the first prompt says what it's about.
    title: String,
    model: Which,
    run: Option<RunOf>,
    /// See [`Marks::zone`].
    zone: Option<String>,
    /// See [`Marks`] for these three. The last one is from the automation if this is for a run. For an agent,
    /// [`Actor::create`] finds it out.
    started_by: Option<Starter>,
    chain: Option<Chain>,
    sent_from: Option<SentFrom>,
    /// What the user has said about "Allow all" in the session of the agent that wants this one.
    like: Like,
    /// All that it has to do is to say that something is missing, and that may be its folder.
    may_lack_folder: bool,
}

/// The model for a new session.
#[derive(Default)]
enum Which {
    /// The one that the user has chosen last.
    #[default]
    Last,
    /// The one that they've chosen last from this source, see [`Host::usual_model_of`]. `None` is Copilot.
    LastOf(Option<String>),
    This(ModelChoice),
}

impl Create {
    fn new(name: String, folder: Option<PathBuf>) -> Self {
        Self {
            name,
            folder,
            client: None,
            title: String::new(),
            model: Which::default(),
            run: None,
            zone: None,
            started_by: None,
            chain: None,
            sent_from: None,
            like: Like::default(),
            may_lack_folder: false,
        }
    }
}

/// Why a session is about to be closed.
enum Ending {
    /// The host ends.
    Stop,
    Delete {
        name: String,
        /// Everybody who wants that.
        wishes: Vec<Deletion>,
    },
}

struct Deletion {
    /// See [`Job::By`].
    by: Option<GrantId>,
    /// See [`Job::Delete`].
    with_folders: Vec<PathBuf>,
    /// `None` if nobody waits for that.
    reply: Option<Reply>,
}

pub struct Actor {
    /// Goes first, so that the session is closed before anyone else tries to open it.
    open: Option<Open>,
    /// If it isn't open because it has to be imported first.
    coming: Option<Coming>,
    host: Arc<Host>,
    id: SessionId,
    inbox: Receiver<Job>,
    /// For the work that this session starts.
    reports: Inbox,
    ending: Option<(Ending, Instant)>,
    last_job: Instant,
    /// Whose job this is, if it's from another device.
    by: Option<GrantId>,
    /// What has ended here because its grant is gone, until somebody [asks](Job::TakeBack).
    taken_back: HashMap<GrantId, TakenBackIn>,
    /// Whoever waits for the answer to [`Job::LetGo`].
    letting_go: Option<UnboundedSender<Vec<ExecutionId>>>,
}

impl Actor {
    pub fn new(host: Arc<Host>, id: SessionId, inbox: Receiver<Job>, reports: Inbox) -> Self {
        Self {
            open: None,
            coming: None,
            host,
            id,
            inbox,
            reports,
            ending: None,
            last_job: Instant::now(),
            by: None,
            taken_back: HashMap::new(),
            letting_go: None,
        }
    }

    pub fn run(mut self, pulse: &Pulse) {
        let sessions = &self.host.clone().sessions;
        loop {
            let wait = self.next_time();
            let job = match wait {
                Some(at) => {
                    let wait = at.saturating_duration_since(Instant::now());
                    self.inbox.recv_timeout(wait)
                }
                None => {
                    let job = self.inbox.recv();
                    job.map_err(|_| RecvTimeoutError::Disconnected)
                }
            };
            // Something else may already be there.
            let is_busy = job.is_ok();
            match job {
                Ok(job) => {
                    pulse.start();
                    self.last_job = Instant::now();
                    self.take_back();
                    self.do_job(job);
                }
                Err(RecvTimeoutError::Timeout) => self.take_back(),
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if let Some(coming) = &mut self.coming {
                coming.on_time();
            }
            if let Some(open) = &mut self.open {
                open.on_time();
                open.sync();
                open.answer_late_ones();
                open.settle(is_busy);
            }
            self.go_on_letting_go();
            self.go_on_ending();
            if let Some(round) = self.host.handover.round() {
                let business = self.open.as_ref().map(Open::business);
                let business = business.unwrap_or_default();
                sessions.note(self.id, Business { round, ..business });
            }
            pulse.end();
            if self.may_leave() {
                if self.open.take().is_some() {
                    tracing::debug!(session = %self.id, "closed a session");
                }
                self.coming = None;
                if sessions.leave(self.id) {
                    memory::give_back();
                    return;
                }
            }
        }
    }

    fn next_time(&self) -> Option<Instant> {
        // A session that's watched looks again now and then, because nobody tells it when the
        // last client leaves.
        let linger = self.host.linger;
        let later = Instant::now() + linger / 10;
        if let Some(coming) = &self.coming {
            return Some(coming.next_time().unwrap_or(later));
        }
        let open = self.open.as_ref()?;
        let end = self.ending.as_ref().map(|(_, until)| *until);
        let leave = open.is_idle().then(|| (self.last_job + linger).max(later));
        end.into_iter().chain(leave).chain(open.next_time()).min()
    }

    fn may_leave(&self) -> bool {
        match (&self.open, &self.coming) {
            (_, Some(coming)) => coming.may_leave(),
            (None, None) => true,
            (Some(open), None) => {
                open.is_idle()
                    && self.last_job.elapsed() >= self.host.linger
                    && self.ending.is_none()
                    && !open.is_watched()
            }
        }
    }

    fn do_job(&mut self, job: Job) {
        if let Some(job) = self.hold_back(job) {
            self.do_now(job);
        }
    }

    /// Ends what somebody has set going who may not do that any more. This comes before everything
    /// else, so that nothing of it goes on.
    fn take_back(&mut self) {
        let Some(open) = &mut self.open else { return };
        self.taken_back.extend(open.take_back());
        open.look_at_allow_all();
        let devices = &self.host.devices;
        let is_lost = |(ending, _): &mut (Ending, Instant)| match ending {
            Ending::Stop => false,
            Ending::Delete { wishes, .. } => {
                let mut wishes = wishes.iter();
                wishes.all(|wish| devices.check(wish.by).is_err())
            }
        };
        if let Some((Ending::Delete { wishes, .. }, _)) = self.ending.take_if(is_lost) {
            // It was still waiting for something that runs. The agent has stopped for that.
            open.look_at_change();
            for Deletion { by, reply, .. } in wishes {
                if let Some(reply) = reply {
                    reply.send(devices.check(by));
                }
            }
        }
    }

    /// Keeps a job if the session has to be imported first. Returns all others.
    fn hold_back(&mut self, job: Job) -> Option<Job> {
        let is_deleting = matches!(self.ending, Some((Ending::Delete { .. }, _)));
        if is_deleting || self.host.stop.is_cancelled() {
            return Some(job);
        }
        if let Some(coming) = &mut self.coming {
            match job {
                Job::Unsubscribe {
                    connection,
                    part,
                    _permit: permit,
                } => coming.unsubscribe(connection, part, permit),
                Job::Left { .. } => coming.keep(job),
                job if job.needs_session() => coming.take(job),
                job => return Some(job),
            }
            return None;
        }
        if !job.needs_session() {
            return Some(job);
        }
        let host = &self.host;
        let size = || host.imports.is_missing(&host.store, self.id);
        let size = match &self.open {
            None => size(),
            // Somebody opens it again, and in the meantime it may have got something new.
            Some(open) => {
                let is_new_look = matches!(job, Job::Subscribe { .. }) && !open.is_watched();
                (is_new_look && open.may_be_replaced()).then(size).flatten()
            }
        };
        // In the background, an import may have begun just now.
        let size = size.or_else(|| match self.open_it() {
            Err(StoreError::AlreadyOpen) if self.host.imports.knows(self.id) => Some(0),
            _ => None,
        });
        let Some(size) = size else {
            return Some(job);
        };
        self.expect(size).take(job);
        None
    }

    /// From now on, everyone has to wait until the session is imported. What clients have seen of
    /// it until now stays on their screens.
    fn expect(&mut self, size: u64) -> &mut Coming {
        let view = self.open.take().and_then(Open::into_view);
        let (host, reports) = (self.host.clone(), self.reports.clone());
        self.coming
            .insert(Coming::new(host, self.id, reports, size, view))
    }

    fn has_arrived(&mut self, imported: Result<(), String>) {
        let Some(mut coming) = self.coming.take() else {
            return;
        };
        match self.open_it() {
            Ok(()) => {}
            // In the background, another import has begun just now. This waits for it.
            Err(StoreError::AlreadyOpen) => {
                coming.start();
                self.coming = Some(coming);
                return;
            }
            Err(error) => {
                let problem = imported.map_or_else(Fault::internal, |()| error.into());
                coming.fail(&problem);
                self.coming = Some(coming);
                return;
            }
        }
        let (view, waiting) = coming.into_parts();
        tracing::debug!(session = %self.id, waiting = waiting.len(), "a session has arrived");
        if let Some(open) = &mut self.open {
            open.import_problem = imported.err();
            if let Some(view) = view {
                open.take_over(view);
            }
        }
        for job in waiting {
            self.do_now(job);
        }
    }

    fn do_now(&mut self, job: Job) {
        let by = self.by;
        match job {
            Job::By(grant, job) => match self.host.devices.check(Some(grant)) {
                Ok(()) => {
                    self.by = Some(grant);
                    self.do_now(*job);
                    self.by = None;
                }
                Err(fault) => job.refuse(&self.host.hub, &fault),
            },
            Job::Create {
                name,
                folder,
                client,
                from,
                reply,
            } => {
                let mut new = Create {
                    client,
                    ..Create::new(name, folder)
                };
                if let Some(from) = from {
                    new.like = self.host.like_in(from.starter.session.as_deref(), by);
                    new.model = Which::LastOf(from.source);
                    (new.started_by, new.chain) = (Some(from.starter), Some(from.chain));
                }
                let created = self.create(new);
                reply.send(created.map(|()| Value::Null));
            }
            Job::Delete {
                name,
                with_folders,
                reply,
            } => self.delete(name, with_folders, Some(reply)),
            Job::Subscribe {
                connection,
                part,
                turns,
                to,
            } => match self.open() {
                Ok(open) => open.subscribe(connection, part, turns, to),
                Err(fault) => to.refuse(fault),
            },
            Job::Unsubscribe {
                connection, part, ..
            } => {
                if let Some(open) = &self.open {
                    self.host.hub.detach(connection, open.channel(part));
                }
            }
            Job::Act {
                part,
                action,
                connection,
                origin,
                zone,
                answer,
            } => {
                let done = match self.open() {
                    Ok(open) => {
                        open.note_zone(&action, zone.as_deref());
                        open.carry_out(part, *action, origin, connection, by)
                    }
                    Err(fault) => Err(fault.into()),
                };
                self.answer(answer, done);
            }
            Job::UseModel {
                model,
                by_agent,
                reply,
            } => {
                let done = match self.open() {
                    Ok(open) => open.use_model(&model, by_agent),
                    Err(fault) => Err(fault.into()),
                };
                self.answer(Answer::Reply(reply), done);
            }
            Job::MoveTo(folder, reply) => {
                let done = match self.open() {
                    Ok(open) => open.move_to(folder.as_deref()),
                    Err(fault) => Err(fault.into()),
                };
                self.answer(Answer::Reply(reply), done);
            }
            Job::AllowAll {
                on,
                call,
                for_all_runs,
                reply,
            } => {
                let done = match self.open() {
                    Ok(open) => open.allow_all(on, call.as_deref(), for_all_runs, by),
                    Err(fault) => Err(fault.into()),
                };
                self.answer(Answer::Reply(reply), done);
            }
            Job::AddFile(piece, reply) => {
                reply.send(self.open().and_then(|open| open.add_file(&piece)));
            }
            Job::StopBackground { call, why, reply } => {
                let done = self.open();
                let done = done.and_then(|open| open.stop_background(call, why));
                self.answer(Answer::Reply(reply), done.map_err(Trouble::from));
            }
            Job::ReadBackground(call, reply) => {
                reply.send(self.open().and_then(|open| open.read_background(call)));
            }
            // If it's open, that comes after every job.
            Job::RunningChanged => {
                let is_running = || !self.host.extensions.all.running(self.id).is_empty();
                if self.open.is_none() && self.coming.is_none() && is_running() {
                    let _ = self.open();
                }
            }
            Job::Then(work) => work(),
            Job::Where(work) => {
                let open = self.open();
                work(open.map(|open| open.whereabouts()));
            }
            Job::GiveWork(wish) => self.give_work(wish),
            Job::MayAsk { work, answer } => {
                let _ = answer.send(self.may_ask(work));
            }
            Job::Spent(input) => match self.open() {
                Ok(open) => open.report(input),
                Err(fault) => {
                    let session = self.id;
                    tracing::warn!(%session, "couldn't save what an agent has asked: {}", fault.message);
                }
            },
            Job::HearOfOthers(news) => {
                // If it doesn't exist any more, nobody looks at it either.
                if let Ok(open) = self.open() {
                    open.hear_of_others(news);
                }
            }
            Job::Prompt { prompt, answer } => {
                let done = match self.open() {
                    Ok(open) => {
                        open.note_taken();
                        open.user_has_spoken();
                        open.take_prompt(prompt, by)
                    }
                    Err(fault) => Err(fault.into()),
                };
                self.answer(answer, done);
            }
            Job::Run(job) => self.do_run(*job),
            Job::About(call, answer) => {
                let about = self.open().map(|open| open.about(call));
                let _ = answer.send(about);
            }
            Job::Keep { repeats } => {
                if let Ok(open) = self.open() {
                    open.note_taken();
                    if repeats {
                        open.stay_in_list();
                    }
                }
            }
            Job::TidyUp { is_outdated } => self.tidy_up(is_outdated),
            Job::Forget(name) => {
                if self.is_forgettable() && !self.host.has_last_files(self.id) {
                    self.delete(name, Vec::new(), None);
                }
            }
            Job::Outdated => {
                if self.open.as_ref().is_some_and(Open::may_be_replaced) {
                    self.expect(0);
                }
            }
            // If this has tried it before in vain, clients still see that.
            Job::Imported => {
                if self.coming.as_ref().is_some_and(Coming::has_failed) {
                    self.has_arrived(Ok(()));
                }
            }
            Job::Arrived(Arrival::Progress(progress)) => {
                if let Some(coming) = &mut self.coming {
                    coming.show_progress(progress);
                }
            }
            Job::Arrived(Arrival::Recent(recent)) => {
                if let Some(coming) = &mut self.coming {
                    coming.show_recent(recent);
                }
            }
            Job::Arrived(Arrival::Done(imported)) => self.has_arrived(imported),
            Job::StarterChanged if self.open.is_none() && self.coming.is_none() => {
                self.host.imports.tell_closed(&self.host, self.id);
            }
            // These are only for what comes before or follows after every job.
            Job::ModelsChanged | Job::AllowAllChanged | Job::StarterChanged => {}
            Job::KeepingChanged => {
                if let Some(open) = &mut self.open {
                    open.look_at_keeping();
                }
            }
            Job::LookAtChange => self.look_at_change(),
            Job::StopAsking => {
                if let Some(open) = &mut self.open {
                    open.stop_asking();
                }
            }
            Job::Left { client, connection } => {
                if let Some(open) = &mut self.open {
                    open.client_left(&client, connection);
                }
            }
            Job::Report(input) => {
                if let Some(open) = &mut self.open {
                    open.report(input);
                }
            }
            Job::Advised {
                request,
                notes,
                news,
            } => {
                if let Some(open) = &mut self.open {
                    open.take_advice(request, notes, news);
                }
            }
            Job::Output(call) => {
                if let Some(open) = &mut self.open {
                    open.has_output(call);
                }
            }
            Job::Found(found) => {
                if let Some(open) = &mut self.open {
                    open.take_found(found);
                }
            }
            Job::WaitForChanges { turn, answer } => {
                // If it can't be opened, dropping this says so.
                if let Ok(open) = self.open() {
                    open.wait_for_changes(turn, answer);
                }
            }
            Job::ShowChanges { call, answer } => {
                // Otherwise, everything is saved. Dropping the sender says so.
                let is_running = |open: &&Open| open.agent.agent().turn().is_some();
                if let Some(open) = self.open.as_ref().filter(is_running) {
                    let answer = move |found| _ = answer.send(found);
                    open.changes.watcher.show(call, answer);
                }
            }
            Job::Place { call, answer } => {
                if let Ok(open) = self.open() {
                    let place = open.place(RequestId::new(), None);
                    let is_allowed = open.allowed.is_some() || open.agent.agent().is_approved(call);
                    let _ = answer.send((place, is_allowed));
                }
            }
            Job::Undone { done, answer } => {
                if let Ok(open) = self.open() {
                    let _ = answer.send(open.has_undone(*done));
                }
            }
            Job::TakeBack { grant, answer } => {
                let _ = answer.send(self.find_taken_back(grant));
            }
            Job::TrustChanged => {
                if let Some(open) = &mut self.open {
                    open.has_old_instructions = true;
                }
            }
            // It goes on by itself when the session is here.
            Job::GoOn { .. } if self.coming.is_some() => {}
            Job::GoOn { failures } => match self.open().map(drop) {
                Ok(()) => {}
                // Nobody will ever look after what's left of it.
                Err(fault) if fault.code == ahp::SESSION_NOT_FOUND => {
                    for call in self.host.ongoing.of(self.id) {
                        self.host.ongoing.stop(call);
                        self.host.ongoing.forget(call);
                    }
                    self.host.ongoing.release_build_servers(self.id);
                }
                Err(fault) => {
                    let session = self.id;
                    tracing::error!(%session, "couldn't go on with a session: {}", fault.message);
                    self.go_on_later(failures + 1);
                }
            },
            Job::LetGo(answer) => {
                if let Some(open) = &mut self.open {
                    open.let_go();
                    self.letting_go = Some(answer);
                }
            }
            Job::Stop => {
                self.coming = None;
                if let Some(open) = &mut self.open {
                    open.report(Input::Hold);
                    // What has moved goes on.
                    let _ = open.stop_background(None, Stopped::HostEnds);
                    open.interrupt(Input::Interrupt);
                    self.ending = Some((Ending::Stop, Instant::now() + LONGEST_END));
                }
            }
        }
    }

    fn look_at_change(&mut self) {
        if self.ending.is_some() || self.coming.is_some() {
            return;
        }
        let has_news = {
            let memory = self.host.remembered.get();
            !self.host.handover.notes(&memory, self.id).is_empty()
        };
        // A session that's closed looks at it when it's opened. But the news shouldn't get lost.
        if self.open.is_none() && has_news {
            if let Err(error) = self.open_it() {
                tracing::warn!(session = %self.id, %error, "couldn't tell an agent how a change went");
            }
        } else if let Some(open) = &mut self.open {
            open.look_at_change();
        }
    }

    fn find_taken_back(&mut self, grant: GrantId) -> TakenBack {
        // If it's just being imported, nobody has worked with it here yet. What waits for that finds
        // out by itself.
        if self.coming.is_none() && !matches!(self.ending, Some((Ending::Delete { .. }, _))) {
            match self.open_it() {
                // The same goes for an import that nobody waits for.
                Ok(()) | Err(StoreError::NotFound | StoreError::AlreadyOpen) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(self.taken_back.remove(&grant))
    }

    /// Nobody would notice that an agent has stopped in the middle of its work.
    fn go_on_later(&self, failures: u32) {
        let (host, id) = (self.host.clone(), self.id);
        let pause = Duration::from_secs(1 << failures.min(10)).min(LONGEST_PAUSE);
        self.host.work.spawn(async move {
            tokio::time::sleep(pause).await;
            if !host.stop.is_cancelled() {
                host.sessions.send(&host, id, Job::GoOn { failures });
            }
        });
    }

    fn open(&mut self) -> Result<&mut Open, Fault> {
        if let Some((Ending::Delete { .. }, _)) = &self.ending {
            return Err(Fault::no_session());
        }
        if self.open.is_none() {
            if self.host.stop.is_cancelled() {
                return Err(Fault::internal("The host is about to end."));
            }
            self.open_it()?;
        }
        self.open.as_mut().ok_or_else(Fault::no_session)
    }

    /// Opens the session, unless it's open already.
    fn open_it(&mut self) -> Result<(), StoreError> {
        if self.open.is_some() {
            return Ok(());
        }
        let host = &self.host;
        let blank = host.setup(None);
        let alive = host.ongoing.of(self.id);
        let (agent, output) = host
            .store
            .session_with(self.id, blank, now(), alive.clone())?;
        tracing::debug!(session = %self.id, lost = output.events.len(), "opened a session");
        let mut open = Open::new(host.clone(), agent, self.reports.clone())?;
        // What clients see comes from the disk, so it already has the events.
        open.act(output.actions);
        open.follow(&alive);
        open.go_on_watching(&alive);
        self.taken_back.extend(open.take_back());
        // Before the agent goes on.
        if open.marks.runs_of().is_some() {
            // Right after the start, nobody knows yet what the user has said about its automation.
            open.host.automations.shown.wait();
        }
        open.look_at_allow_all();
        open.look_at_change();
        self.host.sessions.remember(self.id, open.summary.clone());
        self.open = Some(open);
        Ok(())
    }

    fn create(&mut self, new: Create) -> Result<(), Fault> {
        let Create {
            name,
            folder,
            client,
            title,
            model,
            run,
            zone,
            started_by,
            chain,
            sent_from,
            like,
            may_lack_folder,
        } = new;
        let host = self.host.clone();
        if self.open.is_some() || self.coming.is_some() || host.imports.knows(self.id) {
            return Err(StoreError::AlreadyExists.into());
        }
        if host.stop.is_cancelled() {
            return Err(Fault::internal("The host is about to end."));
        }
        // For the first list of models, that can take long.
        let model = match model {
            Which::Last => host.default_model()?,
            Which::LastOf(source) => host.usual_model_of(source.as_deref())?,
            Which::This(model) => model,
        };
        let chat = match &folder {
            None => Some(host.new_chat_folder()?),
            Some(_) => None,
        };
        let of_chat = || chat.as_ref().map(|chat| chat.path().to_owned());
        let folder = folder.or_else(of_chat).unwrap_or_default();
        let real = files::real_path(&folder).ok();
        let folder = match real.filter(|folder| folder.is_dir()) {
            Some(folder) => folder,
            None if may_lack_folder => folder,
            None => {
                let folder = folder.display();
                return Err(Fault::invalid(format!("There's no folder {folder}.")));
            }
        };
        let new = NewSession {
            id: self.id,
            title,
            folder: folder.clone(),
            model,
        };
        // Until others can see that this one has the folder.
        let kept = match may_lack_folder {
            true => None,
            false => host.chats.keep(&folder)?,
        };
        let created = host.store.create(new, host.setup(None), now());
        drop(kept);
        let sent_from = match &started_by {
            Some(agent) => host.sent_from(agent.session.as_deref(), &folder),
            None => sent_from,
        };
        let mut marks = Marks {
            name: Some(name).filter(|name| names::is_special(name)),
            // Until the run has something to say, there's nothing in here for the user.
            read: run.is_some(),
            chat_read: run.is_some(),
            run,
            zone,
            started_by,
            chain,
            sent_from,
            allow_all: like.said,
            allow_all_in_run: like.in_run,
            ..Marks::default()
        };
        host.chats.mark(&mut marks, &folder, Vec::new());
        if matches!(created, Err(StoreError::AlreadyExists)) {
            self.mark_again(marks)?;
            return Err(StoreError::AlreadyExists.into());
        }
        let mut agent = created?;
        if let Some(chat) = chat {
            chat.keep();
        }
        agent.set_extra(Marks::KEY, Some(marks.to_json()), Care::Sync)?;
        let mut open = Open::new(host.clone(), agent, self.reports.clone())?;
        open.look_at_allow_all();
        open.look_at_change();
        if let Some((client, connection)) = client {
            open.client_joined(&client, connection);
        }
        let params = SessionAddedParams {
            channel: ROOT_RESOURCE_URI.into(),
            summary: open.summary.clone(),
        };
        host.sessions.remember(self.id, open.summary.clone());
        self.open = Some(open);
        host.hub
            .notify(ROOT_RESOURCE_URI, "root/sessionAdded", &params);
        host.root.count_sessions(&host.hub, 1);
        Ok(())
    }

    /// If a host dies right after it has saved a new session, its special name is missing, and who has started
    /// it.
    fn mark_again(&mut self, new: Marks) -> Result<(), Fault> {
        let open = self.open()?;
        let has_no_name = new.name.is_some() && open.marks.name.is_none();
        let has_no_starter = new.started_by.is_some() && open.marks.started_by.is_none();
        if has_no_name || has_no_starter {
            open.marks.name = new.name;
            open.marks.started_by = new.started_by;
            open.marks.chain = new.chain;
            open.marks.sent_from = new.sent_from;
            let marks = open.marks.to_json();
            let saved = open.agent.set_extra(Marks::KEY, Some(marks), Care::Sync);
            // All names in there are made from this one. And if it isn't saved, whoever tries again
            // has to get here again.
            self.open = None;
            saved?;
            self.open()?;
        }
        Ok(())
    }

    fn answer(&mut self, answer: Answer, done: Result<Accepted, Trouble>) {
        if let Some(open) = &mut self.open {
            // Whoever gets an answer has already heard everything that follows from it.
            open.sync();
            if let Err(Trouble::NotSaved) = done {
                return open.answer_later(answer);
            }
        }
        let done = done.map_err(|trouble| match trouble {
            Trouble::Refused(fault) => fault,
            Trouble::NotSaved => Fault::internal("The session was closed before this was saved."),
        });
        answer.send(&self.host.hub, done);
    }

    // The end.

    fn go_on_letting_go(&mut self) {
        if self.letting_go.is_none() {
            return;
        }
        let calls = self.open.as_ref().and_then(Open::on_their_own);
        if let Some(calls) = calls
            && let Some(answer) = self.letting_go.take()
        {
            // Nobody may wait for it any more.
            let _ = answer.send(calls);
        }
    }

    fn delete(&mut self, name: String, with_folders: Vec<PathBuf>, reply: Option<Reply>) {
        let wish = Deletion {
            by: self.by,
            with_folders,
            reply,
        };
        if let Some((Ending::Delete { wishes, .. }, _)) = &mut self.ending {
            return wishes.push(wish);
        }
        if let Some(open) = &mut self.open {
            // If deleting fails, the agent mustn't go on as if nothing had happened.
            open.report(Input::Hold);
            let _ = open.stop_background(None, Stopped::ByUser);
            if let Some(turn) = open.agent.agent().turn() {
                open.interrupt(Input::Stop { turn });
            }
        }
        let ending = Ending::Delete {
            name,
            wishes: vec![wish],
        };
        self.ending = Some((ending, Instant::now() + LONGEST_END));
    }

    fn go_on_ending(&mut self) {
        let is_at_rest = match (&self.open, &self.ending) {
            // Programs of extensions have a moment to clean up.
            (Some(open), Some((Ending::Stop, _))) => {
                open.is_at_rest() && open.is_saved() && !open.has_running()
            }
            (Some(open), _) => open.is_at_rest(),
            (None, _) => true,
        };
        let is_ready = |(_, until): &mut (Ending, Instant)| is_at_rest || *until <= Instant::now();
        let Some((ending, _)) = self.ending.take_if(is_ready) else {
            return;
        };
        if !is_at_rest {
            tracing::warn!(session = %self.id, "closed a session although something is running");
        }
        if let Some(open) = self.open.take() {
            open.changes.close();
        }
        let Ending::Delete { name, wishes } = ending else {
            return;
        };
        let info = self.host.store.read(self.id).and_then(|it| it.info()).ok();
        self.host.ongoing.release_build_servers(self.id);
        let host = self.host.clone();
        // Whoever can't decide anything here any more can't agree to this either.
        let agree = wishes.iter().filter(|it| host.devices.check(it.by).is_ok());
        let agreed: Vec<&PathBuf> = agree.flat_map(|it| &it.with_folders).collect();
        let leave = host.take_leave(self.id, &agreed);
        // They can have something open in there, also those of other sessions.
        #[cfg(windows)]
        {
            let scratch = host.store.scratch_path(self.id);
            let all = [&*scratch].into_iter().chain(leave.folders());
            host.ongoing.free(all);
        }
        let deleted = leave.prepare().and_then(|()| self.delete_now());
        leave.end(deleted.is_ok());
        let lost = info.map(|info| Lost {
            sent_from: Marks::of(&info).sent_from,
            is_chat: host.chats.find(&info.folder).is_some(),
            folder: Some(info.folder).filter(|folder| !folder.as_os_str().is_empty()),
        });
        if let Some(coming) = self.coming.take() {
            for job in coming.end(deleted.is_ok()) {
                self.do_now(job);
            }
        }
        if deleted.is_ok() {
            self.tell_deleted(&name, lost.unwrap_or_default());
            self.host.extensions.forget_session(&self.host.hub, &name);
        }
        for reply in wishes.into_iter().filter_map(|it| it.reply) {
            reply.send(deleted.clone().map(|()| Value::Null));
        }
    }

    fn delete_now(&self) -> Result<(), Fault> {
        let (store, imports) = (&self.host.store, &self.host.imports);
        // This comes first. Otherwise the next import could bring the session back.
        let is_known = imports.leave_out(store, self.id);
        let is_known = is_known.map_err(|error| Fault::internal(error.to_string()))?;
        let deleted = store.delete(self.id);
        self.host.said.forget(self.id);
        match deleted {
            Ok(()) => Ok(()),
            // It was never imported.
            Err(StoreError::NotFound) if is_known => Ok(()),
            // Somebody has asked twice.
            Err(StoreError::NotFound) => Err(StoreError::NotFound.into()),
            Err(error) => {
                if is_known {
                    imports.take_back(self.id);
                }
                Err(error.into())
            }
        }
    }

    /// `lost` is where it was, for whatever has to go on somewhere else.
    fn tell_deleted(&self, name: &str, lost: Lost) {
        let host = &self.host;
        host.sessions.forget(self.id);
        host.notices.set(host, self.id, None);
        let to = Whereabouts::Nowhere(lost);
        host.automations.has_moved(name, to);
        let (session, chat) = (names::session_uri(name), names::chat_uri(name));
        let gone = StateAction::SessionChatRemoved(SessionChatRemovedAction { chat: chat.clone() });
        host.hub.publish(&session, &gone, None);
        host.hub.close(&session);
        host.hub.close(&chat);
        for branch in host.hub.channels_below(&names::branches_of(name)) {
            host.hub.close(&branch);
        }
        let params = SessionRemovedParams {
            channel: ROOT_RESOURCE_URI.into(),
            session,
        };
        host.hub
            .notify(ROOT_RESOURCE_URI, "root/sessionRemoved", &params);
        host.root.count_sessions(&host.hub, -1);
    }
}

impl Open {
    fn subscribe(
        &self,
        connection: ConnectionId,
        part: Part,
        turns: Option<usize>,
        to: Subscriber,
    ) {
        let host = self.host.clone();
        let channel = self.channel(part);
        let Some(place) = host.hub.attach(connection, channel) else {
            return;
        };
        let mut snapshot = Snapshot {
            resource: channel.to_owned(),
            state: match part {
                Part::Session => SnapshotState::Session(Box::new(self.state.clone())),
                Part::Chat => SnapshotState::Chat(Box::new(self.chat.clone())),
            },
            from_seq: i64::try_from(place.number).unwrap_or(i64::MAX),
        };
        let id = self.id;
        host.clone().work.spawn_blocking(move || {
            if let SnapshotState::Chat(chat) = &mut snapshot.state {
                let limit = turns.map_or(Limit::EVERYTHING, |turns| Limit {
                    turns: turns.saturating_sub(chat.turns.len()),
                    ..Limit::PAGE
                });
                let oldest = chat.turns.first().map(|turn| turn.id.clone());
                let oldest = oldest.or(chat.active_turn.as_ref().map(|turn| turn.id.clone()));
                if let Some(oldest) = oldest {
                    add_older_turns(&host, id, chat, &oldest, limit);
                }
                let oldest = chat.turns.first().map(|turn| turn.id.clone());
                let oldest = oldest.or(chat.active_turn.as_ref().map(|turn| turn.id.clone()));
                host.hub.set_oldest_turn(&place, &snapshot.resource, oldest);
            }
            to.send(snapshot, place);
        });
    }
}

fn add_older_turns(
    host: &Host,
    id: SessionId,
    chat: &mut ahp_types::state::ChatState,
    oldest: &str,
    limit: Limit,
) {
    let before = Some(names::prompt_id(oldest));
    let page = host.store.read(id);
    let page = page.and_then(|reader| history::page(&reader, id.into(), before, limit));
    match page {
        Ok(mut page) => {
            page.turns.append(&mut chat.turns);
            chat.turns = page.turns;
            let first = chat.turns.first().map_or(oldest, |turn| &turn.id);
            chat.turns_next_cursor = page.has_older.then(|| history::cursor(first));
        }
        Err(error) => {
            // The newest turn is better than nothing, and the client can ask for the others.
            tracing::error!(session = %id, %error, "couldn't read older turns");
            chat.turns_next_cursor = Some(history::cursor(oldest));
        }
    }
}
