//! A version while it runs: its process, what it's doing, and what the user sees of it.
//!
//! One task owns all of that and does one thing after the other. So there are no locks, and every
//! answer of the process is dealt with completely before it gets the next order: first the states are
//! saved, and only then does anyone get a result that depends on them.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use sepulkit_contain::be_silent_if_ending;
use sepulkit_core::{
    id::{ExecutionId, GrantId, SessionId},
    time::Timestamp,
};
use sepulkit_extension_messages::{
    Answer, Confirmation, Ended, Event, Failure, FailureKind, Finish, Late, Manifest, NewPanel,
    NewState, Order, ProgramId, Reply, Saved, Session, Task, Thrown, Want, Wish, WishId, WorkId,
    parts::Part,
};
use sepulkit_store::{
    Care,
    extensions::{Change, Term},
};
use serde_json::{Value, json, value::RawValue};
use tokio::{
    sync::{
        Semaphore,
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        oneshot,
    },
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::{
    manager::{Inner, PanelKey, Running, now},
    owner::Owner,
    positions::Positions,
    process::{Patience, Process},
    servers::{Server, Servers, Step, Waiting, Wanted, longest_break},
    wishes::{self, Asking, DEFAULT_RUN},
};

pub const MEMORY: u64 = 160 << 20;

/// The engine has stricter limits of its own, see `sepulkit-engine`.
pub const TO_LOAD: Patience = Patience {
    cpu: Duration::from_secs(3),
    total: Duration::from_secs(60),
};
const TO_ANSWER: Patience = Patience {
    cpu: Duration::from_secs(3),
    total: Duration::from_secs(30),
};

/// How long the next version waits until the last one knows about it. Only code that keeps its process busy takes longer
/// than a moment, and that isn't allowed for longer than this.
const TO_RETIRE: Duration = TO_ANSWER.cpu;

const REFRESH: Duration = Duration::from_secs(30);
/// How much an extension can do at once through the host.
const MOST_WISHES: usize = 20;
/// How many prompts one click can send.
const MOST_PROMPTS: usize = 5;
/// How many states of sessions and projects are kept in the process.
const MOST_STATES: usize = 32;

// The engine's own JavaScript has stricter limits and says what's wrong. But the code of an extension
// can change what that is made of, so these count in any case. Sizes are in bytes.

/// For each reply.
const MOST_LINES: usize = 250;
const LONGEST_LINE: usize = 8_000;
const LONGEST_ERROR: usize = 100_000;
const LARGEST_STATE: usize = 4_000_000;
/// How much can be on its way for one extension.
const MOST_AT_ONCE: usize = 5_000;

/// The rows that somebody wants to see, by the ID of their list.
pub type Rows = BTreeMap<String, Vec<u32>>;

/// Why something has no result.
#[derive(Clone, Debug)]
pub enum Trouble {
    /// The code has thrown an error. Its positions are those in the TypeScript.
    Threw(Thrown),
    Stopped,
    TooLong(Duration),
    /// Nothing has happened yet, because the user has to say yes to this first.
    AskFirst(Confirmation),
    /// Nothing has happened yet, because this was about another version than the one that counts now.
    Replaced(String),
    /// The version had to be ended. The text says why, and what has happened since.
    Failed(String),
    /// Sepulkit couldn't do its part.
    Sepulkit(String),
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Threw(thrown) if thrown.stack.is_empty() => f.write_str(&thrown.message),
            Self::Threw(thrown) => write!(f, "{}\n{}", thrown.message, thrown.stack),
            Self::Stopped => f.write_str("It was stopped, and so was everything it had started."),
            Self::TooLong(limit) => write!(
                f,
                "It was stopped, because it took longer than {} s.",
                limit.as_secs()
            ),
            Self::AskFirst(Confirmation { question, .. }) => {
                write!(f, "The user has to be asked first: {question}")
            }
            Self::Replaced(text) | Self::Failed(text) | Self::Sepulkit(text) => f.write_str(text),
        }
    }
}

impl From<String> for Trouble {
    fn from(text: String) -> Self {
        Self::Sepulkit(text)
    }
}

pub type Outcome = Result<Box<RawValue>, Trouble>;

/// Gets what a call says about how far it is.
pub type Progress = Arc<dyn Fn(&str) + Send + Sync>;

/// A version that can run.
#[derive(Debug)]
pub struct Version {
    pub name: Arc<str>,
    pub number: u32,
    /// Since when it counts. If it counts once more later, that's another [`Version`].
    pub since: Timestamp,
    pub manifest: Arc<Manifest>,
    /// Whether the extension was removed. All of its versions share this. If somebody adds another
    /// one with the same name later, that has its own.
    pub is_removed: Arc<AtomicBool>,
}

impl Version {
    fn term(&self) -> Term {
        Term {
            version: self.number,
            since: self.since,
        }
    }

    pub fn has_panel(&self, key: &PanelKey) -> bool {
        let mut panels = self.manifest.panels.iter();
        *self.name == *key.extension && panels.any(|panel| panel.name == key.panel)
    }
}

/// Something for it to do.
pub struct Start {
    pub session: SessionId,
    pub task: Task,
    pub asking: Asking,
    /// What the user has said yes to.
    pub confirmed: Option<Confirmation>,
    pub limit: Duration,
    /// See [`Host::prompt`](super::manager::Host::prompt).
    pub by: Option<GrantId>,
    pub cancel: CancellationToken,
    pub progress: Option<Progress>,
    pub answers: Vec<oneshot::Sender<Outcome>>,
}

pub enum Command {
    Start(Box<Start>),
    /// Somebody wants new data in a panel now.
    Refresh {
        session: SessionId,
        panel: String,
        answer: oneshot::Sender<Outcome>,
    },
    Show {
        panel: String,
        asking: Asking,
        session: SessionId,
        rows: Rows,
    },
    Hide {
        session: SessionId,
        panel: String,
    },
    /// What a version from before has changed since this one has taken over.
    Merge {
        late: Vec<LateState>,
        is_foreign: bool,
        care: Care,
        /// Once that's saved. If this version has changed the same thing, it's an error with the
        /// name of that, and nothing was saved.
        done: oneshot::Sender<Result<(), String>>,
    },
    /// Another one has taken over. This one still ends what it has begun. As soon as it knows that, the sender fires.
    Retire(oneshot::Sender<()>),
}

#[derive(Clone)]
pub struct LateState {
    pub owner: Owner,
    pub before: Option<String>,
    pub after: String,
}

/// The same version can run again before the last one has quite ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunnerId(u64);

/// A handle to the task. If nobody has it any more, the task ends.
pub struct Runner {
    pub id: RunnerId,
    pub version: Arc<Version>,
    commands: UnboundedSender<Command>,
}

/// Why it has ended.
pub enum End {
    /// Nobody needs it any more.
    Idle,
    Failed(Failure),
    /// Sepulkit couldn't do its part, so it isn't the version's fault.
    Sepulkit(String),
}

/// What it leaves behind.
pub struct Rest {
    pub works: Vec<oneshot::Sender<Outcome>>,
    /// Nothing new comes in here once nobody has a [`Runner`] for it.
    pub inbox: UnboundedReceiver<Command>,
}

impl Runner {
    /// It begins once `last` has fired, which comes from the one before it. Until then, that one could still have a
    /// program that both of them need, and nobody would know that it's about to end.
    pub fn start(
        owner: &Arc<Inner>,
        version: Arc<Version>,
        last: Option<oneshot::Receiver<()>>,
    ) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = RunnerId(NEXT.fetch_add(1, Ordering::Relaxed));
        let (commands, inbox) = unbounded_channel();
        let runner = Self {
            id,
            version: version.clone(),
            commands,
        };
        let owner = owner.clone();
        owner.runtime.clone().spawn(async move {
            if let Some(last) = last {
                let _ = timeout(TO_RETIRE, last).await;
            }
            let (end, rest) = match Actor::start(owner.clone(), id, version.clone()).await {
                Ok(actor) => actor.run(inbox).await,
                Err(end) => {
                    let works = Vec::new();
                    (end, Rest { works, inbox })
                }
            };
            owner.runner_ended(id, version, end, rest).await;
        });
        runner
    }

    pub fn send(&self, command: Command) {
        // It only ends on its own under the lock of the manager. Otherwise it has failed, and
        // whoever deals with that also answers what comes too late.
        let _ = self.commands.send(command);
    }
}

enum Report {
    Answered {
        wish: WishId,
        work: WorkId,
        answer: Answer,
    },
    /// A prompt can't get lost any more, or it wasn't sent.
    Prompted {
        work: WorkId,
        sent: Result<(), String>,
    },
    Cancelled(WorkId),
    /// Something that the code wants from a program that keeps running.
    AboutProgram {
        wish: WishId,
        work: WorkId,
        want: Want,
    },
    /// A program has written something, or it has ended, or it's free for the next one.
    Program(ProgramId),
}

struct Work {
    session: SessionId,
    project: Owner,
    asking: Asking,
    by: Option<GrantId>,
    may_prompt: bool,
    prompts: usize,
    /// The panel that it gets new data for.
    refreshes: Option<PanelOf>,
    progress: Option<Progress>,
    /// Everyone who waits for it.
    answers: Vec<oneshot::Sender<Outcome>>,
    /// Ends everything it has started.
    cancel: CancellationToken,
    limit: Duration,
    until: Instant,
    /// How much of what it wants isn't done yet. It has only ended when that's over.
    open: usize,
    result: Option<Box<RawValue>>,
    /// Why it was stopped. From then on, nothing new begins.
    stopped: Option<Trouble>,
}

struct Opened {
    /// As it was last saved.
    json: Option<String>,
    used: Instant,
}

type PanelOf = (SessionId, String);

struct Shown {
    project: Owner,
    asking: Asking,
    /// When it gets new data. `None` while it does, or if it never does.
    refresh_at: Option<Instant>,
}

struct Actor {
    id: RunnerId,
    owner: Arc<Inner>,
    version: Arc<Version>,
    positions: Positions,
    process: Process,
    report: UnboundedSender<Report>,
    reports: UnboundedReceiver<Report>,
    works: BTreeMap<WorkId, Work>,
    next_work: WorkId,
    /// Work that was stopped, and the engine doesn't know it yet.
    stopped: Vec<WorkId>,
    states: HashMap<Owner, Opened>,
    shown: BTreeMap<PanelOf, Shown>,
    /// What the buttons of its panels ask first, by their IDs. After it was retired, there can still
    /// be a click on one of them.
    questions: BTreeMap<PanelOf, BTreeMap<String, String>>,
    wishes: Arc<Semaphore>,
    /// The programs that it keeps running. As long as there are some, this process stays, too, because its
    /// code may know something about them.
    servers: Servers,
    is_retired: bool,
    last_used: Instant,
}

impl Actor {
    async fn start(owner: Arc<Inner>, id: RunnerId, version: Arc<Version>) -> Result<Self, End> {
        let (theirs, wanted) = (owner.clone(), version.clone());
        let started = owner.block(move || {
            let code = theirs.store.code(&wanted.name, wanted.number);
            let code = code.map_err(|error| error.to_string())?;
            let code = code.ok_or("Its code is gone.")?;
            Ok::<_, String>((code, theirs.start_engine()?))
        });
        let (code, mut process) = started.await.map_err(End::Sepulkit)?;
        let positions = Positions::read(&code.map);
        let load = Order::Load {
            javascript: code.javascript,
        };
        let reply: Reply = process.ask(&load, TO_LOAD).await.map_err(End::Failed)?;
        let (report, reports) = unbounded_channel();
        let actor = Self {
            id,
            owner,
            version,
            positions,
            process,
            report,
            reports,
            works: BTreeMap::new(),
            next_work: 1,
            stopped: Vec::new(),
            states: HashMap::new(),
            shown: BTreeMap::new(),
            questions: BTreeMap::new(),
            wishes: Arc::new(Semaphore::new(MOST_WISHES)),
            servers: Servers::default(),
            is_retired: false,
            last_used: Instant::now(),
        };
        actor.log(reply.log);
        match reply.failure {
            Some(failure) => Err(End::Failed(actor.explain_failure(failure))),
            None => Ok(actor),
        }
    }

    async fn run(mut self, mut inbox: UnboundedReceiver<Command>) -> (End, Rest) {
        let mut is_open = true;
        let end = loop {
            let next = self.next_time();
            // In no order, so that nobody can keep the others waiting.
            let done = tokio::select! {
                report = self.reports.recv() => match report {
                    Some(report) => self.take_report(report).await,
                    None => Ok(()),
                },
                command = inbox.recv(), if is_open => match command {
                    Some(command) => self.take(command).await,
                    // Nobody can send it anything any more, but it may still be busy.
                    None => {
                        is_open = false;
                        self.retire();
                        Ok(())
                    }
                },
                () = tokio::time::sleep_until(next.into()) => self.on_time().await,
            };
            if let Err(end) = done {
                break end;
            }
            if self.is_needed() {
                self.last_used = Instant::now();
            } else if self.is_retired
                || self.last_used.elapsed() >= self.owner.linger
                    && self.owner.let_go(self.id, &self.version, &inbox)
            {
                break End::Idle;
            }
        };
        let works = std::mem::take(&mut self.works).into_values();
        let works = works.flat_map(|work| {
            work.cancel.cancel();
            work.answers
        });
        let works = works.collect();
        (end, Rest { works, inbox })
    }

    fn is_needed(&self) -> bool {
        !self.works.is_empty() || !self.shown.is_empty() || !self.servers.is_empty()
    }

    fn next_time(&self) -> Instant {
        let works = self.works.values();
        let ends = works.filter(|work| work.stopped.is_none());
        let ends = ends.map(|work| work.until);
        let refreshes = self.shown.values().filter_map(|shown| shown.refresh_at);
        let leave = (!self.is_needed()).then(|| {
            // If somebody has just asked for something, it looks again a little later.
            let soon = Instant::now() + Duration::from_millis(100);
            soon.max(self.last_used + self.owner.linger)
        });
        let servers = self.servers.next_time();
        let next = ends.chain(refreshes).chain(leave).chain(servers).min();
        next.unwrap_or_else(|| Instant::now() + REFRESH)
    }

    async fn on_time(&mut self) -> Result<(), End> {
        let now = Instant::now();
        let works = self.works.iter();
        let late = works.filter(|(_, work)| work.stopped.is_none() && work.until <= now);
        let late: Vec<_> = late.map(|(id, work)| (*id, work.limit)).collect();
        for (work, limit) in late {
            self.stop(work, Trouble::TooLong(limit));
        }
        let shown = self.shown.iter();
        let due = shown.filter(|(_, shown)| shown.refresh_at.is_some_and(|at| at <= now));
        let due: Vec<_> = due.map(|(panel, _)| panel.clone()).collect();
        for panel in due {
            self.refresh(panel, Vec::new()).await?;
        }
        for program in self.servers.on_time(now) {
            self.look_at_program(program).await?;
        }
        Ok(())
    }

    async fn take(&mut self, command: Command) -> Result<(), End> {
        match command {
            Command::Start(start) => self.begin(*start, None).await,
            Command::Refresh {
                session,
                panel,
                answer,
            } => {
                let panel = (session, panel);
                let loads = self.pause(&panel.1).is_some();
                let mut works = self.works.values_mut();
                // One is enough, no matter how many want it.
                let running = works
                    .find(|work| work.refreshes.as_ref() == Some(&panel) && work.stopped.is_none());
                match running {
                    Some(work) => work.answers.push(answer),
                    None if loads => self.refresh(panel, vec![answer]).await?,
                    None => {
                        let _ = answer.send(Ok(RawValue::NULL.to_owned()));
                    }
                }
                Ok(())
            }
            Command::Show {
                panel,
                asking,
                session,
                rows,
            } => self.show((session, panel), asking, rows).await,
            Command::Hide { session, panel } => {
                let order = Order::Hide {
                    session: session.to_string(),
                    panel: panel.clone(),
                };
                let key = (session, panel);
                self.shown.remove(&key);
                self.questions.remove(&key);
                // A `refresh` that's running may finish. If it was stopped, an extension could take
                // that for an error and keep it in its state.
                self.order(&order).await
            }
            Command::Merge {
                late,
                is_foreign,
                care,
                done,
            } => {
                let mut all = Vec::new();
                for LateState {
                    owner,
                    before,
                    after,
                } in late
                {
                    self.open(&owner).await?;
                    all.push(Late {
                        owner: owner.name(),
                        before: before.and_then(|json| RawValue::from_string(json).ok()),
                        after: RawValue::from_string(after).map_err(|_| broken_state())?,
                    });
                }
                let late = all;
                let order = Order::Merge { late, is_foreign };
                self.forget_stopped(care).await?;
                let mut reply = self.ask(&order).await?;
                let refused = reply.refused.take();
                let not_saved = self.take_reply(reply, care).await?;
                // Whoever waits for this may be gone.
                let _ = done.send(refused.or(not_saved).map_or(Ok(()), Err));
                Ok(())
            }
            Command::Retire(done) => {
                self.retire();
                let _ = done.send(());
                Ok(())
            }
        }
    }

    /// Another version draws the panels from now on, or nobody does.
    fn retire(&mut self) {
        self.is_retired = true;
        self.shown.clear();
        self.stop_refreshes();
        self.servers.retire();
    }

    async fn begin(&mut self, start: Start, refreshes: Option<PanelOf>) -> Result<(), End> {
        let Start {
            session,
            task,
            asking,
            confirmed,
            limit,
            by,
            cancel,
            progress,
            answers,
        } = start;
        if cancel.is_cancelled() {
            answer_all(answers, &Err(Trouble::Stopped));
            return Ok(());
        }
        // Its code couldn't know what the user has clicked on. So nothing would happen, and nobody
        // may believe that something has.
        if let Task::Event { panel, .. } = &task
            && !self.shown.contains_key(&(session, panel.clone()))
        {
            answer_all(
                answers,
                &Err(Trouble::Sepulkit("This panel isn't open.".into())),
            );
            return Ok(());
        }
        let id = self.next_work;
        self.next_work += 1;
        let cancel = cancel.child_token();
        let (watched, report) = (cancel.clone(), self.report.clone());
        tokio::spawn(async move {
            watched.cancelled().await;
            let _ = report.send(Report::Cancelled(id));
        });
        // There, the user has asked for something.
        let may_prompt = matches!(task, Task::Command { .. } | Task::Event { .. });
        let project = self.project(session, &asking).await;
        let about = describe(session, &project, &asking);
        let work = Work {
            session,
            project: project.clone(),
            asking,
            by,
            may_prompt,
            prompts: 0,
            refreshes,
            progress,
            answers,
            cancel,
            limit,
            until: Instant::now() + limit,
            open: 0,
            result: None,
            stopped: None,
        };
        self.works.insert(id, work);
        self.open_all(session, &project).await?;
        // Only now, because from here on nothing can change any more before its code runs.
        if let Some(question) = self.question_before(session, &task) {
            if confirmed.as_ref() != Some(&question) {
                self.stop(id, Trouble::AskFirst(question));
                return Ok(());
            }
            if let Some(work) = self.works.get_mut(&id) {
                work.asking.is_confirmed = true;
            }
        }
        let order = Order::Start {
            work: id,
            session: about,
            task: Box::new(task),
        };
        self.order_for(id, &order).await?;
        self.close_old_states().await
    }

    /// What the user has to say yes to before this. For a click, that's in the panel that this version
    /// has drawn last, because its code goes by that one, too.
    fn question_before(&self, session: SessionId, task: &Task) -> Option<Confirmation> {
        let question = match task {
            Task::Command { name, .. } => {
                let mut commands = self.version.manifest.commands.iter();
                let spec = commands.find(|spec| spec.name == *name);
                spec.and_then(|spec| spec.confirm.clone())
            }
            Task::Event {
                panel,
                event: Event::Click { id },
            } => {
                let questions = self.questions.get(&(session, panel.clone()));
                questions.and_then(|questions| questions.get(id).cloned())
            }
            _ => None,
        };
        question.map(|question| Confirmation {
            version: self.version.number,
            question,
        })
    }

    async fn take_report(&mut self, report: Report) -> Result<(), End> {
        match report {
            Report::Cancelled(work) => {
                self.stop(work, Trouble::Stopped);
                Ok(())
            }
            Report::Answered { wish, work, answer } => {
                let is_cancelled = |work: &Work| work.cancel.is_cancelled();
                if self.works.get(&work).is_some_and(is_cancelled) {
                    // What it wants has heard of that first. Its code would take it for an error.
                    self.stop(work, Trouble::Stopped);
                }
                self.answer(wish, work, answer).await
            }
            Report::AboutProgram { wish, work, want } => self.about_program(wish, work, want).await,
            Report::Program(program) => self.look_at_program(program).await,
            Report::Prompted { work: id, sent } => {
                if let Some(work) = self.works.get_mut(&id) {
                    work.open -= 1;
                }
                match sent {
                    Ok(()) => self.settle(id),
                    Err(problem) => {
                        self.log(vec![problem.clone()]);
                        self.stop(id, Trouble::Sepulkit(problem));
                    }
                }
                Ok(())
            }
        }
    }

    /// Gives the code what has come of one of its wishes.
    async fn answer(&mut self, wish: WishId, work: WorkId, answer: Answer) -> Result<(), End> {
        self.is_done(work, 1);
        self.order_for(work, &Order::Answer { wish, answer })
            .await?;
        self.settle(work);
        Ok(())
    }

    /// So much of what this work wants is done.
    fn is_done(&mut self, work: WorkId, count: usize) {
        if let Some(work) = self.works.get_mut(&work) {
            work.open -= count;
        }
    }

    /// Ends whatever a piece of work has started. It gets its answer once that's over.
    fn stop(&mut self, id: WorkId, why: Trouble) {
        if let Some(work) = self.works.get_mut(&id)
            && work.stopped.is_none()
        {
            work.open -= self.servers.forget_all(id);
            // After an error, the next one goes on with the same program. But if somebody has stopped this, the
            // program would still be busy with it.
            if !matches!(why, Trouble::Threw(_)) {
                work.open += self.servers.end_with(id);
            }
            work.stopped = Some(why);
            work.cancel.cancel();
            self.settle(id);
        }
    }

    fn stop_refreshes(&mut self) {
        let works = self.works.iter();
        let works = works.filter(|(_, work)| work.refreshes.is_some());
        let works: Vec<_> = works.map(|(id, _)| *id).collect();
        for work in works {
            self.stop(work, Trouble::Stopped);
        }
    }

    /// Answers a piece of work if it has come to its end.
    fn settle(&mut self, id: WorkId) {
        let is_over =
            |work: &Work| work.open == 0 && (work.result.is_some() || work.stopped.is_some());
        if !self.works.get(&id).is_some_and(is_over) {
            return;
        }
        let Some(work) = self.works.remove(&id) else {
            return;
        };
        for program in self.servers.release(id) {
            let _ = self.report.send(Report::Program(program));
        }
        work.cancel.cancel();
        if work.stopped.is_some() {
            self.stopped.push(id);
        }
        let result = match (work.stopped, work.result) {
            (None, Some(result)) => Ok(result),
            (why, _) => Err(why.unwrap_or(Trouble::Stopped)),
        };
        if let Some(panel) = &work.refreshes {
            if let Err(trouble) = &result
                && !matches!(trouble, Trouble::Stopped)
            {
                self.log(vec![format!("`refresh` of {} failed: {trouble}", panel.1)]);
            }
            let pause = self.pause(&panel.1);
            if let Some(shown) = self.shown.get_mut(panel) {
                shown.refresh_at = pause.map(|pause| Instant::now() + pause);
            }
        }
        answer_all(work.answers, &result);
    }

    // --- Programs that keep running

    async fn about_program(&mut self, wish: WishId, number: WorkId, want: Want) -> Result<(), End> {
        let Some(work) = self.works.get(&number) else {
            return Ok(());
        };
        // In the meantime, it may have come to its end.
        let is_over = work.result.is_some() && matches!(want, Want::Read { .. });
        if work.stopped.is_some() || is_over {
            self.is_done(number, 1);
            self.settle(number);
            return Ok(());
        }
        let asking = work.asking.clone();
        let (program, wanted) = match want {
            Want::Start {
                program,
                args,
                env,
                own_folder,
                minutes,
            } => {
                let command = wishes::Command { program, args, env };
                let folder = match own_folder {
                    true => self.owner.outside.own_folder(&asking.extension),
                    false => asking.folder.clone(),
                };
                if let Some(last) = self.owner.ending(&asking, &command, &folder) {
                    // Two at once could want the same port or the same file.
                    last.stop();
                    let wishes::Command { program, args, env } = command;
                    let want = Want::Start {
                        program,
                        args,
                        env,
                        own_folder,
                        minutes,
                    };
                    let report = self.report.clone();
                    tokio::spawn(async move {
                        last.wait_for_end().await;
                        let work = number;
                        let _ = report.send(Report::AboutProgram { wish, work, want });
                    });
                    return Ok(());
                }
                let started = self.start_program(number, &asking, command, folder, minutes);
                let answer = match started.await {
                    Ok(started) => Answer::Done(started),
                    Err(problem) => {
                        be_silent_if_ending();
                        Answer::Failed(problem)
                    }
                };
                return self.answer(wish, number, answer).await;
            }
            Want::Write { id, text } => (id, Wanted::Write(text)),
            Want::Read { id, line, seconds } => {
                let usual = if line { DEFAULT_RUN } else { 0.0 };
                let limit = wishes::limit(seconds, usual);
                let until = None;
                (id, Wanted::Read { line, limit, until })
            }
            Want::Stop { id } => (id, Wanted::Stop),
            _ => return Ok(()),
        };
        let waiting = Waiting {
            wish,
            work: number,
            wanted,
        };
        match self.want_of_program(program, &asking, waiting).await {
            Ok(()) => self.look_at_program(program).await,
            Err(problem) => self.answer(wish, number, Answer::Failed(problem)).await,
        }
    }

    async fn want_of_program(
        &mut self,
        program: ProgramId,
        asking: &Asking,
        waiting: Waiting,
    ) -> Result<(), String> {
        let outside = &self.owner.outside;
        asking.may_run()?;
        if let Wanted::Write(text) = &waiting.wanted
            && let Some(command) = self.servers.command(program)
        {
            outside.check(&command, text, asking).await?;
        }
        self.servers.want(program, asking.session, waiting)
    }

    /// Starts a program for the session of this work, or finds the one that it has already.
    async fn start_program(
        &mut self,
        work: WorkId,
        asking: &Asking,
        command: wishes::Command,
        folder: PathBuf,
        minutes: Option<f64>,
    ) -> Result<Value, String> {
        let (outside, session) = (&self.owner.outside, asking.session);
        let allowed = outside.allow(&command, "", folder.clone(), asking).await?;
        let about = |id: ProgramId, is_new: bool| json!({ "id": id, "isNew": is_new, "folder": folder.to_string_lossy() });
        if let Some(known) = self.servers.find(session, &command, &folder) {
            return Ok(about(known, false));
        }
        let id = self.servers.make_room(session, &command, &folder)?;
        if folder == outside.own_folder(&asking.extension) {
            outside.make_own_folder(&asking.extension).await?;
        }
        let (program, hidden) = allowed;
        let (report, owner, listed) = (
            self.report.clone(),
            Arc::downgrade(&self.owner),
            ExecutionId::new(),
        );
        let started = outside.access.start(program, move |is_over| {
            if is_over && let Some(owner) = owner.upgrade() {
                owner.has_ended(listed);
            }
            let _ = report.send(Report::Program(id));
        });
        let started = started.await.map_err(|problem| hidden.hide_in(problem))?;
        let program = Arc::new(started);
        self.owner.list_running(Running {
            id: listed,
            session,
            extension: self.version.name.clone(),
            since: now(),
            command: command.clone(),
            folder: folder.clone(),
            program: program.clone(),
            hidden: hidden.clone(),
        });
        let answer = about(id, true);
        let server = Server {
            session,
            command,
            folder,
            program,
            hidden,
            is_over: false,
            longest_break: longest_break(minutes),
            user: Some(work),
            free_since: Instant::now(),
            waiting: Vec::new(),
            ends_with: None,
        };
        self.servers.add(id, server);
        Ok(answer)
    }

    /// Passes on what a program has written, and whatever else can happen with it now.
    async fn look_at_program(&mut self, program: ProgramId) -> Result<(), End> {
        while let Some(step) = self.servers.next(program) {
            match step {
                Step::Answer { wish, work, answer } => self.answer(wish, work, answer).await?,
                Step::Ended(work) => {
                    self.is_done(work, 1);
                    self.settle(work);
                }
            }
        }
        Ok(())
    }

    // --- Panels

    async fn show(&mut self, key: PanelOf, asking: Asking, rows: Rows) -> Result<(), End> {
        let project = self.project(key.0, &asking).await;
        self.open_all(key.0, &project).await?;
        let order = Order::Show {
            session: describe(key.0, &project, &asking),
            panel: key.1.clone(),
            rows,
        };
        let before = self.shown.remove(&key);
        let is_new = before.is_none();
        let refresh_at = before.and_then(|shown| shown.refresh_at);
        let shown = Shown {
            project,
            asking,
            refresh_at,
        };
        self.shown.insert(key.clone(), shown);
        self.order(&order).await?;
        if is_new && self.pause(&key.1).is_some() {
            self.refresh(key, Vec::new()).await?;
        }
        Ok(())
    }

    /// How long to wait between two times that a panel gets new data.
    fn pause(&self, panel: &str) -> Option<Duration> {
        let mut panels = self.version.manifest.panels.iter();
        let spec = panels.find(|spec| spec.name == panel)?;
        Duration::try_from_secs_f64(spec.refresh?).ok()
    }

    async fn refresh(
        &mut self,
        panel: PanelOf,
        answers: Vec<oneshot::Sender<Outcome>>,
    ) -> Result<(), End> {
        let Some(shown) = self.shown.get_mut(&panel) else {
            answer_all(
                answers,
                &Err(Trouble::Sepulkit("This panel isn't open.".into())),
            );
            return Ok(());
        };
        shown.refresh_at = None;
        let start = Start {
            session: panel.0,
            task: Task::Refresh {
                panel: panel.1.clone(),
            },
            asking: shown.asking.clone(),
            confirmed: None,
            limit: REFRESH,
            by: None,
            cancel: CancellationToken::new(),
            progress: None,
            answers,
        };
        self.begin(start, Some(panel)).await
    }

    fn take_panel(&mut self, new: NewPanel) -> Result<(), End> {
        let Ok(session) = new.session.parse().map(SessionId) else {
            return Ok(());
        };
        let key = PanelKey {
            session,
            extension: self.version.name.to_string(),
            panel: new.panel,
        };
        let panel = (session, key.panel.clone());
        // Nobody sees it any more.
        if !self.shown.contains_key(&panel) && !self.questions.contains_key(&panel) {
            return Ok(());
        }
        let problem = match new.tree {
            Finish::Done(tree) => match Part::read(tree.get()) {
                Ok(part) => {
                    self.questions.insert(panel, part.questions());
                    self.owner.panel_changed(&self.version, &key, Ok(tree));
                    return Ok(());
                }
                // Whatever has led to this was right, so the version stays, and nothing gets undone.
                // The user still sees the last one, so its questions count, too.
                Err(problem) if problem.is_too_much => {
                    self.log(vec![format!("The panel `{}`: {problem}", key.panel)]);
                    self.owner
                        .has_grown(&self.version, &key.panel, &problem.why);
                    let shown = "This panel has more in it now than can be drawn. Nothing of what \
                                 you've done in it is lost.";
                    self.owner
                        .panel_changed(&self.version, &key, Err(shown.into()));
                    return Ok(());
                }
                Err(problem) => problem.why,
            },
            Finish::Threw(thrown) => Trouble::Threw(self.explain(thrown)).to_string(),
        };
        let problem = format!("The panel `{}` can't be drawn. {problem}", key.panel);
        if !self.is_retired && self.owner.has_failed_enough(&self.version) {
            return Err(End::Failed(Failure::new(FailureKind::BadPanel, problem)));
        }
        self.log(vec![problem.clone()]);
        self.owner.panel_changed(&self.version, &key, Err(problem));
        Ok(())
    }

    // --- States

    async fn project(&self, session: SessionId, asking: &Asking) -> Owner {
        let (owner, folder) = (self.owner.clone(), asking.folder.clone());
        let project = self.owner.block(move || {
            let project = owner.host.project(session);
            Owner::project(&project.unwrap_or(folder))
        });
        project.await
    }

    /// Everything that the handlers for a session get.
    async fn open_all(&mut self, session: SessionId, project: &Owner) -> Result<(), End> {
        for owner in [&Owner::All, project, &Owner::Session(session)] {
            self.open(owner).await?;
        }
        Ok(())
    }

    /// Makes sure that the process has a state.
    async fn open(&mut self, of: &Owner) -> Result<(), End> {
        if let Some(opened) = self.states.get_mut(of) {
            opened.used = Instant::now();
            return Ok(());
        }
        let (owner, version, name) = (self.owner.clone(), self.version.clone(), of.name());
        let saved = self
            .owner
            .block(move || owner.store.state(&version.name, &name))
            .await
            .map_err(|error| End::Sepulkit(format!("Its state can't be read: {error}")))?;
        let (saved_by, json) = match saved {
            Some(saved) => (saved.version, Some(saved.json)),
            None => (self.version.number, None),
        };
        let state = json.clone().map(RawValue::from_string).transpose();
        let order = Order::Open(Saved {
            owner: of.name(),
            state: state.map_err(|_| broken_state())?,
            is_foreign: saved_by < self.version.number,
        });
        let used = Instant::now();
        self.states.insert(of.clone(), Opened { json, used });
        self.order(&order).await
    }

    async fn close_old_states(&mut self) -> Result<(), End> {
        while self.states.len() > MOST_STATES {
            let works = self.works.values();
            let works = works.map(|work| (work.session, &work.project));
            let shown = self.shown.iter();
            let shown = shown.map(|((session, _), shown)| (*session, &shown.project));
            let used: HashSet<Owner> = works
                .chain(shown)
                .flat_map(|(session, project)| [Owner::Session(session), project.clone()])
                .chain([Owner::All])
                .collect();
            let idle = self
                .states
                .iter()
                .filter(|(owner, _)| !used.contains(owner));
            let oldest = idle.min_by_key(|(_, opened)| opened.used);
            let Some(owner) = oldest.map(|(owner, _)| owner.clone()) else {
                break;
            };
            self.states.remove(&owner);
            let owner = owner.name();
            self.order(&Order::Close { owner }).await?;
        }
        Ok(())
    }

    /// If another version has taken over and has changed the same thing, this returns why nothing was
    /// saved.
    async fn save(&mut self, states: Vec<NewState>, care: Care) -> Result<Option<String>, End> {
        let mut late = Vec::new();
        for NewState { owner, state } in states {
            let owner = Owner::read(&owner);
            let owner = owner.ok_or_else(|| End::Sepulkit("It has an unknown state.".into()))?;
            let after = String::from(Box::<str>::from(state));
            let opened = Opened {
                json: Some(after.clone()),
                used: Instant::now(),
            };
            let before = self.states.insert(owner.clone(), opened);
            late.push(LateState {
                owner,
                before: before.and_then(|before| before.json),
                after,
            });
        }
        // Whoever has taken over knows the states better than the disk does. But that one can fail
        // in the meantime, and then somebody else has taken over.
        let mut is_replaced = self.is_retired;
        for _ in 0..3 {
            if self.version.is_removed.load(Ordering::Relaxed) {
                return Err(End::Sepulkit("The extension was removed.".into()));
            }
            if is_replaced && self.owner.is_replaced(&self.version) {
                match self.owner.merge(&self.version, late.clone(), care).await {
                    Some(merged) => return Ok(merged.err()),
                    None => continue,
                }
            }
            let (owner, version, late) = (self.owner.clone(), self.version.clone(), late.clone());
            let is_saved = self.owner.block(move || {
                let names: Vec<_> = late.iter().map(|late| late.owner.name()).collect();
                let changes = names.iter().zip(late.iter()).map(|(owner, late)| Change {
                    owner,
                    before: late.before.as_deref(),
                    after: &late.after,
                });
                let changes: Vec<_> = changes.collect();
                let undoable = owner.is_on_trial(&version);
                let (name, term) = (&version.name, version.term());
                owner
                    .store
                    .save_states(name, term, &changes, undoable, care, now())
            });
            let is_saved = is_saved
                .await
                .map_err(|error| End::Sepulkit(format!("Its state couldn't be saved: {error}")))?;
            if is_saved {
                return Ok(None);
            }
            // Another version is taking over just now. What this one was given before that still has
            // to be done, so it only ends when it's told to.
            self.owner.is_settled().await;
            is_replaced = true;
        }
        // Whoever has asked for it must not hear that all is well.
        Err(End::Sepulkit(format!(
            "Its state couldn't be saved, because another version of {} has taken over and is \
             switched off or doesn't work.",
            self.version.name
        )))
    }

    // --- The process

    /// Sends an order and deals with everything that follows from it.
    async fn order(&mut self, order: &Order) -> Result<(), End> {
        self.forget_stopped(Care::Quick).await?;
        let reply = self.ask(order).await?;
        // Only a new version has changed something here, to make an old state fit. If yet another one
        // has taken over, that one does this for itself.
        self.take_reply(reply, Care::Quick).await.map(drop)
    }

    /// The same if it lets the code of some work go on.
    async fn order_for(&mut self, work: WorkId, order: &Order) -> Result<(), End> {
        self.forget_stopped(Care::Quick).await?;
        let reply = self.ask(order).await?;
        let ended: Vec<WorkId> = reply.ended.iter().map(|ended| ended.work).collect();
        if let Some(why) = self.take_reply(reply, Care::Quick).await? {
            // Nobody who may have changed it hears that all is well, now or later.
            for work in ended.into_iter().chain([work]) {
                self.stop(work, Trouble::Sepulkit(why.clone()));
            }
        }
        Ok(())
    }

    async fn forget_stopped(&mut self, care: Care) -> Result<(), End> {
        if self.stopped.is_empty() {
            return Ok(());
        }
        let works = std::mem::take(&mut self.stopped);
        let reply = self.ask(&Order::Forget { works }).await?;
        self.take_reply(reply, care).await.map(drop)
    }

    async fn ask(&mut self, order: &Order) -> Result<Reply, End> {
        let asked = self.process.ask(order, TO_ANSWER).await;
        let mut reply: Reply = asked.map_err(End::Failed)?;
        self.log(std::mem::take(&mut reply.log));
        match reply.failure {
            Some(failure) => Err(End::Failed(self.explain_failure(failure))),
            None if self.is_possible(&reply) => Ok(reply),
            None => Err(End::Failed(Failure::new(
                FailureKind::Died,
                "It has changed built-in functions that the engine needs, such as \
                 `Array.prototype.push`. So what it says can't be relied on.",
            ))),
        }
    }

    /// Whether the engine can have said this. It only changes states that it was given, for example,
    /// and never those of another project.
    fn is_possible(&self, reply: &Reply) -> bool {
        let is_open = |owner: &str| {
            let owner = Owner::read(owner);
            owner.is_some_and(|owner| self.states.contains_key(&owner))
        };
        let mut states = reply.states.iter();
        let is_fine = |it: &NewState| it.state.get().len() <= LARGEST_STATE && is_open(&it.owner);
        let under_way: usize = self.works.values().map(|work| work.open).sum();
        states.all(is_fine) && under_way + reply.wishes.len() <= MOST_AT_ONCE
    }

    /// Deals with everything in a reply, with at least this much care for the states. If they
    /// couldn't be saved because of another version, this returns the reason, and what follows from
    /// them doesn't happen.
    async fn take_reply(&mut self, reply: Reply, care: Care) -> Result<Option<String>, End> {
        if !reply.states.is_empty() {
            // An agent goes on with what it's told, so that has to be true after a power cut, too.
            // It may only hear about this change later.
            let is_for_agent = |work: &Work| !work.may_prompt && work.refreshes.is_none();
            let care = match self.works.values().any(is_for_agent) {
                true => Care::Sync,
                false => care,
            };
            if let Some(why) = self.save(reply.states, care).await? {
                return Ok(Some(why));
            }
        }
        for panel in reply.panels {
            self.take_panel(panel)?;
        }
        // These come before the ends, because work that wants something hasn't ended.
        for wish in reply.wishes {
            self.take_wish(wish);
        }
        for Ended { work, result } in reply.ended {
            match result {
                Finish::Done(value) => {
                    if let Some(known) = self.works.get_mut(&work) {
                        known.open -= self.servers.forget_reads(work);
                        known.result = Some(value);
                        self.settle(work);
                    }
                }
                // Nobody needs what it has started any more.
                Finish::Threw(thrown) => self.stop(work, Trouble::Threw(self.explain(thrown))),
            }
        }
        Ok(None)
    }

    fn take_wish(&mut self, wish: Wish) {
        let Wish {
            id,
            work: number,
            want,
        } = wish;
        let Some(work) = self.works.get_mut(&number) else {
            return;
        };
        if work.stopped.is_some() {
            // Without an answer, its code doesn't go on either.
            return;
        }
        match want {
            Want::Progress { text } => {
                if let Some(progress) = &work.progress {
                    progress(&text);
                }
            }
            Want::Prompt { text } if work.may_prompt => {
                work.prompts += 1;
                if work.prompts <= MOST_PROMPTS {
                    // Whoever has clicked only hears that it's done when it is.
                    work.open += 1;
                    let host = &self.owner.host;
                    let sent = host.prompt(work.session, &self.version.name, text, work.by);
                    let report = self.report.clone();
                    tokio::spawn(async move {
                        let sent = sent.await;
                        let _ = report.send(Report::Prompted { work: number, sent });
                    });
                } else if work.prompts == MOST_PROMPTS + 1 {
                    self.log(vec![format!(
                        "It wanted to send more than {MOST_PROMPTS} prompts at once, so the others \
                         weren't sent."
                    )]);
                }
            }
            Want::Prompt { .. } => {}
            Want::Start { .. } | Want::Write { .. } | Want::Read { .. } | Want::Stop { .. } => {
                work.open += 1;
                // Not right here, because what comes of it can lead to the next wish.
                let _ = self.report.send(Report::AboutProgram {
                    wish: id,
                    work: number,
                    want,
                });
            }
            want => {
                work.open += 1;
                let (owner, asking) = (self.owner.clone(), work.asking.clone());
                let (cancel, wishes) = (work.cancel.clone(), self.wishes.clone());
                let report = self.report.clone();
                let fulfilled = tokio::spawn(async move {
                    let _turn = wishes.acquire_owned().await;
                    match want {
                        Want::Costs { days } => owner.costs(days, &asking.needs).await,
                        want => owner.outside.fulfil(want, &asking, &cancel).await,
                    }
                });
                tokio::spawn(async move {
                    let crashed = |_| Answer::Failed("Sepulkit failed while it did this.".into());
                    let answer = fulfilled.await.unwrap_or_else(crashed);
                    let _ = report.send(Report::Answered {
                        wish: id,
                        work: number,
                        answer,
                    });
                });
            }
        }
    }

    // --- Words

    fn log(&self, lines: Vec<String>) {
        if !lines.is_empty() {
            let file = format!("{}.ts", self.version.name);
            let lines = lines.iter().take(MOST_LINES);
            let lines = lines.map(|line| start_of(line, LONGEST_LINE));
            let lines = lines.map(|line| self.positions.translate(line, &file));
            self.owner.log(&self.version.name, lines.collect());
        }
    }

    /// With positions in the source instead of those in the JavaScript.
    fn explain(&self, thrown: Thrown) -> Thrown {
        let file = format!("{}.ts", self.version.name);
        let stack = start_of(&thrown.stack, LONGEST_ERROR);
        Thrown {
            message: start_of(&thrown.message, LONGEST_ERROR).to_owned(),
            stack: self.positions.translate(stack, &file),
        }
    }

    fn explain_failure(&self, failure: Failure) -> Failure {
        let file = format!("{}.ts", self.version.name);
        let stack = start_of(&failure.stack, LONGEST_ERROR);
        Failure {
            kind: failure.kind,
            message: start_of(&failure.message, LONGEST_ERROR).to_owned(),
            stack: self.positions.translate(stack, &file),
        }
    }
}

fn start_of(text: &str, most: usize) -> &str {
    &text[..text.floor_char_boundary(most)]
}

/// Whoever wanted it may be gone, and that's fine.
fn answer_all(answers: Vec<oneshot::Sender<Outcome>>, result: &Outcome) {
    for answer in answers {
        let _ = answer.send(result.clone());
    }
}

fn describe(session: SessionId, project: &Owner, asking: &Asking) -> Session {
    Session {
        id: Owner::Session(session).name(),
        project: project.name(),
        folder: asking.folder.to_string_lossy().into_owned(),
    }
}

fn broken_state() -> End {
    End::Sepulkit("Its saved state is broken.".into())
}
