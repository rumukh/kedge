//! Which sessions have a thread at the moment.

use std::{
    collections::HashMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, SendError, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use ahp_types::state::SessionSummary;
use sepulkit_contain::be_silent_if_ending;
use sepulkit_core::id::{PromptId, SessionId};
use tokio_util::sync::CancellationToken;

use crate::{
    handover::Business,
    host::Host,
    names::{self, Channel},
    session::{Actor, Job},
};

/// A session that crashes this often in a row stays closed until someone needs it.
const MOST_CRASHES: u32 = 3;
const FORGET_CRASHES: Duration = Duration::from_secs(600);

/// A job that takes longer than this is worth a line in the log.
const SLOW_JOB: Duration = Duration::from_secs(10);

/// Leads to the thread of a session.
#[derive(Clone)]
pub struct Inbox {
    jobs: Sender<Job>,
    /// How many jobs were sent. Counted before they are, so it's never too low.
    sent: Arc<AtomicU64>,
    pub brake: Arc<Brake>,
}

impl Inbox {
    /// What's sent to it comes out at the other end.
    pub fn new() -> (Self, Receiver<Job>) {
        let (jobs, received) = channel();
        let inbox = Self {
            jobs,
            sent: Arc::new(AtomicU64::new(0)),
            brake: Arc::default(),
        };
        (inbox, received)
    }

    /// Returns false if the thread is gone, and so is the job. Whoever waits for a reply is told.
    pub fn send(&self, job: Job) -> bool {
        self.give(job).is_none()
    }

    /// Returns the job if the thread is gone.
    fn give(&self, job: Job) -> Option<Job> {
        self.sent.fetch_add(1, Ordering::SeqCst);
        self.jobs.send(job).err().map(|SendError(job)| job)
    }
}

/// Ends what a turn has started. The thread of its session may be waiting for a slow disk, but the
/// user wants an end now.
#[derive(Default)]
pub struct Brake(Mutex<(Option<PromptId>, CancellationToken)>);

impl Brake {
    /// For something that this turn starts.
    pub fn token(&self, turn: Option<PromptId>) -> CancellationToken {
        self.of(turn).child_token()
    }

    /// Also ends what the turn starts from now on.
    pub fn pull(&self, turn: Option<PromptId>) {
        self.of(turn).cancel();
    }

    /// For other threads. They can't know which turn comes next.
    fn pull_if_current(&self, turn: PromptId) {
        let current = self.lock();
        if current.0 == Some(turn) {
            current.1.cancel();
        }
    }

    fn lock(&self) -> MutexGuard<'_, (Option<PromptId>, CancellationToken)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn of(&self, turn: Option<PromptId>) -> CancellationToken {
        let mut current = self.lock();
        if current.0 != turn {
            *current = (turn, CancellationToken::new());
        }
        current.1.clone()
    }
}

/// Shows from outside whether a thread gets on.
pub struct Pulse {
    received: AtomicU64,
    /// When the current job has started, in milliseconds since `zero`. Zero if there's none.
    busy_since: AtomicU64,
    is_reported: AtomicBool,
    zero: Instant,
}

impl Pulse {
    fn new() -> Self {
        Self {
            received: AtomicU64::new(0),
            busy_since: AtomicU64::new(0),
            is_reported: AtomicBool::new(false),
            zero: Instant::now(),
        }
    }

    pub fn start(&self) {
        self.received.fetch_add(1, Ordering::SeqCst);
        let since = self.zero.elapsed().as_millis() as u64;
        self.busy_since.store(since.max(1), Ordering::Relaxed);
    }

    pub fn end(&self) {
        self.busy_since.store(0, Ordering::Relaxed);
        self.is_reported.store(false, Ordering::Relaxed);
    }

    fn busy_for(&self) -> Option<Duration> {
        match self.busy_since.load(Ordering::Relaxed) {
            0 => None,
            since => Some(
                self.zero
                    .elapsed()
                    .saturating_sub(Duration::from_millis(since)),
            ),
        }
    }
}

#[derive(Default)]
pub struct Sessions {
    inner: Mutex<Inner>,
    /// Somebody has left.
    left: Condvar,
}

#[derive(Default)]
struct Inner {
    threads: HashMap<SessionId, Thread>,
    crashes: HashMap<SessionId, (u32, Instant)>,
}

struct Thread {
    inbox: Inbox,
    pulse: Arc<Pulse>,
    /// More current than what's in the store's list.
    summary: Option<SessionSummary>,
    /// Only current while somebody waits for all sessions to come to rest.
    business: Business,
}

impl Sessions {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Gives a job to a session. If it has no thread, it gets one.
    pub fn send(&self, host: &Arc<Host>, id: SessionId, job: Job) {
        let mut job = job;
        // The thread may have crashed a moment ago. Then the next one gets the job.
        for _ in 0..2 {
            let mut inner = self.lock();
            // As long as the lock is held, the thread can't leave.
            let thread = inner.threads.entry(id).or_insert_with(|| start(host, id));
            match thread.inbox.give(job) {
                None => return,
                Some(back) => job = back,
            }
            let gone = inner.threads.remove(&id);
            drop(inner);
            reset(host, gone);
        }
    }

    /// Ends what this turn has started, if it's the one that's running. The session gets to know
    /// that the user wants this from a [`Job::Act`] that has to come first.
    pub fn brake(&self, id: SessionId, turn: PromptId) {
        if let Some(thread) = self.lock().threads.get(&id) {
            thread.inbox.brake.pull_if_current(turn);
        }
    }

    /// The same, but only if the session has a thread already. Returns false if it doesn't.
    pub fn tell(&self, id: SessionId, job: Job) -> bool {
        let inner = self.lock();
        let thread = inner.threads.get(&id);
        thread.is_some_and(|thread| thread.inbox.send(job))
    }

    /// All that have a thread at the moment.
    pub fn ids(&self) -> Vec<SessionId> {
        self.lock().threads.keys().copied().collect()
    }

    pub fn tell_all(&self, job: impl Fn() -> Job) {
        for thread in self.lock().threads.values() {
            thread.inbox.send(job());
        }
    }

    /// Whether the thread may end. Not if there's another job for it.
    pub fn leave(&self, id: SessionId) -> bool {
        let mut inner = self.lock();
        let has_all = inner.threads.get(&id).is_none_or(|thread| {
            let sent = thread.inbox.sent.load(Ordering::SeqCst);
            sent == thread.pulse.received.load(Ordering::SeqCst)
        });
        if has_all {
            inner.threads.remove(&id);
            self.left.notify_all();
        }
        has_all
    }

    /// What this session is doing, see [`Handover::round`](crate::handover::Handover::round).
    pub fn note(&self, id: SessionId, business: Business) {
        if let Some(thread) = self.lock().threads.get_mut(&id) {
            thread.business = business;
        }
    }

    pub fn business(&self) -> Vec<Business> {
        let inner = self.lock();
        let threads = inner.threads.values().map(|thread| {
            let sent = thread.inbox.sent.load(Ordering::SeqCst);
            let has_all = sent == thread.pulse.received.load(Ordering::SeqCst);
            // It could start something with the next job, for example a call that was just approved.
            let is_busy = !has_all || thread.pulse.busy_for().is_some();
            let business = thread.business.clone();
            Business {
                is_waiting: business.is_waiting || is_busy,
                ..business
            }
        });
        threads.collect()
    }

    /// Waits until all threads have left. Returns false if it took too long.
    pub fn wait_until_empty(&self, patience: Duration) -> bool {
        let inner = self.lock();
        let is_busy = |inner: &mut Inner| !inner.threads.is_empty();
        let waited = self.left.wait_timeout_while(inner, patience, is_busy);
        let (inner, _) = waited.unwrap_or_else(PoisonError::into_inner);
        inner.threads.is_empty()
    }

    pub fn remember(&self, id: SessionId, summary: SessionSummary) {
        if let Some(thread) = self.lock().threads.get_mut(&id) {
            thread.summary = Some(summary);
        }
    }

    /// The summary of an open session.
    pub fn summary(&self, id: SessionId) -> Option<SessionSummary> {
        self.lock().threads.get(&id)?.summary.clone()
    }

    pub fn forget(&self, id: SessionId) {
        if let Some(thread) = self.lock().threads.get_mut(&id) {
            thread.summary = None;
        }
    }

    /// What all open sessions look like at the moment.
    pub fn summaries(&self) -> HashMap<SessionId, SessionSummary> {
        let inner = self.lock();
        let threads = inner.threads.iter();
        let summaries = threads.filter_map(|(id, thread)| Some((*id, thread.summary.clone()?)));
        summaries.collect()
    }

    /// Writes into the log which threads don't get on.
    pub fn report_slow_jobs(&self) {
        for (session, thread) in &self.lock().threads {
            let slow = thread.pulse.busy_for().filter(|time| *time > SLOW_JOB);
            if let Some(time) = slow
                && !thread.pulse.is_reported.swap(true, Ordering::Relaxed)
            {
                tracing::error!(%session, ?time, "a session has been busy with one job for long");
            }
        }
    }

    /// Everything about the session is on the disk, so it can simply be opened again. What was
    /// running is lost.
    fn crashed(&self, host: &Arc<Host>, id: SessionId, pulse: &Arc<Pulse>) {
        let mut inner = self.lock();
        // There may already be a new one.
        let is_it = |thread: &mut Thread| Arc::ptr_eq(&thread.pulse, pulse);
        let gone = inner.threads.get_mut(&id).is_some_and(is_it);
        let gone = gone.then(|| inner.threads.remove(&id)).flatten();
        self.left.notify_all();
        let is_recent = |last: &Instant| last.elapsed() <= FORGET_CRASHES;
        inner.crashes.retain(|_, (_, last)| is_recent(last));
        let (count, last) = inner.crashes.entry(id).or_insert((0, Instant::now()));
        *count += 1;
        *last = Instant::now();
        let count = *count;
        drop(inner);

        reset(host, gone);
        if count > MOST_CRASHES {
            tracing::error!(session = %id, "a session keeps crashing, so it stays closed");
            return;
        }
        tracing::error!(session = %id, "a session has crashed, so it's opened again");
        let host = host.clone();
        host.clone().work.spawn(async move {
            tokio::time::sleep(Duration::from_secs(1 << count)).await;
            host.sessions.send(&host, id, Job::GoOn { failures: 0 });
        });
    }
}

/// Nobody knows what clients were told last about a session that has crashed. They come back at
/// once, so by then its thread mustn't be in the way any more.
fn reset(host: &Host, gone: Option<Thread>) {
    if let Some(summary) = gone.and_then(|thread| thread.summary)
        && let Some(Channel::Session(name)) = Channel::parse(&summary.resource)
    {
        host.hub.reset(&names::chat_uri(name));
        host.hub.reset(&names::session_uri(name));
    }
}

fn start(host: &Arc<Host>, id: SessionId) -> Thread {
    let (inbox, received) = Inbox::new();
    let pulse = Arc::new(Pulse::new());
    let thread = Thread {
        inbox: inbox.clone(),
        pulse: pulse.clone(),
        summary: None,
        business: Business::default(),
    };
    let host = host.clone();
    let run = move || {
        let actor = Actor::new(host.clone(), id, received, inbox);
        if catch_unwind(AssertUnwindSafe(|| actor.run(&pulse))).is_err() {
            host.sessions.crashed(&host, id, &pulse);
        }
    };
    let name = format!("session {id}");
    if let Err(error) = thread::Builder::new().name(name).spawn(run) {
        be_silent_if_ending();
        // Everyone who sends it a job finds out.
        tracing::error!(session = %id, %error, "couldn't start a thread");
    }
    thread
}
