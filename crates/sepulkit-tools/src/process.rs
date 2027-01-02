//! Runs a program so that it ends together with everything it has started.
//!
//! Nothing outlives the program, and nothing outlives this process either, even if it's killed.
//! What can still get away is what another program starts on request, such as a scheduled task or
//! a container.
//!
//! Only if somebody wants that, a program goes on without this process: another one gets what's
//! [open](Thing) and belongs to the program, and looks after it from then on. See [`Paused`].

use std::{
    collections::VecDeque,
    ffi::{OsStr, OsString},
    io, mem,
    ops::AddAssign,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime},
};

use serde::{Deserialize, Serialize};

mod known;
pub use known::{AboutCalls, Call, Server, server};
mod lock;
pub use lock::{NoLock, Rights};
mod variables;
pub use variables::Variables;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::{Bell, Parts, origin};
#[cfg(windows)]
pub use windows::{
    Left, LeftParts, Lock, MARK, Overview, Places, Progress, Running, is_from_store,
    no_error_dialogs,
};
#[cfg(all(windows, test))]
pub use windows::{settle, stuck};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix::{Bell, Parts, origin};
#[cfg(unix)]
pub use unix::{Left, LeftParts, Lock, Overview, Running, no_error_dialogs};

/// How to start a program. It gets no input, and its output and errors go into the same pipe.
///
/// Unless it's plain: then the message is its input, and its errors are the notes.
pub struct Launch<'a> {
    pub is_plain: bool,
    pub program: &'a OsStr,
    /// Gets the numbers under which the program finds the two pipes in [`Channels`].
    pub arguments: &'a dyn Fn(Channels) -> Vec<OsString>,
    pub folder: &'a Path,
    /// All of them. Nothing is inherited.
    pub variables: &'a Variables,
    /// It only gets what this allows, and so does everything that it starts. If that isn't possible, it doesn't
    /// start.
    pub lock: Option<&'a Lock>,
}

/// Two more pipes, next to the usual three. File descriptors on Unix, handles on Windows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Channels {
    /// The program reads what [`Running::finish`] sends it.
    pub message: usize,
    /// What the program writes here comes back in [`Finished::notes`].
    pub notes: usize,
}

/// What somebody wants to know while a program runs, and what they can do about it.
pub struct Watch<'a> {
    pub limit: &'a Limit,
    pub stop: &'a Stop,
    /// Asked when its time is over, right after `effort`: whether it may go on all the same. Whoever says so
    /// has changed the limit. `None` if it never may.
    pub goes_on: Option<&'a dyn Fn() -> bool>,
    /// Gets the output as it comes, and `None` when there's nothing new for a moment.
    pub output: &'a mut dyn FnMut(Option<&[u8]>),
    /// Hears now and then how much all of it has done until then, and which [servers](Server) may be at work
    /// for it. Not on macOS, because nobody knows there what belongs to a program.
    pub effort: &'a dyn Fn(Effort, &[&'static str]),
    /// See [`Finished::programs`].
    #[cfg_attr(unix, expect(dead_code, reason = "nobody tells who they are"))]
    pub interests: Option<Interests>,
    /// If somebody talks to it while it runs. Only for a [plain](Launch) one.
    pub talk: Option<Talk<'a>>,
    /// Whether the [servers of build tools](known) stay when it's over. `None` if nothing of it may.
    pub stays: Option<Stays<'a>>,
}

/// How much a program has done so far, together with everything that it has started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effort {
    /// Processor time.
    pub time: Duration,
    /// How many bytes it has read and written. A quiet download needs hardly any time, so this is all that
    /// tells it from a program that hangs.
    pub bytes: u64,
}

impl AddAssign for Effort {
    fn add_assign(&mut self, more: Self) {
        self.time += more.time;
        self.bytes += more.bytes;
    }
}

/// See [`Watch::stays`].
#[derive(Clone, Copy)]
pub struct Stays<'a> {
    pub about: &'a AboutCalls<'a>,
    /// Whether that's also so when somebody stops it. For a program that stays until then, there's no other end.
    pub if_stopped: bool,
}

impl Stays<'_> {
    fn after(&self, end: End) -> bool {
        match end {
            End::Exited(_) => true,
            End::Stopped => self.if_stopped,
            End::TimedOut => false,
        }
    }
}

/// What a program that somebody has started means to whoever looks after that.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interest {
    /// It counts, and what it starts itself doesn't any more.
    Itself,
    /// It may only be there to start others. So both can count.
    Both,
    /// The same, but it only counts if the shell itself has started it.
    OfShell,
    /// Neither of them does.
    Neither,
}

/// Says that for a program by its name and its arguments. `None` if it's like any other.
pub type Interests = fn(&[String]) -> Option<Interest>;

/// A program that somebody has an [interest](Interests) in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Program {
    /// Its name and its arguments.
    pub line: Vec<String>,
    /// Where it was started. `None` if nobody could see that.
    pub folder: Option<PathBuf>,
    pub interest: Interest,
    /// Where the nearest one is in the same list that has started it, maybe through others.
    pub within: Option<usize>,
    pub begun: SystemTime,
    /// When it has ended, and with which exit code. `None` if it was still there.
    pub ended: Option<(SystemTime, i32)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Programs {
    /// In the order in which they were started.
    pub all: Vec<Program>,
    /// There may have been more.
    pub has_gaps: bool,
}

pub struct Talk<'a> {
    pub input: &'a Input,
    /// Gets its errors as they come. Then they aren't in [`Finished::notes`].
    pub errors: &'a mut dyn FnMut(&[u8]),
}

/// What a program gets to read while it runs. Others can add to it at any time.
pub struct Input {
    state: Mutex<InputState>,
    /// Something in here has changed.
    bell: Bell,
}

#[derive(Default)]
struct InputState {
    texts: VecDeque<Vec<u8>>,
    /// Nothing more comes after these.
    is_complete: bool,
    /// Nobody has room for more output at the moment.
    is_full: bool,
}

/// What a program should get next.
enum Next {
    Text(Vec<u8>),
    /// Nothing at the moment.
    Nothing,
    /// It can know that there's no more.
    End,
}

impl Input {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            state: Mutex::default(),
            bell: Bell::new()?,
        })
    }

    fn state(&self) -> MutexGuard<'_, InputState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many bytes still wait until the program reads what came before them.
    pub fn waiting(&self) -> usize {
        self.state().texts.iter().map(Vec::len).sum()
    }

    pub fn send(&self, text: Vec<u8>) {
        // Many programs on Windows would take an empty one for the end.
        if !text.is_empty() {
            self.state().texts.push_back(text);
            self.bell.ring();
        }
    }

    /// Nothing more comes. Many programs end because of that.
    pub fn complete(&self) {
        self.state().is_complete = true;
        self.bell.ring();
    }

    /// As long as there's no room for its output, nobody takes more of it. If its pipe is full, too, the
    /// program has to wait.
    pub fn hold_output(&self, is_full: bool) {
        let was_full = mem::replace(&mut self.state().is_full, is_full);
        if was_full && !is_full {
            self.bell.ring();
        }
    }

    fn next(&self) -> Next {
        let mut state = self.state();
        match state.texts.pop_front() {
            Some(text) => Next::Text(text),
            None if state.is_complete => Next::End,
            None => Next::Nothing,
        }
    }

    fn is_full(&self) -> bool {
        self.state().is_full
    }
}

/// Interrupts [`Running::finish`] from another thread.
pub struct Stop {
    now: Bell,
    pause: Bell,
}

impl Stop {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            now: Bell::new()?,
            pause: Bell::new()?,
        })
    }

    pub fn fire(&self) {
        self.now.ring();
    }

    /// The program goes on, but nobody looks after it any more. That only happens once its command
    /// runs, and not if it's just ending.
    pub fn pause(&self) {
        self.pause.ring();
    }
}

/// How long a program may run. That can change in the meantime.
pub struct Limit(Mutex<Option<Duration>>);

impl Limit {
    pub fn new(limit: Option<Duration>) -> Self {
        Self(Mutex::new(limit))
    }

    pub fn get(&self) -> Option<Duration> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn lift(&self) {
        self.set(None);
    }

    /// For a program that [listens](Input), this only counts once it has been told something.
    pub fn set(&self, limit: Option<Duration>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = limit;
    }

    /// When a program that has begun then has to end. Without a limit, it's worth looking again at that
    /// time.
    fn end(&self, begun: Instant) -> Instant {
        let end = self.get().and_then(|limit| begun.checked_add(limit));
        end.unwrap_or_else(|| Instant::now() + Duration::from_secs(24 * 60 * 60))
    }
}

/// How long it takes at most until somebody measures the [effort](Effort) of a program again.
pub const LONGEST_STEP: Duration = Duration::from_secs(60);

/// When to measure it next. The first time is soon after the start of the program.
#[cfg(any(windows, target_os = "linux"))]
fn next_measure(begun: Instant, now: Instant) -> Instant {
    const FIRST: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });
    now + (now - begun).clamp(FIRST, LONGEST_STEP)
}

/// What has come of looking after a program.
pub enum Outcome {
    Finished(Finished),
    /// Because of [`Stop::pause`].
    Paused(Paused),
}

impl Outcome {
    /// For a program that nobody pauses.
    pub fn finished(self) -> io::Result<Finished> {
        match self {
            Self::Finished(finished) => Ok(finished),
            Self::Paused(_) => Err(io::Error::other("nobody looks after it any more")),
        }
    }
}

/// A program that goes on, although nobody looks after it at the moment. What it writes waits in its
/// pipes, and if those are full, the program waits. Dropping this ends it.
pub struct Paused {
    running: Box<Running>,
    /// All so far.
    notes: Vec<u8>,
    /// How long its command has been running.
    ran: Duration,
}

/// A pipe or a process that's open: a file descriptor on Unix, a handle on Windows.
#[cfg(unix)]
pub type Thing = std::os::fd::OwnedFd;
#[cfg(windows)]
pub type Thing = std::os::windows::io::OwnedHandle;

/// The same, but somebody else has it.
#[cfg(unix)]
pub type ThingRef<'a> = std::os::fd::BorrowedFd<'a>;
#[cfg(windows)]
pub type ThingRef<'a> = std::os::windows::io::BorrowedHandle<'a>;

/// What another process has to know to look after a program from now on. It also needs its [`Thing`]s.
///
/// The other one can be another version of Sepulkit, so this may only grow.
#[derive(Serialize, Deserialize)]
pub struct Packed {
    notes: Vec<u8>,
    ran: Duration,
    parts: Parts,
}

impl Paused {
    pub fn pack(&self) -> (Packed, Vec<ThingRef<'_>>) {
        let mut things = Vec::new();
        let packed = Packed {
            notes: self.notes.clone(),
            ran: self.ran,
            parts: self.running.pack(&mut things),
        };
        (packed, things)
    }

    /// Fails if one of the things is missing. If it does, nothing happens to the program.
    pub fn unpack(packed: Packed, things: Vec<Thing>) -> io::Result<Self> {
        let Packed { notes, ran, parts } = packed;
        let mut things = things.into_iter();
        let mut next = || {
            let missing = || io::Error::new(io::ErrorKind::InvalidData, "something is missing");
            things.next().ok_or_else(missing)
        };
        Ok(Self {
            running: Box::new(Running::unpack(parts, &mut next)?),
            notes,
            ran,
        })
    }

    /// Another process looks after it now, and has everything that it needs for that.
    pub fn let_go(self) {
        self.running.let_go();
    }
}

pub struct Finished {
    pub end: End,
    pub notes: Vec<u8>,
    /// Something didn't end within [`PATIENCE`], although the system was told to end it.
    pub survivors: bool,
    /// The names of what the command has started itself and left running, and of what that has started.
    /// All of it was stopped. Bash knows this by itself, so it's only here on Windows.
    #[cfg(windows)]
    pub left_running: Vec<String>,
    /// The servers that have stayed, see [`Watch::stays`].
    pub left: Option<Left>,
    /// What has run in there, whoever has started it. `None` if the system doesn't tell, or if nobody has
    /// asked for it.
    pub programs: Option<Programs>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// By itself, with this exit code.
    Exited(i32),
    TimedOut,
    /// Because of [`Stop::fire`].
    Stopped,
}

/// How long to wait for processes that were told to end. It normally takes a few milliseconds,
/// but a process that waits for a broken disk or network drive may never end.
const PATIENCE: Duration = Duration::from_secs(5);

/// How long the output has to be silent before `finish` says so.
const PAUSE: Duration = Duration::from_millis(50);

/// How long to let output pile up before taking the next piece, unless a lot has just come.
///
/// Most programs write every line on its own. If each line woke us up, we'd get in the way of the
/// program a thousand times a second. On a busy PC it then waits for its next turn every time, and
/// that made it 50 times slower.
const GATHER: Duration = Duration::from_millis(5);
const A_LOT: usize = 16 * 1024;

/// How much a pipe can hold in the meantime.
#[cfg(any(windows, target_os = "linux"))]
const PIPE_SIZE: u32 = 256 * 1024;

/// How much of the notes is kept.
const MOST_NOTES: usize = 16 << 20;

/// How much output to take once everything has ended. It's more than a pipe can hold, so it's all
/// there is. Something that couldn't be ended could go on writing forever.
const LAST_OUTPUT: usize = 4 << 20;

/// Where a process comes from, also if it isn't one of ours.
pub struct Origin {
    pub begun: SystemTime,
    /// Each is like `NAME=value`.
    variables: Vec<String>,
}

impl Origin {
    /// `None` if it has ended, or if the system doesn't tell us. On Linux, the time can be up to a second too early.
    pub fn of(process: u32) -> Option<Self> {
        let (begun, variables) = origin(process)?;
        Some(Self { begun, variables })
    }

    pub fn variable(&self, name: &str) -> Option<&str> {
        let mut all = self.variables.iter().filter_map(|it| it.split_once('='));
        all.find_map(|(it, value)| (it == name).then_some(value))
    }
}

/// Keeps notes, but not without end: errors of a plain program can be of any length.
fn keep(notes: &mut Vec<u8>, more: &[u8]) {
    let left = MOST_NOTES.saturating_sub(notes.len());
    notes.extend_from_slice(&more[..more.len().min(left)]);
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;

    #[test]
    fn a_process_says_where_it_comes_from() {
        let before = SystemTime::now();
        // It waits for input.
        let mut child = if cfg!(windows) {
            let mut child = Command::new("cmd");
            child.args(["/d", "/c", "pause"]);
            child
        } else {
            Command::new("cat")
        };
        child.env(crate::CALL_MARK, "a=b").env("EMPTY_ONE", "");
        child.stdin(Stdio::piped()).stdout(Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut child, 0x0800_0000);
        let mut child = child.spawn().unwrap();
        // On Linux, `spawn` can be done a moment before the new program has its variables.
        let end = SystemTime::now() + Duration::from_secs(10);
        let origin = loop {
            let origin = Origin::of(child.id());
            let has_it = |it: &Origin| it.variable(crate::CALL_MARK).is_some();
            if origin.as_ref().is_some_and(has_it) || SystemTime::now() > end {
                break origin;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        child.kill().unwrap();
        child.wait().unwrap();

        let origin = origin.unwrap();
        assert_eq!(origin.variable(crate::CALL_MARK), Some("a=b"));
        assert_eq!(origin.variable("EMPTY_ONE"), Some(""));
        assert_eq!(origin.variable("SEPULKIT"), None);
        assert!(before - Duration::from_secs(2) < origin.begun);
        assert!(origin.begun <= SystemTime::now());
        assert!(Origin::of(child.id()).is_none(), "it has ended");
    }
}
