//! Commands that go on after their calls have returned.
//!
//! Every command has a thread that looks after it until it has ended. So nothing has to change there
//! when its call returns early.
//!
//! When Sepulkit changes to another version, they move on to the next host. For that, the thread lets go
//! of the command, and this host [holds](Held) it and sends the other one everything that it needs to
//! look after it. That one [has a look](Offered), and says whether it can. Only then, this host decides
//! who has it from now on, because somebody may have stopped it in the meantime. The command doesn't
//! notice. At most, it has to wait for a moment until somebody reads what it writes.
//!
//! When a command is over, the [servers of build tools](servers) can stay. And when it reaches its limit, it only
//! has to end if it does [nothing any more](limits).

use std::{
    collections::{BTreeMap, BTreeSet},
    future, io, mem,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
        mpsc::Sender,
    },
    time::{Duration, Instant},
};

use sepulkit_core::{
    id::{ExecutionId, SessionId},
    message::Part,
    tool::{Background, ToolOutcome},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::{
    sync::{Notify, oneshot, watch},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use super::{
    Trouble, Went,
    folders::{self, STARTING},
    output::{self, Collected, Output, RECENT},
};
use crate::{
    Hidden, checks, paths,
    process::{Call, Effort, End, Limit, Packed, Paused, Stays, Stop, Thing, ThingRef, Watch},
};

mod limits;
mod servers;
pub use limits::{SHORT_LIMIT, keep_limits_up_to};
use limits::{Verdict, Work};
use servers::Servers;

/// How many of them a session can have. The user sees all of them, and each one takes memory.
const MOST: usize = 10;

/// How long a call waits for a command that should go on in the background. If a server can't start,
/// it has said so by then.
const FIRST_LOOK: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

/// The same for a server that says when it's ready. A browser needs its time on a computer that's busy.
const LONGEST_FIRST_LOOK: Duration = Duration::from_secs(60);

/// The same if it says itself that it needs longer, for example because it waits for the user.
const LONGEST_WAIT: Duration = Duration::from_secs(30 * 60);

/// How long it waits for any other command when nobody can wait any longer. Of those that have begun less than a second
/// ago, one in four ends in that time.
const LAST_CHANCE: Duration = Duration::from_secs(1);

/// Once a command has run for this long, nobody waits for its end any more. Only one or two in 100 would end within the
/// next second.
const YOUNG: Duration = Duration::from_secs(2);

/// How long the thread of a command may take to let go of it. Usually it does that at once. But it can't as long as the
/// shell is still starting, and on a busy computer, that can take many seconds. A command that nobody waits for ends with
/// this host.
const LONGEST_HOLD: Duration = Duration::from_secs(10);

/// All commands that are running, for all sessions of a host. Those that go on without their calls stay
/// in here after their end, until their session knows that.
#[derive(Clone, Default)]
pub struct Ongoing(Arc<All>);

struct All {
    commands: Mutex<BTreeMap<ExecutionId, Arc<Watched>>>,
    /// There's one more.
    added: Notify,
    servers: Mutex<Servers>,
    /// Makes the thread that looks at the servers do it at once. `None` if there's nothing to look at.
    wake: Mutex<Option<Sender<()>>>,
    /// Those that another host has now. Servers that are still here may be at work for them.
    moved: Mutex<BTreeSet<String>>,
    /// Those whose commands are over, as long as a server could still have something of them.
    over: Mutex<BTreeSet<String>>,
    /// See [`FIRST_LOOK`]. In milliseconds.
    first_look: AtomicU64,
    /// Where commands can have folders of their own.
    folders: OnceLock<PathBuf>,
    /// What nobody should see in their output.
    hidden: Hidden,
}

impl Default for All {
    fn default() -> Self {
        Self {
            commands: Mutex::default(),
            added: Notify::new(),
            servers: Mutex::default(),
            wake: Mutex::default(),
            moved: Mutex::default(),
            over: Mutex::default(),
            first_look: AtomicU64::new(FIRST_LOOK.as_millis() as u64),
            folders: OnceLock::new(),
            hidden: Hidden::default(),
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
    /// How much processor time it has used, together with everything that it has started, and with the
    /// servers of build tools that may work for it. The next host doesn't know what those have done before,
    /// so this can also be less after a while. `None` as long as nobody has measured it.
    pub used: Option<Duration>,
    /// How many bytes it has read and written, without those servers. The same goes for this.
    pub moved: Option<u64>,
    /// Whether it should have ended by now, because it was given less time.
    pub is_over_time: bool,
}

impl Ongoing {
    /// Nobody sees what's hidden, also in the output of commands that come from [another host](Self::take).
    pub fn new(hidden: Hidden) -> Self {
        let mut all = All::default();
        all.hidden = hidden;
        Self(Arc::new(all))
    }

    pub(super) fn hidden(&self) -> &Hidden {
        &self.0.hidden
    }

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

    /// From now on, each command can have a [folder of its own](folders) in this one. Returns what removes
    /// those of commands that are gone. That can take a while.
    pub fn give_folders(&self, all: PathBuf) -> impl FnOnce() + Send + 'static {
        let known = self.all();
        let known = known.values().filter_map(|command| command.folder.clone());
        let left = folders::left_in(&all, &known.collect::<Vec<_>>());
        let _ = self.0.folders.set(all);
        move || left.iter().for_each(|folder| folders::remove(folder))
    }

    /// Some of them may still be in use although their commands have ended. Before the host ends, this gives them some
    /// more time. Blocks.
    pub fn wait_for_folders(&self, longest: Duration) {
        folders::wait_for_late(longest);
    }

    pub(super) fn folder_of(&self, call: ExecutionId) -> Option<PathBuf> {
        Some(folders::of(self.0.folders.get()?, call))
    }

    pub(super) fn first_look(&self) -> Duration {
        Duration::from_millis(self.0.first_look.load(Ordering::Relaxed))
    }

    pub(super) fn add(&self, command: Arc<Watched>) {
        *command.belongs_to() = Arc::downgrade(&self.0);
        self.all().insert(command.call, command);
        self.0.added.notify_one();
    }

    /// Waits until a command is running. Only for one at a time.
    pub async fn until_one_runs(&self) {
        while self.all().is_empty() {
            self.0.added.notified().await;
        }
    }

    /// The session whose agent runs the command of this call. `None` if that isn't running here.
    pub fn session_of(&self, call: &str) -> Option<SessionId> {
        let all = self.all();
        let command = all.values().find(|it| it.call.to_string() == call);
        command.map(|command| command.session)
    }

    fn get(&self, call: ExecutionId) -> Option<Arc<Watched>> {
        self.all().get(&call).cloned()
    }

    /// Whether the command of this call hasn't ended yet, also if its call still waits for it.
    pub(crate) fn has(&self, call: &str) -> bool {
        self.all().keys().any(|it| it.to_string() == call)
    }

    /// For servers that have started something for a call. Another Sepulkit can have such calls, too.
    fn about(&self, call: &str) -> Call {
        let has = |calls: &Mutex<BTreeSet<String>>| {
            let calls = calls.lock().unwrap_or_else(PoisonError::into_inner);
            calls.contains(call)
        };
        if has(&self.0.over) {
            Call::IsOver
        } else if has(&self.0.moved) || self.has(call) {
            Call::Runs
        } else {
            Call::IsUnknown
        }
    }

    fn over(&self) -> MutexGuard<'_, BTreeSet<String>> {
        self.0.over.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// There's no server that could have something of the calls that are over. Unless a command is running that
    /// brings one.
    fn forget_calls(&self) {
        let is_over = |call: &ExecutionId| self.over().contains(&call.to_string());
        let are_all_over = self.all().keys().all(is_over);
        if are_all_over {
            self.over().clear();
        }
    }

    /// Those of a session that go on without their calls, also if one has just ended.
    pub fn of(&self, session: SessionId) -> Vec<ExecutionId> {
        let all = self.all();
        let of_session = all.values().filter(|command| command.session == session);
        let of_session = of_session.filter(|command| command.was_let_go());
        of_session.map(|command| command.call).collect()
    }

    /// Whether one of those is locked in.
    pub(super) fn has_locked(&self, session: SessionId) -> bool {
        let mut calls = self.of(session).into_iter();
        calls.any(|call| self.get(call).is_some_and(|it| it.stranger.is_some()))
    }

    /// The sessions that have some.
    pub fn sessions(&self) -> BTreeSet<SessionId> {
        let all = self.all();
        let all = all.values().filter(|command| command.was_let_go());
        all.map(|command| command.session).collect()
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

    /// Ends it, together with everything that it has started. That takes a moment. `false` if another
    /// host has it by now. Only that one can do it then.
    pub fn stop(&self, call: ExecutionId) -> bool {
        let Some(command) = self.get(call) else {
            return true;
        };
        {
            let mut phase = command.phase();
            match *phase {
                Phase::Moved => return false,
                Phase::LetGo => *phase = Phase::Stopping,
                Phase::Attached | Phase::Stopping | Phase::Over => {}
            }
        }
        command.stop.fire();
        true
    }

    pub fn look(&self, call: ExecutionId) -> Option<Look> {
        let command = self.get(call)?;
        let (used, moved) = {
            let work = command.work();
            (work.used, work.moved)
        };
        let output = command.output();
        Some(Look {
            command: command.text.clone(),
            file: output.file().to_owned(),
            output: output.latest(RECENT),
            silence: output.silence(),
            used,
            moved,
            is_over_time: command.is_over_time(),
        })
    }

    /// What the agent has to know about a task that has done hardly anything for a long time.
    pub fn silence_of(&self, call: ExecutionId) -> Option<Vec<Part>> {
        let text = super::silence_of(&*self.get(call)?, &self.name_of(call)?);
        Some(vec![Part::Text(text)])
    }

    /// All that go on without their calls and that nobody wants to end.
    pub fn on_their_own(&self) -> Vec<ExecutionId> {
        let all = self.all();
        let all = all
            .values()
            .filter(|command| *command.phase() == Phase::LetGo && command.end.borrow().is_none());
        all.map(|command| command.call).collect()
    }

    /// Whether another host could take this over, now or as soon as its call has returned.
    pub fn can_move(&self, call: ExecutionId) -> bool {
        self.get(call).is_some_and(|command| {
            let is_here = matches!(*command.phase(), Phase::Attached | Phase::LetGo);
            is_here && command.end.borrow().is_none()
        })
    }

    /// Keeps what somebody knows about it who isn't in here. It moves along, so it can be an older
    /// version that asks for it.
    pub fn remember(&self, call: ExecutionId, what: Value) {
        if let Some(command) = self.get(call) {
            *command.remembered() = what;
        }
    }

    pub fn remembered(&self, call: ExecutionId) -> Option<Value> {
        Some(self.get(call)?.remembered().clone())
    }

    /// The folders with Sepulkit's own programs in which any of them may look for one. Those of an
    /// earlier version can be among them.
    pub fn programs(&self) -> BTreeSet<PathBuf> {
        let all = self.all();
        let running = all.values().filter(|it| it.end.borrow().is_none());
        running.flat_map(|it| it.programs.iter().cloned()).collect()
    }

    /// Makes its thread let go of it, so that another host can have it. It goes on in the meantime.
    /// `None` if its call still waits for it, or if it's just ending.
    pub async fn hold(&self, call: ExecutionId) -> Option<Held> {
        let command = self.get(call)?;
        if *command.phase() != Phase::LetGo {
            return None;
        }
        let (holder, paused) = oneshot::channel();
        *command.holder() = Some(holder);
        let mut wanted = Wanted {
            command: &command,
            paused,
        };
        command.stop.pause();
        // If it ends from now on, it takes the holder away. But if it has ended just before that, nobody answers.
        if command.end.borrow().is_some() {
            return None;
        }
        let paused = timeout(LONGEST_HOLD, &mut wanted.paused).await.ok()?.ok()?;
        drop(wanted);
        let paused = Some(paused);
        Some(Held { command, paused })
    }

    /// Finds out whether this host can look after a command that another one [holds](Self::hold).
    pub fn take(&self, package: &[u8], things: Vec<Thing>) -> Result<Offered, String> {
        let package = serde_json::from_slice(package).map_err(|error| error.to_string())?;
        let (command, program) =
            Watched::unpack(package, self.hidden()).map_err(|error| error.to_string())?;
        let paused = Paused::unpack(program, things).map_err(|error| error.to_string())?;
        Ok(Offered {
            ongoing: self.clone(),
            command: Some((Arc::new(command), paused)),
        })
    }

    /// Has everything from now on that's in the other one.
    pub fn join(&self, other: &Ongoing) {
        let others = mem::take(&mut *other.all());
        others.into_values().for_each(|command| self.add(command));
        self.join_servers(other);
    }

    /// Those of a session that haven't ended.
    fn running(&self, session: SessionId) -> Vec<ExecutionId> {
        let has_ended = |call| self.get(call).is_none_or(|it| it.end.borrow().is_some());
        let mut calls = self.of(session);
        calls.retain(|call| !has_ended(*call));
        calls
    }

    fn has_room(&self, session: SessionId) -> bool {
        self.running(session).len() < MOST
    }

    /// Why this session can't have another one.
    pub(super) fn are_too_many(&self, session: SessionId) -> Option<String> {
        let calls = self.running(session);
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

/// Somebody waits until they can [hold](Ongoing::hold) this. If they give up at the very moment in which
/// they get it, it goes on in here.
struct Wanted<'a> {
    command: &'a Arc<Watched>,
    paused: oneshot::Receiver<Paused>,
}

impl Drop for Wanted<'_> {
    fn drop(&mut self) {
        self.paused.close();
        if let Ok(paused) = self.paused.try_recv() {
            super::go_on(Arc::clone(self.command), paused);
        }
    }
}

/// A command that nobody looks after at the moment, because it's about to move to another host. Dropping
/// this lets it go on in here.
pub struct Held {
    command: Arc<Watched>,
    paused: Option<Paused>,
}

impl Held {
    pub fn call(&self) -> ExecutionId {
        self.command.call
    }

    pub fn session(&self) -> SessionId {
        self.command.session
    }

    /// What the other host needs to [take](Ongoing::take) it. It has to have the things before this one
    /// closes them.
    pub fn pack(&self) -> Result<(Vec<u8>, Vec<ThingRef<'_>>), String> {
        let paused = self.paused.as_ref().ok_or("nobody has it")?;
        let (program, things) = paused.pack();
        let package = serde_json::to_vec(&self.command.pack(program));
        Ok((package.map_err(|error| error.to_string())?, things))
    }

    /// Decides who has it. If it's the other host, nobody can [stop](Ongoing::stop) it in here from now
    /// on. `false` if somebody has just done that. Then it has to stay.
    pub fn goes(&self) -> bool {
        let mut phase = self.command.phase();
        if *phase == Phase::LetGo {
            *phase = Phase::Moved;
        }
        *phase == Phase::Moved
    }

    /// The other host knows that it has it.
    pub fn has_moved(mut self) {
        if let Some(all) = self.command.all() {
            let moved = all.0.moved.lock();
            let mut moved = moved.unwrap_or_else(PoisonError::into_inner);
            moved.insert(self.command.call.to_string());
        }
        if let Some(paused) = self.paused.take() {
            paused.let_go();
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let Some(paused) = self.paused.take() else {
            return;
        };
        {
            let mut phase = self.command.phase();
            if *phase == Phase::Moved {
                *phase = Phase::LetGo;
            }
        }
        super::go_on(Arc::clone(&self.command), paused);
    }
}

/// A command that another host holds. Dropping this leaves it there. If that host is gone, the command
/// ends.
pub struct Offered {
    ongoing: Ongoing,
    command: Option<(Arc<Watched>, Paused)>,
}

impl Offered {
    /// Looks after it from now on.
    pub fn accept(mut self) {
        if let Some((command, paused)) = self.command.take() {
            self.ongoing.add(Arc::clone(&command));
            super::go_on(command, paused);
        }
    }
}

impl Drop for Offered {
    fn drop(&mut self) {
        if let Some((_, paused)) = self.command.take() {
            paused.let_go();
        }
    }
}

/// What another host has to know about a command. It can be another version, so this may only grow.
#[derive(Serialize, Deserialize)]
struct Package {
    call: ExecutionId,
    session: SessionId,
    command: String,
    /// How long ago it was started.
    age: Duration,
    limit: Option<Duration>,
    output: output::Packed,
    program: Packed,
    /// See [`Look::used`].
    #[serde(default)]
    used: Option<Duration>,
    /// See [`Ongoing::programs`].
    #[serde(default)]
    programs: Vec<PathBuf>,
    /// See [`Ongoing::remember`].
    #[serde(default)]
    remembered: Value,
    /// Where it was started.
    #[serde(default)]
    place: Option<PathBuf>,
    /// See [`Ongoing::give_folders`].
    #[serde(default)]
    folder: Option<PathBuf>,
    /// See [`Watched::is_server`].
    #[serde(default)]
    is_server: bool,
    /// See [`Watched::expected`].
    #[serde(default)]
    expected: Option<Duration>,
    /// See [`Watched::stranger`].
    #[serde(default)]
    stranger: Option<PathBuf>,
}

/// A command, from its start to its end.
pub(super) struct Watched {
    /// Where it is, together with all others.
    belongs_to: Mutex<Weak<All>>,
    pub call: ExecutionId,
    session: SessionId,
    text: String,
    pub stop: Stop,
    /// When somebody has to decide whether it may go on.
    pub limit: Limit,
    /// The limit that it was started with, even if it has none any more.
    expected: Option<Duration>,
    /// What has become of it then.
    verdict: Mutex<Option<Verdict>>,
    /// Whether its call should return because of that.
    is_past_limit: watch::Sender<bool>,
    /// When it was started, maybe by another host.
    since: Instant,
    output: Mutex<Output>,
    phase: Mutex<Phase>,
    has_begun: watch::Sender<bool>,
    /// Only if its call doesn't wait for that any more.
    end: watch::Sender<Option<ToolOutcome>>,
    /// Whoever wants to [hold](Ongoing::hold) it.
    holder: Mutex<Option<oneshot::Sender<Paused>>>,
    work: Mutex<Work>,
    /// See [`Ongoing::programs`].
    programs: Vec<PathBuf>,
    /// See [`Ongoing::remember`].
    remembered: Mutex<Value>,
    /// Where it was started. `None` if it comes from a host that didn't say that.
    place: Option<PathBuf>,
    /// See [`Ongoing::give_folders`]. It's only there if the command has made it.
    folder: Option<PathBuf>,
    /// Whether it stays until somebody stops it.
    pub is_server: bool,
    /// If it's locked in: what its agent has to know if it fails. The next host doesn't know that any more.
    pub about_lock: Option<&'static str>,
    /// If it's locked in: the folder that the user doesn't trust.
    pub stranger: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// Its call waits for it.
    Attached,
    /// It ended before anybody could let go of it.
    Over,
    LetGo,
    /// The same, but somebody wants it to end. So it stays here until then.
    Stopping,
    /// Another host has it now.
    Moved,
}

impl Watched {
    pub fn new(
        call: ExecutionId,
        session: SessionId,
        text: String,
        limit: Option<Duration>,
        output: Output,
        programs: Vec<PathBuf>,
        folder: Option<PathBuf>,
    ) -> io::Result<Self> {
        let now = Instant::now();
        Ok(Self {
            belongs_to: Mutex::default(),
            call,
            session,
            text,
            stop: Stop::new()?,
            limit: Limit::new(limit),
            expected: limit,
            verdict: Mutex::default(),
            is_past_limit: watch::Sender::new(false),
            since: now,
            output: Mutex::new(output),
            phase: Mutex::new(Phase::Attached),
            has_begun: watch::Sender::new(false),
            end: watch::Sender::new(None),
            holder: Mutex::default(),
            work: Mutex::new(Work::new(now)),
            programs,
            remembered: Mutex::default(),
            place: None,
            folder,
            is_server: false,
            about_lock: None,
            stranger: None,
        })
    }

    /// Says where it's started.
    pub fn in_place(self, place: &Path) -> Self {
        Self {
            place: Some(place.into()),
            ..self
        }
    }

    fn pack(&self, program: Packed) -> Package {
        Package {
            call: self.call,
            session: self.session,
            command: self.text.clone(),
            age: self.age(),
            limit: self.limit.get(),
            output: self.output().pack(),
            program,
            used: self.used(),
            programs: self.programs.clone(),
            remembered: self.remembered().clone(),
            place: self.place.clone(),
            folder: self.folder.clone(),
            is_server: self.is_server,
            expected: self.expected,
            stranger: self.stranger.clone(),
        }
    }

    fn unpack(package: Package, hidden: &Hidden) -> io::Result<(Self, Packed)> {
        let Package {
            call,
            session,
            command,
            age,
            limit,
            output,
            program,
            used,
            programs,
            remembered,
            place,
            folder,
            is_server,
            expected,
            stranger,
        } = package;
        if let Some(folder) = stranger.as_deref().and_then(|it| paths::real(it).ok()) {
            paths::git::strangers_are_in(&folder);
        }
        let now = Instant::now();
        let output = Output::unpack(output, hidden);
        let command = Self {
            since: now.checked_sub(age).unwrap_or(now),
            phase: Mutex::new(Phase::LetGo),
            has_begun: watch::Sender::new(true),
            remembered: Mutex::new(remembered),
            is_server,
            stranger,
            place,
            expected: expected.or(limit),
            // It takes a moment until somebody measures that again.
            work: Mutex::new(Work::taken_over(used, now)),
            ..Self::new(call, session, command, limit, output, programs, folder)?
        };
        Ok((command, program))
    }

    /// As the agent has written it.
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn place(&self) -> Option<&Path> {
        self.place.as_deref()
    }

    pub fn output(&self) -> MutexGuard<'_, Output> {
        self.output.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn belongs_to(&self) -> MutexGuard<'_, Weak<All>> {
        self.belongs_to
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` if nobody needs any of them any more.
    fn all(&self) -> Option<Ongoing> {
        self.belongs_to().upgrade().map(Ongoing)
    }

    fn phase(&self) -> MutexGuard<'_, Phase> {
        self.phase.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn work(&self) -> MutexGuard<'_, Work> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn verdict(&self) -> MutexGuard<'_, Option<Verdict>> {
        self.verdict.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn holder(&self) -> MutexGuard<'_, Option<oneshot::Sender<Paused>>> {
        self.holder.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn remembered(&self) -> MutexGuard<'_, Value> {
        let remembered = self.remembered.lock();
        remembered.unwrap_or_else(PoisonError::into_inner)
    }

    pub fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    /// It has ended, and so has everything that it has started. Blocks.
    pub fn remove_folder(&self) {
        if let Some(folder) = &self.folder {
            folders::remove(folder);
        }
    }

    /// How long ago it was started.
    pub fn age(&self) -> Duration {
        self.since.elapsed()
    }

    /// Whether it goes on without its call, or has done that until its end.
    pub fn was_let_go(&self) -> bool {
        let phase = *self.phase();
        matches!(phase, Phase::LetGo | Phase::Stopping | Phase::Moved)
    }

    /// For whoever looks after its program.
    pub fn watch(
        &self,
        work: impl FnOnce(Watch) -> Result<Went, Trouble>,
    ) -> Result<Went, Trouble> {
        let mut output = |bytes: Option<&[u8]>| match bytes {
            Some(bytes) => self.output().push(bytes),
            None => self.output().show(),
        };
        let own = self.call.to_string();
        let about = |call: &str| match self.all() {
            _ if call == own => Call::IsOver,
            Some(all) => all.about(call),
            None => Call::IsUnknown,
        };
        let mut went = work(Watch {
            limit: &self.limit,
            goes_on: Some(&|| self.goes_on_after_its_limit()),
            stop: &self.stop,
            output: &mut output,
            effort: &|effort, asks| self.has_done(effort, asks),
            interests: Some(checks::interest),
            talk: None,
            stays: Some(Stays {
                about: &about,
                if_stopped: self.is_server,
            }),
        });
        if let Ok(Went::Ended(ran)) = &mut went
            && let Some(all) = self.all()
        {
            if let Some(left) = ran.left.take() {
                all.keep_servers(self.session, left);
            }
            all.end_work_of_servers(self, ran.end);
        }
        went
    }

    /// Whether somebody had to end it although it wasn't done. For a server, there's no other end.
    fn was_stopped(&self, end: End) -> bool {
        match end {
            End::Exited(_) => false,
            End::Stopped => !self.is_server,
            End::TimedOut => true,
        }
    }

    /// Gives it to whoever wants to hold it. If nobody does any more, it comes back.
    pub fn hand_out(&self, paused: Paused) -> Option<Paused> {
        match self.holder().take() {
            Some(holder) => holder.send(paused).err(),
            None => Some(paused),
        }
    }

    pub fn begins(&self) {
        self.has_begun.send_replace(true);
    }

    fn has_done(&self, effort: Effort, asks: &[&'static str]) {
        let servers = self.all().map(|all| all.used_by_servers());
        let servers = servers.unwrap_or_default();
        self.work().is_now(effort, servers, asks, Instant::now());
    }

    /// See [`Look::used`].
    pub fn used(&self) -> Option<Duration> {
        self.work().used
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
            match kind {
                Background::Server => self.first_look_at_server(first_look).await,
                Background::Task => sleep(first_look).await,
            }
            kind
        };
        let when_told = async {
            detach.cancelled().await;
            sleep(LAST_CHANCE.min(YOUNG.saturating_sub(self.age()))).await;
            wanted.unwrap_or(Background::Task)
        };
        let past_its_limit = async {
            let mut is_past = self.is_past_limit.subscribe();
            let _ = is_past.wait_for(|is_past| *is_past).await;
            wanted.unwrap_or(Background::Task)
        };
        tokio::select! {
            kind = after_a_look => kind,
            kind = when_told => kind,
            kind = past_its_limit => kind,
        }
    }

    /// Until it's ready, if it can say that. Nobody knows about all others, so they only get their time.
    async fn first_look_at_server(&self, first_look: Duration) {
        const PAUSE: Duration = Duration::from_millis(50);
        let start = tokio::time::Instant::now();
        let starting = self.folder.as_ref().map(|folder| folder.join(STARTING));
        let mut was_starting = false;
        loop {
            let says = match &starting {
                Some(starting) => match tokio::fs::read_to_string(starting).await {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    // Otherwise, somebody is just writing or deleting it.
                    says => Some(says.unwrap_or_default()),
                },
                None => None,
            };
            let is_starting = says.is_some();
            let is_ready = was_starting && !is_starting;
            let longest = says.map_or(first_look, |says| match says.trim().parse() {
                Ok(seconds) => Duration::from_secs(seconds).min(LONGEST_WAIT),
                Err(_) => LONGEST_FIRST_LOOK,
            });
            if is_ready {
                // What it has printed just before that may still be on its way.
                return sleep(4 * PAUSE).await;
            }
            if start.elapsed() >= longest {
                return;
            }
            was_starting = is_starting;
            sleep(PAUSE).await;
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
        let mut phase = self.phase();
        if *phase == Phase::Attached {
            *phase = Phase::Over;
        }
        matches!(*phase, Phase::LetGo | Phase::Stopping)
    }

    pub fn has_ended(&self, outcome: ToolOutcome) {
        self.end.send_replace(Some(outcome));
        // There's nothing left to hold.
        *self.holder() = None;
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, mem::discriminant, path::Path};

    use serde_json::json;

    use super::*;

    /// All others only get the usual time, because nobody knows about them.
    #[tokio::test(start_paused = true)]
    async fn a_server_that_starts_gets_more_time() {
        let folder = tempfile::tempdir().unwrap();
        let starting = folder.path().join(STARTING);
        let output = Output::new(
            folder.path().join("1.txt"),
            Arc::new(|_| {}),
            &Hidden::default(),
        );
        let command = Watched::new(
            ExecutionId::new(),
            SessionId::new(),
            "serve".into(),
            None,
            output,
            Vec::new(),
            Some(folder.path().into()),
        );
        let command = command.unwrap();
        let usual = Duration::from_secs(5);
        let look = async |starts_at: Option<u64>, ready_at: Option<u64>, says: &str| {
            let change = async {
                if let Some(at) = starts_at {
                    sleep(Duration::from_secs(at)).await;
                    fs::write(&starting, says).unwrap();
                }
                if let Some(at) = ready_at {
                    sleep(Duration::from_secs(at)).await;
                    fs::remove_file(&starting).unwrap();
                }
            };
            let begun = tokio::time::Instant::now();
            let looked = async {
                command.first_look_at_server(usual).await;
                begun.elapsed().as_secs()
            };
            let (looked, ()) = tokio::join!(looked, change);
            let _ = fs::remove_file(&starting);
            looked
        };
        assert_eq!(look(None, None, "").await, 5);
        assert_eq!(look(Some(1), Some(1), "").await, 2);
        assert_eq!(look(Some(2), Some(30), "").await, 32);
        assert_eq!(look(Some(0), None, "").await, 60);
        assert_eq!(look(Some(0), Some(400), "600\n").await, 400);
        assert_eq!(look(Some(0), None, "600").await, 600);
        assert_eq!(look(Some(0), None, "999999").await, 1800);
    }

    #[tokio::test(start_paused = true)]
    async fn somebody_hears_when_a_command_runs() {
        let folder = tempfile::tempdir().unwrap();
        let command = || {
            let (file, hidden) = (folder.path().join("1.txt"), Hidden::default());
            let output = Output::new(file, Arc::new(|_| {}), &hidden);
            let (call, session) = (ExecutionId::new(), SessionId::new());
            let text = "build".into();
            let command = Watched::new(call, session, text, None, output, Vec::new(), None);
            Arc::new(command.unwrap())
        };
        let ongoing = Ongoing::default();
        let hears = async || {
            let longest = Duration::from_secs(60);
            timeout(longest, ongoing.until_one_runs()).await.is_ok()
        };
        assert!(!hears().await);
        // It's over before anybody has looked.
        let short = command();
        ongoing.add(short.clone());
        ongoing.forget(short.call);
        assert!(!hears().await);

        let long = command();
        let begins = async {
            sleep(Duration::from_secs(1)).await;
            ongoing.add(long.clone());
        };
        assert!(tokio::join!(hears(), begins).0);
        assert!(hears().await, "it still runs");
        let session = |call: ExecutionId| ongoing.session_of(&call.to_string());
        assert_eq!(
            (session(long.call), session(short.call)),
            (Some(long.session), None)
        );
    }

    /// This is how the first version packs a command that could do it.
    fn first_package(file: &Path) -> Value {
        fs::write(file, "one\nready\n 50%\r").unwrap();
        let time = |secs: u64| json!({ "secs": secs, "nanos": 5 });
        let parts = match cfg!(windows) {
            true => json!({
                "goes_ahead": true,
                "family": {
                    "main": 4711,
                    "mark": [49, 0, 45, 0, 50, 0],
                    "begun": { "secs_since_epoch": 1_798_610_000, "nanos_since_epoch": 5 },
                    "past": time(3),
                    "strays": [{ "id": 4712, "has_job": true }],
                    "relatives": [4712],
                },
            }),
            false => json!({ "guardian": 4711, "program": 4712 }),
        };
        json!({
            "call": "019b6f3e-0000-7000-8000-000000000001",
            "session": "019b6f3e-0000-7000-8000-000000000002",
            "command": "npm run dev",
            "age": time(7_200),
            "limit": time(9_000),
            "output": {
                "cleaner": { "partial": [195], "state": "return", "hidden": 1 },
                "excerpt": {
                    "most": [0, 4_000],
                    "head": "",
                    "tail": "ready\n",
                    "line": " 50%",
                    "starts_again": true,
                    "left_out": { "lines": 2, "bytes": 30 },
                },
                "recent": "one\nready\n 50%",
                "silence": time(60),
                "file": {
                    "path": file,
                    "largest": 52_428_800,
                    "written": 15,
                    "is_full": false,
                    "problem": null,
                },
            },
            "program": { "notes": [123, 34], "ran": time(7_199), "parts": parts },
            "used": time(180),
            "programs": ["/sepulkit/versions/0.7.0"],
            "remembered": { "looks": 3 },
        })
    }

    /// All later ones have to understand that, and it has to understand them, because users can also go back.
    #[test]
    fn versions_understand_each_other() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("1.txt");
        let first = first_package(&file);
        let package = serde_json::from_value(first.clone()).unwrap();
        let (command, program) = Watched::unpack(package, &Hidden::default()).unwrap();
        let about = |time: Duration| time.as_secs() / 60;
        assert_eq!(
            (command.text(), command.was_let_go()),
            ("npm run dev", true)
        );
        assert_eq!(
            (about(command.age()), command.limit.get().map(about)),
            (120, Some(150))
        );
        assert_eq!(about(command.output().silence()), 1);
        assert_eq!(command.used().map(about), Some(3));
        assert_eq!(*command.remembered(), json!({ "looks": 3 }));
        assert_eq!(command.programs, [Path::new("/sepulkit/versions/0.7.0")]);
        assert_eq!(command.output().latest(RECENT), "one\nready\n 50%");
        command.output().push(b"\xa9 100%\n");
        assert_eq!(
            command.output().latest(RECENT),
            "one\nready\n 50%\né 100%\n"
        );
        let written = fs::read(&file).unwrap();
        assert_eq!(written, b"one\nready\n 50%\r\xa9 100%\n");
        let now = serde_json::to_value(command.pack(program)).unwrap();
        assert!(has_all(&now, &first), "{now:#}");
    }

    /// What the last host has locked in still runs there. So this one has to hold the settings of the repository, too.
    #[cfg(windows)]
    #[test]
    fn the_next_host_knows_where_strangers_are_at_work() {
        use crate::testing::{are_settings_held, make_repository};

        let folder = tempfile::tempdir().unwrap();
        let top = paths::real(folder.path()).unwrap();
        make_repository(&top);
        let mut package = first_package(&top.join("1.txt"));
        for (stranger, is_held) in [(None, false), (Some(folder.path()), true)] {
            package["stranger"] = json!(stranger);
            let (command, program) = Watched::unpack(
                serde_json::from_value(package.clone()).unwrap(),
                &Hidden::default(),
            )
            .unwrap();
            assert_eq!(are_settings_held(&top), is_held);
            // And so does the one after that.
            assert_eq!(json!(command.pack(program))["stranger"], json!(stranger));
        }
    }

    /// Whether everything is still there, with the same names and kinds.
    fn has_all(new: &Value, old: &Value) -> bool {
        match (new, old) {
            (Value::Object(new), Value::Object(old)) => {
                let mut old = old.iter();
                old.all(|(name, old)| new.get(name).is_some_and(|new| has_all(new, old)))
            }
            _ => discriminant(new) == discriminant(old),
        }
    }
}
