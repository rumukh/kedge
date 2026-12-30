//! Runs a program so that it ends together with everything it has started.
//!
//! Nothing outlives the program, and nothing outlives this process either, even if it's killed.
//! What can still get away is what another program starts on request, such as a scheduled task or
//! a container.

use std::{
    ffi::{OsStr, OsString},
    path::Path,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

mod variables;
pub use variables::Variables;

#[cfg(windows)]
mod windows;
#[cfg(all(windows, test))]
pub use windows::settle;
#[cfg(windows)]
pub use windows::{MARK, Progress, Running, Stop, no_error_dialogs};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{Running, Stop, no_error_dialogs};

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
}

/// Two more pipes, next to the usual three. File descriptors on Unix, handles on Windows.
#[derive(Clone, Copy)]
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
    /// Gets the output as it comes, and `None` when there's nothing new for a moment.
    pub output: &'a mut dyn FnMut(Option<&[u8]>),
    /// Hears now and then how much processor time all of it has used until then. Not on macOS, because
    /// nobody knows there what belongs to a program.
    pub used: &'a dyn Fn(Duration),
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
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// When a program that has begun then has to end. Without a limit, it's worth looking again at that
    /// time.
    fn end(&self, begun: Instant) -> Instant {
        let end = self.get().and_then(|limit| begun.checked_add(limit));
        end.unwrap_or_else(|| Instant::now() + Duration::from_secs(24 * 60 * 60))
    }
}

/// When to measure a program's processor time next: for the first time soon after its start, and later
/// once a minute.
#[cfg(any(windows, target_os = "linux"))]
fn next_measure(begun: Instant, now: Instant) -> Instant {
    const FIRST: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });
    const LATER: Duration = Duration::from_secs(60);
    now + (now - begun).clamp(FIRST, LATER)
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

/// Keeps notes, but not without end: errors of a plain program can be of any length.
fn keep(notes: &mut Vec<u8>, more: &[u8]) {
    let left = MOST_NOTES.saturating_sub(notes.len());
    notes.extend_from_slice(&more[..more.len().min(left)]);
}
