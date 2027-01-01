//! Prompts that start by themselves: at a time, or when a command has found something to do.
//!
//! One task owns all automations. Whatever happens gets to it as a [`Message`], in order, and
//! [`Machine`] says what follows. The new state is saved in `automations.json` before anybody hears of
//! it or anything of it is done. If it can't be saved, what has happened stays in the queue. So neither
//! a crash nor a full disk makes a run start twice, and none gets lost. Only the limit doesn't wait for
//! the disk, see [`Owner::halt`].
//!
//! - [`plan`]: what the definition of a client means. [`wish`]: what clients want.
//! - [`machine`]: what happens next. [`show`]: how that looks in AHP.
//! - [`prompt`]: what an agent gets when it's started.
//!
//! What a run does in its session is in [`session::run`](crate::session::run).

mod check;
mod machine;
mod plan;
mod prompt;
mod show;
mod wish;

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use ahp_types::state::AutomationDefinition;
use jiff::Timestamp;
use sepulkit_core::{
    agent::{FailureKind, TurnEnd},
    id::{GrantId, PromptId, SessionId},
};
use sepulkit_import::Source;
use sepulkit_link::{save, when};
use sepulkit_store::{SessionInfo, StoreError};
use sepulkit_tools::Commands;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::{
    sync::{
        Semaphore,
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        oneshot,
    },
    task::spawn_blocking,
    time::{Instant, sleep, timeout, timeout_at},
};
use uuid::Uuid;

pub use sepulkit_link::automations::DELETED;

pub use self::{
    check::Check,
    machine::{Cost, End, Lost, News, Reached, Whereabouts, Why},
    show::subscribe,
    wish::{Agent, change, run_now},
};
use self::{
    machine::{Action, Automation, Event, Gone, MOST_RUNS, Machine, Run},
    plan::Place,
    show::Catalogue,
};
use crate::{
    Clock, catalogue,
    host::Host,
    models, names,
    rpc::Fault,
    session::{
        Job,
        allow_all::{AllowAll, Kind, Runs, SetUpIn, is_yes},
        run::{NewSession, RunJob, What, costs_of},
        summary::Marks,
    },
};

/// In the host's folder.
const FILE: &str = "automations.json";

/// How long to wait after something that can't be saved or read.
const PAUSE_OF_TROUBLE: Duration = Duration::from_secs(5);

/// The same as long as sessions wait for this at the start.
const SHORT_PAUSE: Duration = Duration::from_millis(250);

/// How long the host reads at its start what the sessions know about the costs. If that takes longer, somebody
/// else blocks one of them, and all others shouldn't wait for that.
const LONGEST_CATCH_UP: Duration = Duration::from_secs(2);

/// How long a session waits until something about its automation is saved.
const LONGEST_ANSWER: Duration = Duration::from_secs(5);

/// How long a command may look whether there's something to do.
const LONGEST_LOOK: Duration = Duration::from_secs(120);

/// So many of them run at the same time.
const MOST_LOOKS: usize = 4;

/// If nobody has heard anything of a run, somebody asks after so many looks at the clock. That's every
/// two minutes.
const LOOKS_PER_QUESTION: u32 = 24;

/// In characters.
const LONGEST_SAID: usize = 200;

/// So many runs are in the history of each automation, for clients.
pub const HISTORY: usize = MOST_RUNS;

pub struct Automations {
    clock: Clock,
    /// How often the owner looks at the clock at least. The computer may have slept.
    every: Duration,
    commands: Commands,
    to_owner: UnboundedSender<Message>,
    messages: tokio::sync::Mutex<UnboundedReceiver<Message>>,
    /// What clients see.
    pub shown: Catalogue,
    /// All runs by their prompts. Every session asks this about each turn that belongs to one.
    runs: Mutex<HashMap<PromptId, Known>>,
    /// What the user has said about "Allow all" in the runs of each, also of those that aren't there any more. The
    /// key is the ID. `None` until the host has read them.
    allowed: Mutex<Option<HashMap<String, Runs>>>,
    looks: Semaphore,
}

struct Known {
    run: Uuid,
    by: Option<GrantId>,
    is_over: bool,
    /// How much its automation may still use today, and what happens then. `None` if there's no limit.
    left: Option<(u64, Reached)>,
    costs: Vec<Cost>,
}

enum Message {
    Tell(Event),
    /// Somebody waits for what comes of it. If this is about a change, `base` is what was changed.
    Ask {
        event: Event,
        base: Option<Box<AutomationDefinition>>,
        answer: oneshot::Sender<Result<(), Refused>>,
    },
    /// The same with an [`Event::AllowAll`], but nobody waits for that for ever.
    AllowAll {
        event: Event,
        claim: Claim,
        answer: oneshot::Sender<Result<(), Refused>>,
    },
    Find(String, oneshot::Sender<Option<Box<Automation>>>),
    /// Nobody has this right any more. The answer has the names of what stops because of that.
    TakeBack(GrantId, oneshot::Sender<Vec<String>>),
}

/// Whoever takes it first decides: the owner that has just saved something, or whoever doesn't want to wait for it any
/// longer. So the user never hears that nothing has changed if it has.
#[derive(Clone, Default)]
struct Claim(Arc<AtomicBool>);

impl Claim {
    fn is_taken(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// Whether nobody has done so before.
    fn take(&self) -> bool {
        !self.0.swap(true, Ordering::AcqRel)
    }
}

/// Why something that a client wants hasn't happened.
enum Refused {
    /// Somebody else has changed it in the meantime.
    Outdated,
    /// For the user.
    Because(String),
    NotSaved(String),
}

/// How a session tells what comes of a run.
#[derive(Clone)]
pub struct Reporter {
    run: Uuid,
    from: SessionId,
    /// The run can't begin, and this session only has to say so.
    says_why: bool,
    to: UnboundedSender<Message>,
}

impl Reporter {
    pub fn send(&self, news: News) {
        let (run, from) = (self.run, Some(self.from));
        let news = match news {
            News::Refused(problem) if self.says_why => News::Unsaid(problem),
            news => news,
        };
        // If nobody is there, the host is about to end, and the next one asks.
        let _ = self
            .to
            .send(Message::Tell(Event::Heard { run, from, news }));
    }
}

impl Automations {
    pub fn new(commands: Commands, clock: Clock, every: Duration) -> Self {
        let (to_owner, messages) = unbounded_channel();
        Self {
            clock,
            every,
            commands,
            to_owner,
            messages: tokio::sync::Mutex::new(messages),
            shown: Catalogue::default(),
            runs: Mutex::default(),
            allowed: Mutex::default(),
            looks: Semaphore::new(MOST_LOOKS),
        }
    }

    pub fn now(&self) -> Timestamp {
        (self.clock)()
    }

    /// From now on, agents can work with automations, because their commands can be checked.
    pub fn tell_check(&self, check: Check) {
        self.commands.tell_check(Arc::new(check));
    }

    fn runs(&self) -> MutexGuard<'_, HashMap<PromptId, Known>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn allowed(&self) -> MutexGuard<'_, Option<HashMap<String, Runs>>> {
        self.allowed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the user has said about "Allow all" in the runs of this automation. `None` if the host doesn't know that
    /// yet, see [`Catalogue::wait`] for whoever needs to be sure.
    pub fn runs_of(&self, id: &str) -> Option<Runs> {
        let all = self.allowed();
        all.as_ref()
            .map(|all| all.get(id).copied().unwrap_or_default())
    }

    /// They say it about all runs. Blocks until that's saved, and all sessions of these can see it.
    pub fn allow_all(
        &self,
        host: &Host,
        id: &str,
        said: Option<AllowAll>,
        by: Option<GrantId>,
    ) -> Result<(), Fault> {
        let (answer, mut done) = oneshot::channel();
        let (id, claim) = (id.to_owned(), Claim::default());
        let _ = self.to_owner.send(Message::AllowAll {
            event: Event::AllowAll { id, said, by },
            claim: claim.clone(),
            answer,
        });
        let done = host.work.block_on(async {
            match timeout(LONGEST_ANSWER, &mut done).await {
                Ok(done) => done,
                // It has just been saved, so this only takes a moment.
                Err(_) if !claim.take() => done.await,
                Err(_) => Ok(Err(Refused::NotSaved("It takes too long.".into()))),
            }
        });
        done.unwrap_or_else(|_| Err(is_over())).map_err(wish::fault)
    }

    /// That's what counts in this session now, and `runs_of` is the automation by whose runs it goes. Whoever looks
    /// at what its agent has set up wants to know that.
    pub fn agent_has_said(&self, session: &str, said: Option<AllowAll>, runs_of: Option<&str>) {
        let event = Event::SaidByAgent {
            session: session.to_owned(),
            said,
            runs_of: runs_of.map(str::to_owned),
        };
        let _ = self.to_owner.send(Message::Tell(event));
    }

    /// Whoever wants to know what this session has to tell about this prompt, if it's the one of a run.
    pub fn reporter(&self, prompt: PromptId, from: SessionId) -> Option<Reporter> {
        Some(Reporter {
            run: self.runs().get(&prompt)?.run,
            from,
            says_why: false,
            to: self.to_owner.clone(),
        })
    }

    /// Whether the run with this prompt may not cost anything more today. See [`Catalogue::wait`] for
    /// whoever needs to be sure.
    pub fn limit_of(&self, prompt: PromptId) -> Option<Reached> {
        self.limit_with(prompt, &[])
    }

    /// The same for a session that knows what its turns have cost for that run. Maybe the automation doesn't
    /// know all of it.
    pub fn limit_with(&self, prompt: PromptId, costs: &[Cost]) -> Option<Reached> {
        let now = self.now();
        let runs = self.runs();
        let known = runs.get(&prompt)?;
        let (left, limit) = known.left.as_ref()?;
        let more = costs.iter().map(|new| {
            let mut counted = known.costs.iter();
            let counted = counted.find(|it| (it.session, it.turn) == (new.session, new.turn));
            new.cost.saturating_sub(counted.map_or(0, |it| it.cost))
        });
        (more.sum::<u64>() >= *left && now < limit.until).then(|| limit.clone())
    }

    /// With which right the run with this prompt works. Whoever does something for it has the same.
    pub fn right_of(&self, prompt: PromptId) -> Option<GrantId> {
        self.runs().get(&prompt)?.by
    }

    /// Whether this prompt is from a run that isn't over.
    pub fn is_under_way(&self, prompt: PromptId) -> bool {
        self.runs().get(&prompt).is_some_and(|run| !run.is_over)
    }

    /// Where the session with this name is from now on.
    pub fn has_moved(&self, session: &str, to: Whereabouts) {
        let session = session.to_owned();
        let event = Event::Moved { session, to };
        let _ = self.to_owner.send(Message::Tell(event));
    }

    /// Nobody has this right any more. Returns the names of what stops because of that, once it's saved.
    pub fn take_back(&self, grant: GrantId) -> impl Future<Output = Vec<String>> + use<> {
        let (answer, stopped) = oneshot::channel();
        let _ = self.to_owner.send(Message::TakeBack(grant, answer));
        async { stopped.await.unwrap_or_default() }
    }

    async fn find(&self, id: &str) -> Option<Automation> {
        let (answer, found) = oneshot::channel();
        let _ = self.to_owner.send(Message::Find(id.to_owned(), answer));
        found.await.ok().flatten().map(|it| *it)
    }

    async fn ask(&self, event: Event, base: Option<AutomationDefinition>) -> Result<(), Refused> {
        let (answer, done) = oneshot::channel();
        let base = base.map(Box::new);
        let _ = self.to_owner.send(Message::Ask {
            event,
            base,
            answer,
        });
        done.await.unwrap_or_else(|_| Err(is_over()))
    }
}

fn is_over() -> Refused {
    Refused::NotSaved("The host is about to end.".into())
}

/// Looks after all automations. Runs as long as the host, whatever crashes in there.
pub async fn run(host: Arc<Host>) {
    while let Err(crash) = tokio::spawn(own(host.clone())).await
        && crash.is_panic()
        && !host.stop.is_cancelled()
    {
        tracing::error!("the automations have crashed, so they start again");
        sleep(PAUSE_OF_TROUBLE).await;
    }
}

async fn own(host: Arc<Host>) {
    let stop = host.stop.clone();
    let work = async {
        let mut messages = host.automations.messages.lock().await;
        let mut owner = Owner::start(host.clone()).await;
        owner.go_on().await;
        loop {
            let wait = owner.next_look();
            let message = match wait {
                Some(wait) => timeout(wait, messages.recv()).await.unwrap_or(None),
                None => messages.recv().await,
            };
            if let Some(message) = message {
                owner.hear(message).await;
            }
            owner.tick().await;
        }
    };
    tokio::select! {
        biased;
        () = stop.cancelled() => {}
        () = work => {}
    }
}

struct Owner {
    host: Arc<Host>,
    path: PathBuf,
    machine: Machine,
    /// What only a newer version understands. It stays in the file.
    others: Vec<Value>,
    /// What has happened, but isn't saved yet.
    waiting: VecDeque<Event>,
    /// The file has something that has never happened.
    is_file_wrong: bool,
    /// When somebody has asked last how the runs are going.
    asked: Instant,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    automations: Vec<Kept>,
    #[serde(flatten)]
    gone: Gone,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Kept {
    Known(Box<Automation>),
    Other(Value),
}

impl Owner {
    /// Reads what the last host has saved. It has to be sure of that, because the next change replaces
    /// it.
    async fn start(host: Arc<Host>) -> Self {
        let path = host.store.folder().join(FILE);
        // Often, another program only has the file for a moment, and sessions don't wait for this very long.
        let since = Instant::now();
        let mut was_there = false;
        let saved = loop {
            let path = path.clone();
            let saved = spawn_blocking(move || read(&path)).await;
            match saved.map_err(io::Error::other).and_then(|it| it) {
                // Somebody may just be replacing it.
                Ok(None) if was_there => was_there = false,
                Ok(saved) => break saved.unwrap_or_default(),
                Err(error) => {
                    was_there = true;
                    tracing::error!(%error, "couldn't read the automations");
                }
            }
            let is_new = since.elapsed() < PAUSE_OF_TROUBLE;
            sleep(if is_new {
                SHORT_PAUSE
            } else {
                PAUSE_OF_TROUBLE
            })
            .await;
        };
        let (mut known, mut others) = (Vec::new(), Vec::new());
        for kept in saved.automations {
            match kept {
                Kept::Known(it) => known.push(*it),
                Kept::Other(value) => others.push(value),
            }
        }
        if !others.is_empty() {
            let count = others.len();
            tracing::warn!(count, "some automations are from a newer version");
        }
        let mut machine = Machine::new(known, saved.gone);
        machine.share_limits(host.automations.now());
        Self {
            host,
            path,
            machine,
            others,
            waiting: VecDeque::new(),
            is_file_wrong: false,
            asked: Instant::now(),
        }
    }

    /// Sessions wait until clients can see the automations, but not for long. So what's saved counts at once.
    async fn go_on(&mut self) {
        self.tell_sessions(&self.machine);
        let until = Instant::now() + LONGEST_CATCH_UP;
        let (host, agents) = (self.host.clone(), self.agents());
        let look = spawn_blocking(move || look_at_agents(&host, agents));
        let costs = self.find_costs(until).await;
        // The last host may have died right after a no where one of them works. So this comes before any run goes on.
        match timeout_at(until, look).await {
            Ok(Ok(said)) => self.waiting.extend(said),
            _ => {
                tracing::warn!("couldn't find out yet what's allowed where agents work");
                self.ask_agents(self.agents());
            }
        }
        self.catch_up().await;
        if !self.try_to_take(Event::Started(costs)).await {
            // It counts all the same.
            self.halt();
            self.tell_clients();
        }
        self.look_into_archive().await;
    }

    /// All sessions where agents work that have set something up.
    fn agents(&self) -> BTreeSet<String> {
        let all = self.machine.all.iter();
        all.filter_map(|it| it.from.clone()).collect()
    }

    /// Finds out what counts there by now. Nobody waits for it.
    fn ask_agents(&self, sessions: BTreeSet<String>) {
        if sessions.is_empty() {
            return;
        }
        let host = self.host.clone();
        self.host.work.spawn_blocking(move || {
            for event in look_at_agents(&host, sessions) {
                let _ = host.automations.to_owner.send(Message::Tell(event));
            }
        });
    }

    /// If the last host has died too early, the sessions know more about the costs than what's saved here.
    async fn find_costs(&self, until: Instant) -> Vec<(Uuid, Cost)> {
        let runs = self.machine.all.iter().flat_map(Automation::to_catch_up);
        let asked = runs.flat_map(|run| {
            let (id, prompt) = (run.id, run.prompt);
            run.sessions().into_iter().map(move |session| {
                let host = self.host.clone();
                let costs = spawn_blocking(move || costs_of(&host.store, session, prompt));
                (id, session, costs)
            })
        });
        let asked: Vec<_> = asked.collect();
        let mut all = Vec::new();
        for (run, session, costs) in asked {
            let costs = timeout_at(until, costs).await;
            let Ok(costs) = costs.map(|costs| costs.map_err(io::Error::other)) else {
                tracing::warn!(%session, "it takes too long to find out what a run has cost");
                continue;
            };
            match costs {
                Ok(Ok(costs)) => all.extend(costs.into_iter().map(|cost| (run, cost))),
                // It has never begun, or was deleted.
                Ok(Err(StoreError::NotFound)) => {}
                Ok(Err(error)) => {
                    tracing::warn!(%session, %error, "couldn't find out what a run has cost");
                }
                Err(error) => {
                    tracing::warn!(%session, %error, "couldn't find out what a run has cost");
                }
            }
        }
        all
    }

    /// Some have stopped because their sessions are in the archive. If one isn't there any more, its session
    /// says so, but the last host may have died before that was saved.
    async fn look_into_archive(&mut self) {
        let sessions = self.machine.all.iter();
        let sessions = sessions.filter_map(Automation::archived_session);
        let sessions: BTreeSet<String> = sessions.map(str::to_owned).collect();
        for session in sessions {
            let (host, name) = (self.host.clone(), session.clone());
            let place = spawn_blocking(move || whereabouts(&host, &name)).await;
            if let Ok(Some(to)) = place
                && to != Whereabouts::InArchive
            {
                self.waiting.push_back(Event::Moved { session, to });
            }
        }
    }

    /// How long to wait for something to happen. `None` means as long as it takes.
    fn next_look(&self) -> Option<Duration> {
        if !self.waiting.is_empty() || self.is_file_wrong {
            return Some(PAUSE_OF_TROUBLE.min(self.host.automations.every));
        }
        let now = self.host.automations.now();
        let every = self.host.automations.every;
        let mut runs = self.machine.all.iter().flat_map(Automation::under_way);
        let is_running = runs.next().is_some();
        let next = self.machine.next(now);
        let wait = next.map(|next| next.duration_since(now).try_into().unwrap_or_default());
        // What has to wait although it's due mustn't keep this busy.
        let wait = wait.map(|wait: Duration| wait.clamp(every / 5, every));
        wait.or(is_running.then_some(every))
    }

    /// Returns whether everything is saved that has happened.
    async fn catch_up(&mut self) -> bool {
        while let Some(event) = self.waiting.pop_front() {
            if !self.try_to_take(event).await {
                self.halt();
                return false;
            }
        }
        true
    }

    async fn tick(&mut self) {
        if !self.catch_up().await {
            return;
        }
        self.take(Event::Tick).await;
        // A session that has crashed may have forgotten to say something.
        let is_long_ago = self.asked.elapsed() > self.host.automations.every * LOOKS_PER_QUESTION;
        if is_long_ago {
            self.asked = Instant::now();
            let mut actions = Vec::new();
            self.machine.all.iter().for_each(|it| it.ask(&mut actions));
            actions
                .iter()
                .for_each(|action| self.act(&self.machine, action));
            self.look_into_archive().await;
        }
    }

    /// As long as nothing can be saved, a session may still be able to, and goes on. So nobody would
    /// look at what that costs, neither here nor in the other sessions of that run.
    fn halt(&self) {
        let (mut machine, now) = (self.machine.clone(), self.host.automations.now());
        for event in &self.waiting {
            let before = machine.clone();
            let Ok(actions) = machine.step(now, event.clone()) else {
                machine = before;
                continue;
            };
            // Some sessions are only known since what couldn't be saved.
            let halts = actions.iter().filter(|it| matches!(it, Action::Halt(..)));
            halts.for_each(|action| self.act(&machine, action));
        }
        self.tell_sessions(&machine);
    }

    async fn hear(&mut self, message: Message) {
        match message {
            Message::Tell(event) => self.waiting.push_back(event),
            Message::Ask {
                event,
                base,
                answer,
            } => {
                let is_outdated = match (&event, base) {
                    (Event::Change(new), Some(base)) => {
                        let known = self.machine.find(&new.id);
                        known.is_some_and(|it| it.definition != *base)
                    }
                    _ => false,
                };
                // Its first look may have taken a while. Whoever was locked out before this can't do it any
                // more, and for whoever is locked out later, there's `TakeBack`.
                let may = self.host.devices.check(event.by());
                let done = match may {
                    Err(fault) => Err(Refused::Because(fault.message)),
                    Ok(()) if is_outdated => Err(Refused::Outdated),
                    Ok(()) => self.step(event).await,
                };
                let _ = answer.send(done);
            }
            Message::AllowAll {
                event,
                claim,
                answer,
            } => {
                if claim.is_taken() {
                    // They've been told that it takes too long, and maybe they've decided something else.
                    return;
                }
                let done = match self.host.devices.check(event.by()) {
                    Err(fault) => Err(Refused::Because(fault.message)),
                    Ok(()) => self.step_if(event, || claim.take()).await,
                };
                let _ = answer.send(done);
            }
            Message::Find(id, answer) => {
                let found = self.machine.find(&id).filter(|it| it.is_visible());
                let _ = answer.send(found.cloned().map(Box::new));
            }
            Message::TakeBack(grant, answer) => {
                let lost = self.machine.all.iter().filter(|it| it.needs(grant));
                let lost = lost.map(|it| it.definition.title.clone()).collect();
                // It counts from now on, also if it can't be saved: nothing starts without a look at
                // the right. But if it can, the next host has to know what the user hears now.
                self.waiting.push_back(Event::TakeBack(grant));
                self.catch_up().await;
                let _ = answer.send(lost);
                self.ask_agents(self.agents());
            }
        }
    }

    /// For what happens by itself. If it can't be saved, it stays in the queue.
    async fn take(&mut self, event: Event) {
        self.try_to_take(event).await;
    }

    async fn try_to_take(&mut self, event: Event) -> bool {
        let is_tick = matches!(event, Event::Tick);
        let again = event.clone();
        match self.step(event).await {
            Ok(()) | Err(Refused::Outdated) => true,
            Err(Refused::Because(problem)) => {
                tracing::warn!(problem, "an automation can't do that");
                true
            }
            Err(Refused::NotSaved(problem)) => {
                tracing::error!(problem, "couldn't save the automations");
                // Time goes on by itself.
                if !is_tick {
                    self.waiting.push_front(again);
                }
                false
            }
        }
    }

    async fn step(&mut self, event: Event) -> Result<(), Refused> {
        self.step_if(event, || true).await
    }

    /// Once it's saved, `is_wanted` has the last word. If it isn't, nobody hears of it.
    async fn step_if(
        &mut self,
        event: Event,
        is_wanted: impl FnOnce() -> bool,
    ) -> Result<(), Refused> {
        let mut next = self.machine.clone();
        let now = self.host.automations.now();
        let asks_again = matches!(&event, Event::SaidByAgent { said, .. } if !is_yes(*said));
        let actions = next.step(now, event).map_err(Refused::Because)?;
        if asks_again && next != self.machine {
            // They've been told that already, and a run that's at work doesn't wait for the disk either.
            self.tell_sessions(&next);
        }
        let mut agents = BTreeSet::new();
        if next != self.machine || self.is_file_wrong {
            let (all, gone) = (next.all.iter().cloned(), next.gone.clone());
            let known = all.map(|it| Kept::Known(Box::new(it)));
            let others = self.others.iter().cloned().map(Kept::Other);
            let saved = Saved {
                automations: known.chain(others).collect(),
                gone,
            };
            let path = self.path.clone();
            let saved = spawn_blocking(move || {
                let text = serde_json::to_vec_pretty(&saved).map_err(io::Error::from)?;
                save::replace(&path, &text)
            });
            let saved = saved.await.map_err(io::Error::other).and_then(|it| it);
            saved.map_err(|error| Refused::NotSaved(format!("It couldn't be saved: {error}.")))?;
            // The next step saves it once more as it was.
            self.is_file_wrong = !is_wanted();
            if self.is_file_wrong {
                return Ok(());
            }
            agents = next.agents_to_ask(&self.machine);
            self.machine = next;
        }
        self.show();
        self.ask_agents(agents);
        actions
            .iter()
            .for_each(|action| self.act(&self.machine, action));
        Ok(())
    }

    fn show(&self) {
        self.tell_sessions(&self.machine);
        self.tell_clients();
    }

    fn tell_clients(&self) {
        let automations = &self.host.automations;
        let (hub, now) = (&self.host.hub, automations.now());
        automations.shown.update(hub, &self.machine.all, now);
    }

    /// What they ask about each turn of a run.
    fn tell_sessions(&self, machine: &Machine) {
        let now = self.host.automations.now();
        let known = machine.all.iter().flat_map(|it| {
            let left = it.left(now);
            it.runs.iter().map(move |run| {
                let known = Known {
                    run: run.id,
                    by: run.by,
                    is_over: run.ended.is_some(),
                    left: left.clone(),
                    costs: run.costs.clone(),
                };
                (run.prompt, known)
            })
        });
        *self.host.automations.runs() = known.collect();
        let gone = machine.gone.said.iter().map(|(id, said)| {
            let (allow_all, kind) = (*said, Kind::Over);
            (id.clone(), Runs { allow_all, kind })
        });
        let there = machine.all.iter().map(|it| (it.id.clone(), it.as_runs()));
        let new = gone.chain(there).collect();
        let old = self.host.automations.allowed().replace(new);
        if old != *self.host.automations.allowed() {
            self.host.sessions.tell_all(|| Job::AllowAllChanged);
            self.tell_about_closed(machine);
        }
    }

    /// Sessions that are open say themselves what counts there. But an automation may go on in one that's closed, or that
    /// may be the one of its only run, and clients say with it whether anything asks there.
    fn tell_about_closed(&self, machine: &Machine) {
        let place = |it: &Automation| match &it.plan.as_ref()?.place {
            Place::Session(name) => Some(names::session_id(name)),
            Place::New(_) => it.only_session().map(names::session_id),
        };
        let sessions: BTreeSet<SessionId> = machine.all.iter().filter_map(place).collect();
        if sessions.is_empty() {
            return;
        }
        let host = self.host.clone();
        self.host.work.spawn_blocking(move || {
            let open = host.sessions.ids();
            for session in sessions.iter().filter(|it| !open.contains(it)) {
                let info = host.store.read(*session).and_then(|reader| reader.info());
                if let Some(info) = info.ok().filter(|it| Marks::of(it).runs_of().is_some()) {
                    catalogue::tell_allowed(&host, info);
                }
            }
        });
    }

    /// `machine` is the state from which that follows.
    fn act(&self, machine: &Machine, action: &Action) {
        tracing::debug!(?action, "an automation goes on");
        let find = |id: &str, run: Uuid| {
            let it = machine.find(id)?;
            Some((it, it.run(run)?))
        };
        match action {
            Action::Look(id, look) => {
                if let Some(it) = machine.find(id) {
                    let (host, it, look) = (self.host.clone(), it.clone(), *look);
                    self.host.work.spawn(async move {
                        let printed = wish::look_again(&host, &it).await;
                        if let Ok(Err(problem)) = &printed {
                            let name = &it.definition.title;
                            tracing::warn!(name, problem, "an automation couldn't look");
                        }
                        // The next host looks once more.
                        if !host.stop.is_cancelled() {
                            let event = match printed {
                                Ok(printed) => Event::Looked { look, printed },
                                Err(why) => Event::NotLooked { look, why },
                            };
                            let _ = host.automations.to_owner.send(Message::Tell(event));
                        }
                    });
                }
            }
            Action::Start(id, run) => {
                if let Some((it, run)) = find(id, *run) {
                    self.start_run(it, run);
                }
            }
            Action::Ask(id, run) => {
                if let Some((_, run)) = find(id, *run) {
                    for session in run.to_ask() {
                        self.give(session, run, What::HowIsIt);
                    }
                }
            }
            Action::Resume(id, run) => {
                if let Some((it, run)) = find(id, *run)
                    && let Some(plan) = &it.plan
                {
                    let what = What::Resume {
                        name: plan.name.clone(),
                        brings_back: plan.once,
                    };
                    self.give(run.home(), run, what);
                }
            }
            Action::GiveUp(id, run) => {
                if let Some((_, run)) = find(id, *run) {
                    self.give(run.home(), run, What::GiveUp);
                }
            }
            Action::Halt(id, run) => {
                if let Some((it, run)) = find(id, *run)
                    && let Some(limit) = it.reached_limit(self.host.automations.now())
                {
                    for session in run.sessions() {
                        self.give(session, run, What::Halt(limit.clone()));
                    }
                }
            }
            Action::Lift(id, run) => {
                if let Some((it, run)) = find(id, *run)
                    && let Some(plan) = &it.plan
                {
                    for session in &run.halted {
                        let name = it.goes_on_with(run).then(|| plan.name.clone());
                        self.give(*session, run, What::Lift { name });
                    }
                }
            }
            Action::TidyUp {
                session,
                is_outdated,
            } => {
                let session = names::session_id(session);
                let job = Job::TidyUp {
                    is_outdated: *is_outdated,
                };
                self.host.sessions.send(&self.host, session, job);
            }
            Action::Forget { session } => {
                let (id, name) = (names::session_id(session), session.clone());
                self.host.sessions.send(&self.host, id, Job::Forget(name));
            }
        }
    }

    fn start_run(&self, it: &Automation, run: &Run) {
        let (Some(plan), Some(prompt)) = (&it.plan, prompt::of(it, run)) else {
            return;
        };
        let reporter = self.reporter(run, run.home());
        let memory = self.host.remembered.get();
        let model = plan.model.as_ref();
        let model = model.map(|it| models::choose(it, &memory.models, memory.long_context()));
        let model = match model.transpose() {
            Ok(model) => model,
            // Its session says so. If somebody lets it go on there all the same, that's with another one.
            Err(_) if run.missing.is_some() => None,
            Err(fault) => return reporter.send(News::Refused(fault.message)),
        };
        let (folder, sent_from) = match (&plan.place, &it.lost) {
            (Place::New(folder), _) => (folder.clone(), it.sent_from.clone()),
            // That one is gone, so the run has one of its own.
            (Place::Session(_), Some(lost)) => (lost.folder.clone(), lost.sent_from.clone()),
            (Place::Session(_), None) => (None, None),
        };
        let new = run.is_own.then(|| {
            Box::new(NewSession {
                name: run.session.clone(),
                title: plan.name.clone(),
                folder,
                model,
                run: run.id,
                automation: it.id.clone(),
                set_up_in: SetUpIn {
                    session: it.from.clone(),
                    known: it.allow_all.of_agent,
                },
                was_in: run.was_in.clone(),
                zone: when::name_of(&plan.zone).to_owned(),
                chain: run.chain,
                sent_from,
            })
        });
        let what = What::Start {
            prompt: Box::new(prompt),
            new,
        };
        self.give(run.home(), run, what);
    }

    fn give(&self, session: SessionId, run: &Run, what: What) {
        let (prompt, reporter) = (run.prompt, self.reporter(run, session));
        let by = run.by.filter(|_| what.begins_work());
        let job = RunJob {
            prompt,
            what,
            reporter,
        };
        let job = Job::Run(Box::new(job)).by(by);
        self.host.sessions.send(&self.host, session, job);
    }

    fn reporter(&self, run: &Run, from: SessionId) -> Reporter {
        Reporter {
            run: run.id,
            from,
            says_why: run.missing.is_some() && run.started.is_none(),
            to: self.host.automations.to_owner.clone(),
        }
    }
}

/// What counts in the sessions where these agents work. If one can't be read, it's still what was known before. Blocks.
fn look_at_agents(host: &Host, sessions: BTreeSet<String>) -> Vec<Event> {
    let look = |session: String| {
        let (said, runs_of) = host.said_in(&session)?;
        Some(Event::SaidByAgent {
            session,
            said,
            runs_of,
        })
    };
    sessions.into_iter().filter_map(look).collect()
}

/// If the file is damaged, it's set aside. Any other problem may go away.
/// `None` if there's no such file.
fn read(path: &Path) -> io::Result<Option<Saved>> {
    let text = match fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        text => text?,
    };
    let saved = serde_json::from_slice(&text).or_else(|error| {
        tracing::error!(%error, "{FILE} is damaged, so the host starts without automations");
        fs::rename(path, path.with_extension("damaged.json"))?;
        Ok::<_, io::Error>(Saved::default())
    });
    saved.map(Some)
}

/// How a turn has ended, for the automation that has started it. `None` if the device that wanted it is
/// locked out, see [`News::TakenBack`].
pub fn end_of(end: &TurnEnd) -> Option<End> {
    let failed = |why, message: &str| End::Failed {
        why,
        message: message.to_owned(),
    };
    Some(match end {
        TurnEnd::TakenBack => return None,
        TurnEnd::Completed => End::Completed,
        // Whoever steers it has taken over.
        TurnEnd::Steered | TurnEnd::Stopped | TurnEnd::Unfinished => End::Cancelled,
        TurnEnd::Refused => failed(Why::Other, "The model declined to go on."),
        TurnEnd::Failed(failure) => {
            let why = match failure.kind {
                kind if kind.is_outage() => Why::Outage,
                FailureKind::Limit => Why::Limit,
                _ => Why::Other,
            };
            failed(why, &failure.message)
        }
    })
}

/// How an answer starts, in one line. "Two new issues:" alone says little, so what comes next belongs to it.
pub fn first_line(answer: &str) -> String {
    let lines = answer.lines().map(without_marks);
    let mut lines = lines.filter(|line| !line.is_empty() && !line.starts_with("```"));
    let mut line = lines.next().unwrap_or_default();
    // The head of a table says nothing either.
    if line.ends_with(':')
        && let Some(next) = lines.next().filter(|next| !next.starts_with('|'))
    {
        line = format!("{line} {next}");
    }
    match line.char_indices().nth(LONGEST_SAID) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

/// Without the marks of Markdown. `#12` is an issue and no heading.
fn without_marks(line: &str) -> String {
    let mut line = line.trim();
    loop {
        let (marks, rest) = line.split_once(' ').unwrap_or((line, ""));
        if marks.is_empty() || marks.contains(|it| !"#>-*".contains(it)) {
            break;
        }
        line = rest.trim_start();
    }
    line.replace("**", "").trim().to_owned()
}

/// Where a session works that an automation wakes. If it does so only once, it may be archived, see
/// [`What::Start`]. The outer error says why that isn't possible any more, and the inner one why it isn't
/// at the moment. Blocks.
fn folder_of(host: &Host, session: &str, once: bool) -> Result<Result<PathBuf, String>, String> {
    let reader = host.store.read(names::session_id(session));
    match reader.and_then(|reader| reader.info()) {
        Ok(info) if !once && is_archived(&info, &Marks::of(&info)) => Err(ARCHIVED.into()),
        Ok(info) => Ok(Ok(info.folder)),
        Err(StoreError::NotFound) => Err(DELETED.into()),
        Err(error) => Ok(Err(error.to_string())),
    }
}

/// `None` if nobody can tell now. Blocks.
fn whereabouts(host: &Host, session: &str) -> Option<Whereabouts> {
    let reader = host.store.read(names::session_id(session));
    match reader.and_then(|reader| reader.info()) {
        Ok(info) => {
            let marks = Marks::of(&info);
            Some(if marks.brought_back {
                Whereabouts::BroughtBack
            } else if marks.archived_before_run || is_archived(&info, &marks) {
                Whereabouts::InArchive
            } else {
                Whereabouts::InList
            })
        }
        Err(StoreError::NotFound) => Some(Whereabouts::Nowhere(Lost::default())),
        Err(error) => {
            tracing::warn!(session, %error, "couldn't find out whether a session is archived");
            None
        }
    }
}

/// Also if that was in the program that it comes from.
fn is_archived(info: &SessionInfo, marks: &Marks) -> bool {
    marks.is_archived(info, Source::of(info).as_ref())
}

pub const ARCHIVED: &str = "Its session is archived. Once it's out of the archive, this goes on.";
pub const BROUGHT_BACK: &str = "You had archived its session. That's back in the list now, but this only goes on \
                                if you say so.";
/// The same in the new session of a run that should have gone on there.
const NOWHERE: &str = "The session where this should have gone on was deleted.";
/// The same for whoever wants it to go on all the same.
const NEEDS_PLACE: &str = "Its session was deleted, so it needs another place first. It can get a new session \
                           for each run, or go on in another one.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_line_says_what_it_is_about() {
        for (answer, line) in [
            ("\n## Two new issues\n\n- #1", "Two new issues"),
            (
                "**CI is red.** It's the test for",
                "CI is red. It's the test for",
            ),
            (
                "Two new issues since yesterday:\n\n- **#12** Flickers\n- #13",
                "Two new issues since yesterday: #12 Flickers",
            ),
            ("It fails:\n```\nerror: no", "It fails: error: no"),
            ("Today:\n\n| Issue | Title |\n|---|---|", "Today:"),
            ("Two new issues:\n", "Two new issues:"),
            ("---\n> - #12 flickers", "#12 flickers"),
            ("", ""),
        ] {
            assert_eq!(first_line(answer), line);
        }
        let long = first_line(&"ab ".repeat(200));
        assert_eq!(long.chars().count(), LONGEST_SAID + 1);
    }

    #[test]
    fn what_a_newer_version_has_saved_stays() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(FILE);
        assert!(read(&path).unwrap().is_none());

        let text = r#"{ "automations": [{ "id": "a", "something": "new" }], "gone": ["b"] }"#;
        fs::write(&path, text).unwrap();
        let saved = read(&path).unwrap();
        let again = serde_json::to_value(&saved).unwrap();
        assert_eq!(again, serde_json::from_str::<Value>(text).unwrap());

        fs::write(&path, "{ \"automations\": [{").unwrap();
        assert!(read(&path).unwrap().unwrap().automations.is_empty());
        assert!(folder.path().join("automations.damaged.json").exists());
    }
}
