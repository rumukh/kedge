//! The thread of a session.
//!
//! Each open session has one. It owns the agent and does one [`Job`] after the other, so nothing
//! in here needs a lock, and a slow disk only holds up the one session that writes to it.

mod carry_out;
mod open;
pub mod summary;
mod work;

use std::{
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

use ahp_types::{
    actions::{ActionOrigin, SessionChatRemovedAction, StateAction},
    commands::SubscribeResult,
    common::ROOT_RESOURCE_URI,
    notifications::{SessionAddedParams, SessionRemovedParams},
    state::{ModelSelection, SessionActiveClient, Snapshot, SnapshotState},
};
use kedge_core::{
    agent::Input,
    id::{ExecutionId, SessionId},
};
use kedge_link::{extension::Dispatched, files};
use kedge_store::{NewSession, StoreError};
use serde_json::Value;
use tokio::sync::oneshot;

use self::{carry_out::Accepted, open::Open, summary::Marks};
pub use self::{carry_out::Part, open::now};
use crate::{
    history::{self, Limit},
    host::Host,
    hub::{ConnectionId, Hub, Reply},
    names,
    rpc::Fault,
    sessions::{Inbox, Pulse},
};

/// A session that nobody watches is closed after this long without work.
const LINGER: Duration = Duration::from_secs(60);

/// How long a session may take to stop everything before it's closed all the same. Agents give up
/// a little earlier.
const LONGEST_END: Duration = Duration::from_secs(25);

pub enum Job {
    Create {
        name: String,
        /// `None` means the user's home folder.
        folder: Option<PathBuf>,
        client: Option<(SessionActiveClient, ConnectionId)>,
        reply: Reply,
    },
    Delete {
        name: String,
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
    /// An action of a client. Without a `reply`, a refusal goes out as an action, too.
    Act {
        part: Part,
        action: Box<StateAction>,
        connection: ConnectionId,
        origin: ActionOrigin,
        reply: Option<Reply>,
    },
    UseModel(ModelSelection, Reply),
    /// A client that took part in the session has gone.
    Left {
        client: String,
        connection: ConnectionId,
    },
    /// From a model or a tool.
    Report(Input),
    /// A running call has printed something.
    Output(ExecutionId),
    /// The user trusts other folders now.
    TrustChanged,
    /// The agent may have something left to do.
    GoOn,
    /// The host ends. The agent goes on when it starts again.
    Stop,
}

/// Who gets the state of a channel.
pub enum Subscriber {
    /// AHP's `subscribe`.
    One(Reply),
    /// AHP's `initialize` and `reconnect` collect several before they answer.
    Several(oneshot::Sender<Option<Snapshot>>),
}

impl Subscriber {
    /// Not on the thread of the session, because writing a long chat as JSON takes a while.
    pub fn send(self, hub: &Hub, connection: ConnectionId, snapshot: Snapshot) {
        match self {
            Self::One(reply) => {
                let channel = snapshot.resource.clone();
                let answer = reply.into_frame(Ok(SubscribeResult {
                    snapshot: Some(snapshot),
                    flow_control: None,
                }));
                hub.deliver(connection, answer, [channel.as_str()]);
            }
            Self::Several(collector) => {
                let _ = collector.send(Some(snapshot));
            }
        }
    }

    pub fn refuse(self, fault: Fault) {
        match self {
            Self::One(reply) => reply.send(Err::<(), _>(fault)),
            Self::Several(collector) => {
                let _ = collector.send(None);
            }
        }
    }
}

/// Why a session is about to be closed.
enum Ending {
    /// The host ends.
    Stop,
    Delete {
        name: String,
        replies: Vec<Reply>,
    },
}

pub struct Actor {
    /// Goes first, so that the session is closed before anyone else tries to open it.
    open: Option<Open>,
    host: Arc<Host>,
    id: SessionId,
    inbox: Receiver<Job>,
    /// For the work that this session starts.
    reports: Inbox,
    ending: Option<(Ending, Instant)>,
    last_job: Instant,
}

impl Actor {
    pub fn new(host: Arc<Host>, id: SessionId, inbox: Receiver<Job>, reports: Inbox) -> Self {
        Self {
            open: None,
            host,
            id,
            inbox,
            reports,
            ending: None,
            last_job: Instant::now(),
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
            match job {
                Ok(job) => {
                    pulse.start();
                    self.last_job = Instant::now();
                    self.do_job(job);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if let Some(open) = &mut self.open {
                open.on_time();
                open.sync();
            }
            self.go_on_ending();
            pulse.end();
            if self.may_leave() {
                self.open = None;
                if sessions.leave(self.id) {
                    return;
                }
            }
        }
    }

    fn next_time(&self) -> Option<Instant> {
        let open = self.open.as_ref()?;
        let end = self.ending.as_ref().map(|(_, until)| *until);
        let leave = open.is_idle().then(|| self.last_job + LINGER);
        // A session that's watched looks again now and then, because nobody tells it when the
        // last client leaves.
        let leave = leave.map(|at| at.max(Instant::now() + LINGER / 10));
        end.into_iter().chain(leave).chain(open.next_time()).min()
    }

    fn may_leave(&self) -> bool {
        match &self.open {
            None => true,
            Some(open) => {
                open.is_idle()
                    && self.last_job.elapsed() >= LINGER
                    && self.ending.is_none()
                    && !open.is_watched()
            }
        }
    }

    fn do_job(&mut self, job: Job) {
        match job {
            Job::Create {
                name,
                folder,
                client,
                reply,
            } => {
                let created = self.create(name, folder, client);
                reply.send(created.map(|()| Value::Null));
            }
            Job::Delete { name, reply } => self.delete(name, reply),
            Job::Subscribe {
                connection,
                part,
                turns,
                to,
            } => match self.open() {
                Ok(open) => open.subscribe(connection, part, turns, to),
                Err(fault) => to.refuse(fault),
            },
            Job::Act {
                part,
                action,
                connection,
                origin,
                reply,
            } => self.carry_out(part, &action, connection, &origin, reply),
            Job::UseModel(model, reply) => {
                let used = self.open().and_then(|open| {
                    let used = open.use_model(&model);
                    open.sync();
                    used
                });
                reply.send(used.map(dispatched));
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
            Job::Output(call) => {
                if let Some(open) = &mut self.open {
                    open.has_output(call);
                }
            }
            // The next look at the session finds out.
            Job::TrustChanged => {}
            Job::GoOn => {
                if let Err(fault) = self.open() {
                    let session = self.id;
                    tracing::error!(%session, "couldn't go on with a session: {}", fault.message);
                }
            }
            Job::Stop => {
                if let Some(open) = &mut self.open {
                    open.report(Input::Hold);
                    open.report(Input::Interrupt);
                    self.ending = Some((Ending::Stop, Instant::now() + LONGEST_END));
                }
            }
        }
    }

    fn open(&mut self) -> Result<&mut Open, Fault> {
        if let Some((Ending::Delete { .. }, _)) = &self.ending {
            return Err(Fault::no_session());
        }
        if self.open.is_none() {
            if self.host.stop.is_cancelled() {
                return Err(Fault::internal("The host is about to end."));
            }
            let host = &self.host;
            let blank = host.setup(None);
            let (mut agent, output) = host.store.session(self.id, blank, now())?;
            agent.set_setup(host.setup(Some(&agent.info().folder)));
            tracing::debug!(session = %self.id, lost = output.events.len(), "opened a session");
            let mut open = Open::new(host.clone(), agent, self.reports.clone())?;
            // What clients see comes from the disk, so it already has the events.
            open.act(output.actions);
            open.report(Input::Release);
            self.host.sessions.remember(self.id, open.summary.clone());
            self.open = Some(open);
        }
        self.open.as_mut().ok_or_else(Fault::no_session)
    }

    fn create(
        &mut self,
        name: String,
        folder: Option<PathBuf>,
        client: Option<(SessionActiveClient, ConnectionId)>,
    ) -> Result<(), Fault> {
        if self.open.is_some() {
            return Err(StoreError::AlreadyExists.into());
        }
        let host = self.host.clone();
        let folder = folder.or_else(std::env::home_dir);
        let folder = folder.ok_or_else(|| Fault::invalid("The session needs a folder."))?;
        let folder = files::real_path(&folder)
            .ok()
            .filter(|folder| folder.is_dir())
            .ok_or_else(|| Fault::invalid(format!("There's no folder {}.", folder.display())))?;
        let new = NewSession {
            id: self.id,
            title: String::new(),
            folder: folder.clone(),
            model: host.default_model()?,
        };
        let mut agent = host.store.create(new, host.setup(Some(&folder)), now())?;
        if names::is_special(&name) {
            let marks = Marks {
                name: Some(name),
                ..Marks::default()
            };
            agent.set_extra(Marks::KEY, Some(marks.to_json()))?;
        }
        let mut open = Open::new(host.clone(), agent, self.reports.clone())?;
        open.report(Input::Release);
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

    fn carry_out(
        &mut self,
        part: Part,
        action: &StateAction,
        connection: ConnectionId,
        origin: &ActionOrigin,
        reply: Option<Reply>,
    ) {
        let done = match self.open() {
            Ok(open) => {
                let done = open.carry_out(part, action, origin, connection);
                // Whoever gets an answer has already heard everything that follows from it.
                open.sync();
                done
            }
            Err(fault) if reply.is_none() => {
                // AHP says to ignore this.
                tracing::debug!("ignored an action: {}", fault.message);
                return;
            }
            Err(fault) => Err(fault),
        };
        if let Some(reply) = reply {
            reply.send(done.map(dispatched));
            return;
        }
        let problem = match done {
            Ok(Accepted::Done) => return,
            Ok(Accepted::Already) => "This was already done.".to_owned(),
            Err(fault) => fault.message,
        };
        let Some(open) = &self.open else { return };
        let channel = match part {
            Part::Session => &open.session_uri,
            Part::Chat => &open.chat_uri,
        };
        let hub = &self.host.hub;
        hub.reject(connection, channel, action, origin, &problem);
    }

    // The end.

    fn delete(&mut self, name: String, reply: Reply) {
        if let Some((Ending::Delete { replies, .. }, _)) = &mut self.ending {
            replies.push(reply);
            return;
        }
        if let Some(open) = &mut self.open {
            // If deleting fails, the agent mustn't go on as if nothing had happened.
            open.report(Input::Hold);
            if let Some(turn) = open.agent.agent().turn() {
                open.report(Input::Stop { turn });
            }
        }
        let until = Instant::now() + LONGEST_END;
        let replies = vec![reply];
        self.ending = Some((Ending::Delete { name, replies }, until));
    }

    fn go_on_ending(&mut self) {
        let is_at_rest = self.open.as_ref().is_none_or(|open| {
            let agent = open.agent.agent();
            agent.is_at_rest() && open.marks_are_saved
        });
        let is_ready = |(_, until): &mut (Ending, Instant)| is_at_rest || *until <= Instant::now();
        let Some((ending, _)) = self.ending.take_if(is_ready) else {
            return;
        };
        if !is_at_rest {
            tracing::warn!(session = %self.id, "closed a session although something is running");
        }
        self.open = None;
        let Ending::Delete { name, replies } = ending else {
            return;
        };
        let deleted = self.host.store.delete(self.id).map_err(Fault::from);
        if deleted.is_ok() {
            self.tell_deleted(&name);
        }
        for reply in replies {
            reply.send(deleted.clone().map(|()| Value::Null));
        }
    }

    fn tell_deleted(&self, name: &str) {
        let host = &self.host;
        host.sessions.forget(self.id);
        let (session, chat) = (names::session_uri(name), names::chat_uri(name));
        let gone = StateAction::SessionChatRemoved(SessionChatRemovedAction { chat: chat.clone() });
        host.hub.publish(&session, &gone, None);
        host.hub.close(&session);
        host.hub.close(&chat);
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
        let channel = match part {
            Part::Session => &self.session_uri,
            Part::Chat => &self.chat_uri,
        };
        let Some(number) = host.hub.attach(connection, channel) else {
            return;
        };
        let mut snapshot = Snapshot {
            resource: channel.clone(),
            state: match part {
                Part::Session => SnapshotState::Session(Box::new(self.state.clone())),
                Part::Chat => SnapshotState::Chat(Box::new(self.chat.clone())),
            },
            from_seq: i64::try_from(number).unwrap_or(i64::MAX),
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
                host.hub
                    .set_oldest_turn(connection, &snapshot.resource, oldest);
            }
            to.send(&host.hub, connection, snapshot);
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
    let before = names::prompt_id(oldest);
    let page = host.store.read(id);
    let page = page.and_then(|reader| history::page(&reader, id, before, limit));
    match page {
        Ok(mut page) => {
            page.turns.append(&mut chat.turns);
            chat.turns = page.turns;
            if page.has_older {
                let first = chat.turns.first().map_or(oldest, |turn| &turn.id);
                chat.turns_next_cursor = Some(history::cursor(first));
            }
        }
        Err(error) => {
            // The newest turn is better than nothing, and the client can ask for the others.
            tracing::error!(session = %id, %error, "couldn't read older turns");
            chat.turns_next_cursor = Some(history::cursor(oldest));
        }
    }
}

fn dispatched(accepted: Accepted) -> Dispatched {
    Dispatched {
        already: accepted == Accepted::Already,
    }
}
