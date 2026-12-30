//! Commands that go on after their calls have returned.
//!
//! Every command has a thread that looks after it until it has ended. So nothing has to change there
//! when its call returns early. From then on, others only find it in here.

use std::{
    collections::BTreeMap,
    future, io, mem,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use sepulkit_core::{
    id::{ExecutionId, SessionId},
    message::Part,
    tool::{Background, ToolOutcome},
};
use tokio::{sync::watch, time::sleep};
use tokio_util::sync::CancellationToken;

use super::output::{Collected, Output, RECENT};
use crate::process::{Limit, Stop};

/// How many of them a session can have. The user sees all of them, and each one takes memory.
const MOST: usize = 10;

/// How long a call waits for a command that should go on in the background. If a server can't start,
/// it has said so by then.
const FIRST_LOOK: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

/// How long it waits for any other command when nobody can wait any longer. Most commands end by
/// themselves in that time.
const LAST_CHANCE: Duration = Duration::from_secs(1);

/// All of them, for all sessions of a host. What has ended stays in here until its session knows that.
#[derive(Clone, Default)]
pub struct Ongoing(Arc<All>);

struct All {
    commands: Mutex<BTreeMap<ExecutionId, Arc<Watched>>>,
    /// See [`FIRST_LOOK`]. In milliseconds.
    first_look: AtomicU64,
}

impl Default for All {
    fn default() -> Self {
        Self {
            commands: Mutex::default(),
            first_look: AtomicU64::new(FIRST_LOOK.as_millis() as u64),
        }
    }
}

impl Drop for All {
    fn drop(&mut self) {
        let all = &mut self.commands;
        let all = all.get_mut().unwrap_or_else(PoisonError::into_inner);
        all.values().for_each(|command| command.stop.fire());
    }
}

/// What's known about one of them.
#[derive(Clone, Debug)]
pub struct Look {
    /// As the agent has written it.
    pub command: String,
    /// Gets everything that it writes.
    pub file: PathBuf,
    /// The latest of that.
    pub output: String,
    /// How long it hasn't written anything.
    pub silence: Duration,
    /// How much processor time it has used, together with everything that it has started. `None` if
    /// nobody can say that.
    pub used: Option<Duration>,
}

impl Ongoing {
    fn all(&self) -> MutexGuard<'_, BTreeMap<ExecutionId, Arc<Watched>>> {
        let all = self.0.commands.lock();
        all.unwrap_or_else(PoisonError::into_inner)
    }

    /// For tests that have no time for the real one: calls return this long after their commands have
    /// begun, if those should go on in the background.
    pub fn look_after(&self, time: Duration) {
        let time = time.as_millis() as u64;
        self.0.first_look.store(time, Ordering::Relaxed);
    }

    pub(super) fn first_look(&self) -> Duration {
        Duration::from_millis(self.0.first_look.load(Ordering::Relaxed))
    }

    pub(super) fn add(&self, command: Arc<Watched>) {
        self.all().insert(command.call, command);
    }

    fn get(&self, call: ExecutionId) -> Option<Arc<Watched>> {
        self.all().get(&call).cloned()
    }

    /// Those of a session, also if one has just ended.
    pub fn of(&self, session: SessionId) -> Vec<ExecutionId> {
        let all = self.all();
        let of_session = all.values().filter(|command| command.session == session);
        of_session.map(|command| command.call).collect()
    }

    /// Waits for its end, and returns what the agent has to know about that. `None` if it isn't in
    /// here.
    pub async fn end_of(&self, call: ExecutionId) -> Option<ToolOutcome> {
        let command = self.get(call)?;
        let mut end = command.end.subscribe();
        end.wait_for(Option::is_some).await.ok()?.clone()
    }

    /// Its end has arrived.
    pub fn forget(&self, call: ExecutionId) {
        self.all().remove(&call);
    }

    /// Ends it, together with everything that it has started. That takes a moment.
    pub fn stop(&self, call: ExecutionId) {
        if let Some(command) = self.get(call) {
            command.stop.fire();
        }
    }

    pub fn look(&self, call: ExecutionId) -> Option<Look> {
        let command = self.get(call)?;
        let output = command.output();
        Some(Look {
            command: command.text.clone(),
            file: output.file().to_owned(),
            output: output.latest(RECENT),
            silence: output.silence(),
            used: command.used(),
        })
    }

    /// What the agent has to know about a task that has done hardly anything for a long time.
    pub fn silence_of(&self, call: ExecutionId) -> Option<Vec<Part>> {
        let text = super::silence_of(&*self.get(call)?, &self.name_of(call)?);
        Some(vec![Part::Text(text)])
    }

    /// Why this session can't have another one.
    pub(super) fn are_too_many(&self, session: SessionId) -> Option<String> {
        let has_ended = |call| self.get(call).is_none_or(|it| it.end.borrow().is_some());
        let mut calls = self.of(session);
        calls.retain(|call| !has_ended(*call));
        if calls.len() < MOST {
            return None;
        }
        let lines = calls.iter().filter_map(|call| {
            let command = super::in_short(&self.get(*call)?.text);
            Some(format!("{}  {command}", self.name_of(*call)?))
        });
        Some(format!(
            "The command wasn't started, because {MOST} are the most that can run in the background, \
             and these do:\n{}\nTo stop one of them: sepulkit running --stop ID",
            lines.collect::<Vec<_>>().join("\n")
        ))
    }

    /// The end of its ID, with as many digits as it takes to tell it from the others of its session.
    /// `sepulkit` finds it by that.
    pub(super) fn name_of(&self, call: ExecutionId) -> Option<String> {
        let command = self.get(call)?;
        let (id, others) = (call.to_string(), self.of(command.session));
        let others = others.iter().filter(|other| **other != call);
        let others: Vec<String> = others.map(ToString::to_string).collect();
        let is_unique = |end: &&str| !others.iter().any(|other| other.ends_with(end));
        let mut ends = (6..id.len()).filter_map(|digits| id.get(id.len() - digits..));
        Some(ends.find(is_unique).unwrap_or(&id).to_owned())
    }
}

/// A command, from its start to its end.
pub(super) struct Watched {
    pub call: ExecutionId,
    session: SessionId,
    text: String,
    pub stop: Stop,
    pub limit: Limit,
    output: Mutex<Output>,
    phase: Mutex<Phase>,
    has_begun: watch::Sender<bool>,
    /// Only if its call doesn't wait for that any more.
    end: watch::Sender<Option<ToolOutcome>>,
    /// In milliseconds, see [`Look::used`].
    used: AtomicU64,
}

const UNKNOWN: u64 = u64::MAX;

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// Its call waits for it.
    Attached,
    LetGo,
    Over,
}

impl Watched {
    pub fn new(
        call: ExecutionId,
        session: SessionId,
        text: String,
        limit: Option<Duration>,
        output: Output,
    ) -> io::Result<Self> {
        Ok(Self {
            call,
            session,
            text,
            stop: Stop::new()?,
            limit: Limit::new(limit),
            output: Mutex::new(output),
            phase: Mutex::new(Phase::Attached),
            has_begun: watch::Sender::new(false),
            end: watch::Sender::new(None),
            used: AtomicU64::new(UNKNOWN),
        })
    }

    /// As the agent has written it.
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn output(&self) -> MutexGuard<'_, Output> {
        self.output.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn phase(&self) -> MutexGuard<'_, Phase> {
        self.phase.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn begins(&self) {
        self.has_begun.send_replace(true);
    }

    pub fn has_used(&self, time: Duration) {
        let time = u64::try_from(time.as_millis()).unwrap_or(UNKNOWN);
        self.used.store(time, Ordering::Relaxed);
    }

    /// See [`Look::used`].
    pub fn used(&self) -> Option<Duration> {
        let used = self.used.load(Ordering::Relaxed);
        (used != UNKNOWN).then(|| Duration::from_millis(used))
    }

    /// Waits until its call should return without it, and says as what it goes on.
    pub async fn time_to_let_go(
        &self,
        wanted: Option<Background>,
        first_look: Duration,
        detach: &CancellationToken,
    ) -> Background {
        let after_a_look = async {
            let Some(kind) = wanted else {
                return future::pending().await;
            };
            let mut begun = self.has_begun.subscribe();
            let _ = begun.wait_for(|has_begun| *has_begun).await;
            sleep(first_look).await;
            kind
        };
        let when_told = async {
            detach.cancelled().await;
            sleep(LAST_CHANCE).await;
            wanted.unwrap_or(Background::Task)
        };
        tokio::select! {
            kind = after_a_look => kind,
            kind = when_told => kind,
        }
    }

    /// Its call returns with what there is by now. `None` if it's over anyway.
    pub fn let_go(&self) -> Option<Collected> {
        let mut phase = self.phase();
        if *phase != Phase::Attached {
            return None;
        }
        *phase = Phase::LetGo;
        Some(self.output().so_far())
    }

    /// From now on, nobody can let go of it any more. Returns whether somebody has done that.
    pub fn is_over(&self) -> bool {
        mem::replace(&mut *self.phase(), Phase::Over) == Phase::LetGo
    }

    pub fn has_ended(&self, outcome: ToolOutcome) {
        self.end.send_replace(Some(outcome));
    }

    /// For when nobody waits for its call any more. If it goes on without that, it can do so.
    pub fn stop_unless_let_go(&self) {
        if *self.phase() == Phase::Attached {
            self.stop.fire();
        }
    }
}
