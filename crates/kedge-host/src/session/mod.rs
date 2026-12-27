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
    common::{ROOT_RESOURCE_URI, Uri},
    errors::ahp_error_codes as ahp,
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

pub use self::{carry_out::Part, open::now};
use self::{
    carry_out::{Accepted, Trouble},
    open::Open,
    summary::Marks,
};
use crate::{
    history::{self, Limit},
    host::Host,
    hub::{ConnectionId, Hub, Place, Reply},
    names,
    rpc::Fault,
    sessions::{Inbox, Pulse},
};

/// A session that nobody watches is closed after this long without work.
const LINGER: Duration = Duration::from_secs(60);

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
    Unsubscribe {
        connection: ConnectionId,
        part: Part,
    },
    /// An action of a client.
    Act {
        part: Part,
        action: Box<StateAction>,
        connection: ConnectionId,
        origin: ActionOrigin,
        answer: Answer,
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
    /// The agent may have something left to do. Counts how often that didn't work.
    GoOn {
        failures: u32,
    },
    /// The host ends. The agent goes on when it starts again.
    Stop,
}

/// Who gets the state of a channel.
pub enum Subscriber {
    /// AHP's `subscribe`.
    One(Reply),
    /// AHP's `initialize` and `reconnect` collect several before they answer.
    Several(oneshot::Sender<(Snapshot, Place)>),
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
            Self::Several(collector) => {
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
    /// AHP's `dispatchAction` has no answer. If something is refused, the action comes back.
    Rejection {
        connection: ConnectionId,
        channel: Uri,
        action: Box<StateAction>,
        origin: ActionOrigin,
    },
}

impl Answer {
    pub fn send(self, hub: &Hub, done: Result<Accepted, Fault>) {
        match self {
            Self::Reply(reply) => reply.send(done.map(|accepted| Dispatched {
                already: accepted == Accepted::Already,
            })),
            Self::Rejection {
                connection,
                channel,
                action,
                origin,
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
                open.answer_late_ones();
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
            Job::Unsubscribe { connection, part } => {
                if let Some(open) = &self.open {
                    self.host.hub.detach(connection, open.channel(part));
                }
            }
            Job::Act {
                part,
                action,
                connection,
                origin,
                answer,
            } => {
                let done = match self.open() {
                    Ok(open) => open.carry_out(part, *action, origin, connection),
                    Err(fault) => Err(fault.into()),
                };
                self.answer(answer, done);
            }
            Job::UseModel(model, reply) => {
                let done = match self.open() {
                    Ok(open) => open.use_model(&model),
                    Err(fault) => Err(fault.into()),
                };
                self.answer(Answer::Reply(reply), done);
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
            Job::TrustChanged => {
                if let Some(open) = &mut self.open {
                    open.has_old_instructions = true;
                }
            }
            Job::GoOn { failures } => {
                if let Err(fault) = self.open()
                    && fault.code != ahp::SESSION_NOT_FOUND
                {
                    let session = self.id;
                    tracing::error!(%session, "couldn't go on with a session: {}", fault.message);
                    self.go_on_later(failures + 1);
                }
            }
            Job::Stop => {
                if let Some(open) = &mut self.open {
                    open.report(Input::Hold);
                    open.interrupt(Input::Interrupt);
                    self.ending = Some((Ending::Stop, Instant::now() + LONGEST_END));
                }
            }
        }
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
            let host = &self.host;
            let blank = host.setup("".into());
            let (agent, output) = host.store.session(self.id, blank, now())?;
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
        if host.stop.is_cancelled() {
            return Err(Fault::internal("The host is about to end."));
        }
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
        let created = host.store.create(new, host.setup("".into()), now());
        if matches!(created, Err(StoreError::AlreadyExists)) {
            self.name_again(&name)?;
        }
        let mut agent = created?;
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

    /// If a host dies right after it has saved a new session, the special name is missing.
    fn name_again(&mut self, name: &str) -> Result<(), Fault> {
        let open = self.open()?;
        if names::is_special(name) && open.marks.name.is_none() {
            open.marks.name = Some(name.to_owned());
            let marks = open.marks.to_json();
            let saved = open.agent.set_extra(Marks::KEY, Some(marks));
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

    fn delete(&mut self, name: String, reply: Reply) {
        if let Some((Ending::Delete { replies, .. }, _)) = &mut self.ending {
            replies.push(reply);
            return;
        }
        if let Some(open) = &mut self.open {
            // If deleting fails, the agent mustn't go on as if nothing had happened.
            open.report(Input::Hold);
            if let Some(turn) = open.agent.agent().turn() {
                open.interrupt(Input::Stop { turn });
            }
        }
        let until = Instant::now() + LONGEST_END;
        let replies = vec![reply];
        self.ending = Some((Ending::Delete { name, replies }, until));
    }

    fn go_on_ending(&mut self) {
        let is_at_rest = match (&self.open, &self.ending) {
            (Some(open), Some((Ending::Stop, _))) => open.is_at_rest() && open.is_saved(),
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
