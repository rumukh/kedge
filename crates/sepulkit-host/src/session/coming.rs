//! A session that isn't here yet, or not all of it.
//!
//! If somebody opens a session of another program, it's imported before all others. Usually that
//! takes a moment. If it takes longer, clients see the end of the session until then. Whatever they
//! want in the meantime waits, and happens in the same order afterwards.

use std::{
    collections::{HashMap, VecDeque},
    ops::ControlFlow,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    time::{Duration, Instant},
};

use ahp::reducers::{apply_action_to_chat, apply_action_to_session};
use ahp_types::{
    actions::{
        ChatActivityChangedAction, PartialChatSummary, SessionActivityChangedAction,
        SessionChatAddedAction, SessionChatUpdatedAction, SessionMetaChangedAction, StateAction,
    },
    common::{JsonObject, Uri},
    state::{ChatState, SessionState, SessionSummary, Snapshot, SnapshotState},
};
use sepulkit_core::{
    agent::{Status, TurnEnd},
    id::SessionId,
};
use sepulkit_import::{ImportError, Progress, Recent, Source};
use sepulkit_link::extension::{self, ImportExtra, SessionExtra};
use tokio::sync::OwnedSemaphorePermit;
use tokio_util::sync::CancellationToken;

use super::{
    Answer, Job, Subscriber,
    carry_out::Part,
    summary::{self, CHAT_TITLE, Marks},
};
use crate::{
    history,
    host::Host,
    hub::{ConnectionId, Hub},
    names,
    rpc::Fault,
    sessions::Inbox,
    show,
};

/// In bytes. Up to this size, the import is about as fast as reading only the end.
const SMALL: u64 = 8 * 1024 * 1024;

/// If the import of a small session takes longer than this, clients still see its end first.
const PATIENCE: Duration = Duration::from_millis(250);

/// How often clients hear how far the import is.
const TELL_EVERY: Duration = Duration::from_secs(1);

pub struct Coming {
    host: Arc<Host>,
    id: SessionId,
    reports: Inbox,
    /// `None` as long as nobody has got anything.
    view: Option<View>,
    /// When to read the end of the session, if it isn't here by then.
    look_at: Option<Instant>,
    waiting: VecDeque<Job>,
    import: Option<CancellationToken>,
    /// Whether clients that have seen something of the session before will hear what's new.
    is_settled: bool,
}

/// What clients see of a session that isn't open.
pub struct View {
    pub session: Uri,
    pub chat: ChatState,
    pub state: SessionState,
    /// As it is in lists.
    pub summary: SessionSummary,
    /// The connections of `state.active_clients`.
    pub clients: HashMap<String, ConnectionId>,
    /// Whether `chat` has enough for somebody who sees it for the first time. If not, it's only for
    /// those who already have more.
    pub is_recent: bool,
}

/// News from the threads that work for this.
pub enum Arrival {
    Progress(Progress),
    /// `None` if it can't be shown.
    Recent(Option<Recent>),
    /// The import is over. If it didn't work, this says why.
    Done(Result<(), String>),
}

impl Coming {
    /// Starts the import. `size` is how much there is to import, in bytes. If clients have seen
    /// something of the session before, they go on seeing that.
    pub fn new(
        host: Arc<Host>,
        id: SessionId,
        reports: Inbox,
        size: u64,
        view: Option<View>,
    ) -> Self {
        host.imports.set_coming(id, true);
        let patience = if size > SMALL {
            Duration::ZERO
        } else {
            PATIENCE
        };
        let look_at = view.is_none().then(|| Instant::now() + patience);
        let mut coming = Self {
            host,
            id,
            reports,
            view,
            look_at,
            waiting: VecDeque::new(),
            import: None,
            is_settled: false,
        };
        coming.start();
        coming
    }

    /// Starts the import. If somebody else is at it, this waits for them.
    pub fn start(&mut self) {
        let stop = self.host.stop.child_token();
        self.import = Some(stop.clone());
        let (host, id, reports) = (self.host.clone(), self.id, self.reports.clone());
        self.host.work.spawn_blocking(move || {
            let mut told = Instant::now();
            let watch = |progress| {
                if told.elapsed() >= TELL_EVERY {
                    told = Instant::now();
                    reports.send(Job::Arrived(Arrival::Progress(progress)));
                }
                match stop.is_cancelled() {
                    true => ControlFlow::Break(()),
                    false => ControlFlow::Continue(()),
                }
            };
            let import = || host.imports.import(&host, id, watch);
            // Whoever waits for this must hear something in any case.
            let done = match catch_unwind(AssertUnwindSafe(import)) {
                Ok(Err(ImportError::Stopped)) if stop.is_cancelled() => return,
                Ok(done) => done.map_err(|error| error.to_string()),
                Err(_) => Err("Something in there is more than Sepulkit can handle.".into()),
            };
            reports.send(Job::Arrived(Arrival::Done(done)));
        });
    }

    /// Does a job, or keeps it until the session is here.
    pub fn take(&mut self, job: Job) {
        if self.import.is_none() {
            // The last attempt has failed. But now somebody wants it again.
            self.show_activity(Some(importing(None)));
            self.show_problem(None);
            self.look_at = self.view.is_none().then(|| Instant::now() + PATIENCE);
            self.start();
        }
        match (job, &self.view) {
            (
                Job::Subscribe {
                    connection,
                    part,
                    turns,
                    to,
                },
                Some(view),
            ) if view.is_recent => view.subscribe(&self.host, connection, part, turns, to),
            (job, _) => self.keep(job),
        }
    }

    /// Keeps a job until the session is here.
    pub fn keep(&mut self, job: Job) {
        self.waiting.push_back(job);
    }

    /// The client of this connection doesn't want to see this channel any more. That doesn't wait
    /// for anything else, because it may come back at any time.
    pub fn unsubscribe(
        &mut self,
        connection: ConnectionId,
        part: Part,
        permit: Option<OwnedSemaphorePermit>,
    ) {
        let is_its_wish = |job: &Job| match job {
            Job::Subscribe {
                connection: other,
                part: wanted,
                ..
            } => (*other, *wanted) == (connection, part),
            _ => false,
        };
        if self.waiting.iter().any(is_its_wish) {
            // It hasn't got yet what it doesn't want any more.
            return self.keep(Job::Unsubscribe {
                connection,
                part,
                _permit: permit,
            });
        }
        self.host.hub.detach(connection, &self.channel(part));
    }

    /// Only sessions of other programs have to be imported, and their names are always their IDs.
    fn channel(&self, part: Part) -> Uri {
        let name = self.id.to_string();
        match part {
            Part::Session => names::session_uri(&name),
            Part::Chat => names::chat_uri(&name),
        }
    }

    pub fn next_time(&self) -> Option<Instant> {
        self.look_at
    }

    /// Whether it doesn't go on by itself any more.
    pub fn has_failed(&self) -> bool {
        self.import.is_none()
    }

    pub fn on_time(&mut self) {
        if self.look_at.take_if(|at| *at <= Instant::now()).is_none() {
            return;
        }
        let (host, id, reports) = (self.host.clone(), self.id, self.reports.clone());
        self.host.work.spawn_blocking(move || {
            let recent = host.imports.recent(id);
            reports.send(Job::Arrived(Arrival::Recent(recent)));
        });
    }

    /// Whether nobody would miss it.
    pub fn may_leave(&self) -> bool {
        let hub = &self.host.hub;
        let is_watched =
            |view: &View| hub.is_watched(&view.chat.resource) || hub.is_watched(&view.session);
        self.import.is_none() && !self.view.as_ref().is_some_and(is_watched)
    }

    pub fn show_progress(&mut self, progress: Progress) {
        self.show_activity(Some(importing(Some(progress))));
    }

    fn show_activity(&mut self, activity: Option<String>) {
        if let Some(view) = &mut self.view {
            view.show_activity(&self.host.hub, activity);
        }
    }

    fn show_problem(&mut self, problem: Option<String>) {
        if let Some(view) = &mut self.view {
            view.show_problem(&self.host.hub, problem);
            let summary = view.summary.clone();
            self.host.sessions.remember(self.id, summary);
        }
    }

    /// Shows the end of the session to everyone who waits for that.
    pub fn show_recent(&mut self, recent: Option<Recent>) {
        if self.view.is_some() || self.import.is_none() {
            return;
        }
        let view = recent.and_then(|recent| View::new(&self.host, self.id, &recent));
        let Some(view) = view else {
            return;
        };
        // If this thread crashes, that's how others know who has to come back.
        let summary = view.summary.clone();
        self.host.sessions.remember(self.id, summary);
        self.view = Some(view);
        for job in std::mem::take(&mut self.waiting) {
            match job {
                Job::Subscribe { .. } => self.take(job),
                Job::Unsubscribe {
                    connection,
                    part,
                    _permit: permit,
                } => self.unsubscribe(connection, part, permit),
                job => self.waiting.push_back(job),
            }
        }
    }

    /// The import is over, and what it has brought can't be opened.
    pub fn fail(&mut self, fault: &Fault) {
        self.import = None;
        self.look_at = None;
        let problem = format!("This session couldn't be imported. {}", fault.message);
        self.show_activity(None);
        self.show_problem(Some(problem.clone()));
        let fault = Fault {
            message: problem,
            ..fault.clone()
        };
        for job in std::mem::take(&mut self.waiting) {
            match job {
                Job::Unsubscribe {
                    connection, part, ..
                } => {
                    self.host.hub.detach(connection, &self.channel(part));
                }
                job => job.refuse(&self.host.hub, &fault),
            }
        }
    }

    /// The session is open. Returns what clients have seen until now, so that they hear what's
    /// different, and what they want.
    pub fn into_parts(mut self) -> (Option<View>, VecDeque<Job>) {
        let view = self.view.take();
        self.is_settled = view.is_some();
        (view, std::mem::take(&mut self.waiting))
    }

    /// The user has deleted the session, or has tried to. Returns what clients want.
    pub fn end(mut self, is_gone: bool) -> VecDeque<Job> {
        self.is_settled = is_gone;
        std::mem::take(&mut self.waiting)
    }
}

impl Drop for Coming {
    fn drop(&mut self) {
        if let Some(import) = &self.import {
            import.cancel();
        }
        self.host.imports.set_coming(self.id, false);
        if !self.is_settled {
            // Whoever comes back would believe that nothing has happened.
            for part in [Part::Session, Part::Chat] {
                self.host.hub.reset(&self.channel(part));
            }
        }
    }
}

/// Changes what clients know about the import.
fn with_import(
    meta: Option<&JsonObject>,
    change: impl FnOnce(&mut ImportExtra),
) -> Option<JsonObject> {
    let mut extra: SessionExtra = extension::from_meta(meta).unwrap_or_default();
    extra.import.as_mut().map(change);
    extension::to_meta(&extra)
}

fn importing(progress: Option<Progress>) -> String {
    let words = "Importing this session from Copilot";
    match progress {
        Some(progress) if progress.total > 0 => {
            let percent = progress.done.min(progress.total) * 100 / progress.total;
            format!("{words}, {percent}% are done")
        }
        _ => words.into(),
    }
}

impl View {
    /// `None` if the session is gone by now.
    fn new(host: &Host, id: SessionId, recent: &Recent) -> Option<Self> {
        let info = host.store.read(id).and_then(|reader| reader.info()).ok();
        let (summary, marks) = match info {
            Some(info) => {
                let (marks, source) = (Marks::of(&info), Source::of(&info));
                let source = source.as_ref();
                let add = |extra: &mut SessionExtra| host.show_rest(&marks, source, extra);
                let summary = summary::summary(&host.chats, &info, &marks, source, None, add);
                (summary, marks)
            }
            None => {
                let marks = Marks {
                    chat_read: true,
                    ..Marks::default()
                };
                (host.imports.summaries().0.remove(&id)?, marks)
            }
        };
        let last = &recent.turns.last()?.head;
        let status = match &last.ended {
            Some(ended) if matches!(ended.end, TurnEnd::Failed(_)) => Status::Failed,
            _ => Status::Idle,
        };
        let took = last.ended.as_ref().map(|ended| ended.took);
        let changed = names::time(last.started + took.unwrap_or_default());
        let status = summary::status(status, marks.chat_read, marks.chat_archived);

        let uri = summary.default_chat.clone()?;
        let mut chat = summary::chat(uri, CHAT_TITLE, status, changed);
        let turns = recent.turns.iter();
        chat.turns = turns.map(|turn| show::turn(id.into(), turn)).collect();
        let oldest = chat.turns.first().filter(|_| recent.has_older);
        chat.turns_next_cursor = oldest.map(|turn| history::cursor(&turn.id));
        chat.draft = marks.draft;
        chat.activity = Some(importing(None));
        let mut state = summary::state(&summary, vec![summary::chat_summary(&chat)]);
        state.activity.clone_from(&chat.activity);
        state.meta = with_import(state.meta.as_ref(), |import| {
            import.is_coming = true;
            import.problem = None;
        });
        Some(Self {
            session: summary.resource.clone(),
            chat,
            state,
            summary,
            clients: HashMap::new(),
            is_recent: true,
        })
    }

    fn channel(&self, part: Part) -> &str {
        match part {
            Part::Session => &self.session,
            Part::Chat => &self.chat.resource,
        }
    }

    fn subscribe(
        &self,
        host: &Arc<Host>,
        connection: ConnectionId,
        part: Part,
        turns: Option<usize>,
        to: Subscriber,
    ) {
        let channel = self.channel(part);
        let Some(place) = host.hub.attach(connection, channel) else {
            return;
        };
        let state = match part {
            Part::Session => SnapshotState::Session(Box::new(self.state.clone())),
            Part::Chat => {
                let mut chat = self.chat.clone();
                let most = turns.unwrap_or(usize::MAX).max(1);
                let rest = chat.turns.len().saturating_sub(most);
                if rest > 0 {
                    chat.turns.drain(..rest);
                    chat.turns_next_cursor = Some(history::cursor(&chat.turns[0].id));
                }
                let oldest = chat.turns.first().map(|turn| turn.id.clone());
                host.hub.set_oldest_turn(&place, channel, oldest);
                SnapshotState::Chat(Box::new(chat))
            }
        };
        let snapshot = Snapshot {
            resource: channel.to_owned(),
            state,
            from_seq: i64::try_from(place.number).unwrap_or(i64::MAX),
        };
        host.work.spawn_blocking(move || to.send(snapshot, place));
    }

    /// Says why the rest isn't coming.
    fn show_problem(&mut self, hub: &Hub, problem: Option<String>) {
        let set = |import: &mut ImportExtra| import.problem.clone_from(&problem);
        self.summary.meta = with_import(self.summary.meta.as_ref(), set);
        let meta = with_import(self.state.meta.as_ref(), set);
        if self.state.meta != meta {
            let action = SessionMetaChangedAction { meta };
            let action = StateAction::SessionMetaChanged(action);
            apply_action_to_session(&mut self.state, &action);
            hub.publish(&self.session, &action, None);
        }
    }

    fn show_activity(&mut self, hub: &Hub, activity: Option<String>) {
        if self.chat.activity == activity {
            return;
        }
        let action = StateAction::ChatActivityChanged(ChatActivityChangedAction {
            activity: activity.clone(),
        });
        apply_action_to_chat(&mut self.chat, &action);
        hub.publish(&self.chat.resource, &action, None);

        let of_chat = match activity {
            Some(_) => {
                let changes = PartialChatSummary {
                    activity: activity.clone(),
                    ..PartialChatSummary::default()
                };
                let chat = self.chat.resource.clone();
                StateAction::SessionChatUpdated(SessionChatUpdatedAction { chat, changes })
            }
            // A partial change can't clear it.
            None => {
                let summary = summary::chat_summary(&self.chat);
                StateAction::SessionChatAdded(SessionChatAddedAction { summary })
            }
        };
        let action = SessionActivityChangedAction { activity };
        let of_session = StateAction::SessionActivityChanged(action);
        for action in [of_chat, of_session] {
            apply_action_to_session(&mut self.state, &action);
            hub.publish(&self.session, &action, None);
        }
    }
}

impl Job {
    /// For those who wait for something that doesn't come.
    pub(super) fn refuse(self, hub: &Hub, fault: &Fault) {
        match self {
            Self::By(_, job) => job.refuse(hub, fault),
            Self::Create { reply, .. } | Self::Delete { reply, .. } => {
                reply.send(Err::<(), _>(fault.clone()));
            }
            Self::Subscribe { to, .. } => to.refuse(fault.clone()),
            Self::Act { answer, .. } => answer.send(hub, Err(fault.clone())),
            Self::UseModel { reply, .. }
            | Self::MoveTo(_, reply)
            | Self::AllowAll { reply, .. }
            | Self::StopBackground { reply, .. } => {
                Answer::Reply(reply).send(hub, Err(fault.clone()));
            }
            Self::AddFile(_, reply) | Self::ReadBackground(_, reply) => {
                reply.send(Err::<(), _>(fault.clone()));
            }
            Self::Prompt { answer, .. } => answer.send(hub, Err(fault.clone())),
            Self::Where(work) => work(Err(fault.clone())),
            Self::GiveWork(wish) => (wish.answer)(Err(fault.clone())),
            Self::Run(job) => job.refuse(fault),
            Self::About(_, answer) => drop(answer.send(Err(fault.clone()))),
            // It finds out by itself.
            Self::Then(work) => work(),
            _ => {}
        }
    }
}
