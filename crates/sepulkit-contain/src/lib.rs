//! Starts a process with limits it can't escape.
//!
//! It's for Sepulkit's own programs that run what can't be trusted, such as the code of an extension.
//! They wait for their first message before they do anything risky. The limits are in place before
//! [`Contained::spawn`] returns, so nothing untrusted ever runs without them.
//!
//! The process can't use more memory than it may, can't start others, and ends together with the
//! one that has started it. It isn't a sandbox: with a hole in the engine, code could still open
//! files.
//!
//! | | Windows | Linux | macOS |
//! |---|---|---|---|
//! | Memory | Job object | Control group, or else a limit of the process | The host looks now and then, see [`Contained::is_too_large`] |
//! | Other programs | Job object | Limit of the process | Limit of the process |
//! | Ends with the host | Job object | The process watches the host | The process watches the host |
//!
//! A control group needs a host that runs as a systemd user service or scope with `Delegate=yes`.
//!
//! For programs that only have to end together with everything that they've started, there's a [`Family`].

use std::{
    io,
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    time::Duration,
};
#[cfg(unix)]
use std::{thread, time::Instant};

mod family;
pub mod inside;
#[cfg(windows)]
pub mod sleepers;

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
mod platform;

pub use family::{Family, Priority};
pub use platform::{prepare, thread_cpu_time};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// How much the process can allocate, in bytes. With more, the allocation fails or the process
    /// ends.
    pub memory: u64,
}

/// A running process and the limits around it. Dropping it ends the process.
#[derive(Debug)]
pub struct Contained {
    child: Child,
    applied: platform::Applied,
    limits: Limits,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Usage {
    /// How long it has really run, without the time in which it waited for its turn.
    pub cpu: Duration,
    /// What the process has allocated for itself, whether or not it's in RAM.
    pub private: u64,
    /// What's in RAM right now, including parts of the program that others share.
    pub resident: u64,
}

/// Call this before anybody hears of a failure or finds it on the disk. If somebody is ending this
/// process right now, it doesn't return.
///
/// Windows lets a process go on for some milliseconds then, but gives it no new threads and doesn't
/// let it start programs. What fails because of that says nothing about what was asked for, and the
/// next process can do it.
pub fn be_silent_if_ending() {
    #[cfg(windows)]
    platform::be_silent_if_ending();
}

/// Ends every program that has something from this folder in its arguments, and waits until they're gone. Only the name
/// of the folder counts, so it has to be one that nobody else has, such as a random number.
///
/// On macOS, a browser outlives a crash of whoever controls it: it has a process group of its own, and nobody
/// adopts it. But its profile is in a folder that was made for it alone.
#[cfg(unix)]
pub fn end_users_of(folder: &Path) {
    use rustix::process::{Pid, Signal, kill_process};

    /// A program first finishes what it has asked the disk for.
    const PATIENCE: Duration = Duration::from_secs(10);

    let Some(name) = folder.file_name() else {
        return;
    };
    // `ps` can write special letters in the rest of the path in its own way.
    let name = format!("/{}/", name.to_string_lossy());
    let start = Instant::now();
    loop {
        let list = Command::new("ps")
            .args(["-axww", "-o", "pid=", "-o", "args="])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let list = list.map(|list| list.stdout).unwrap_or_default();
        let list = String::from_utf8_lossy(&list);
        let users = list.lines().filter(|line| line.contains(&name));
        let users: Vec<Pid> = users
            .filter_map(|user| Pid::from_raw(user.split_whitespace().next()?.parse().ok()?))
            .collect();
        if users.is_empty() || start.elapsed() > PATIENCE {
            return;
        }
        for user in users {
            let _ = kill_process(user, Signal::KILL);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

impl Contained {
    pub fn spawn(program: &Path, limits: Limits) -> io::Result<Self> {
        let mut command = Command::new(program);
        // It has no business with what's in there, such as tokens.
        command
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        platform::hide(&mut command);
        prepare();
        let mut child = command.spawn()?;
        let error = match platform::Applied::new(&child, limits) {
            Ok(applied) => {
                return Ok(Self {
                    child,
                    applied,
                    limits,
                });
            }
            Err(error) => error,
        };
        let ended = child.try_wait();
        let _ = child.kill();
        let _ = child.wait();
        Err(match ended {
            // Nobody can limit it any more, but that isn't the problem.
            Ok(Some(status)) => io::Error::other(format!("it ended at once with {status}")),
            _ => io::Error::new(error.kind(), format!("it can't be limited: {error}")),
        })
    }

    /// The pipes to talk to it. Can be taken once.
    pub fn pipes(&mut self) -> Option<(ChildStdin, ChildStdout)> {
        Some((self.child.stdin.take()?, self.child.stdout.take()?))
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn usage(&self) -> io::Result<Usage> {
        platform::usage(&self.child)
    }

    /// How it ended, or `None` while it's running.
    pub fn exit(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    /// Whether the system ended the process because of its memory limit. Where a failed allocation
    /// is reported to the process instead, its exit code says so: see [`inside::OUT_OF_MEMORY`].
    pub fn ran_out_of_memory(&self) -> bool {
        self.applied.ran_out_of_memory()
    }

    /// Whether it uses more than it may, although nobody has stopped it. Only macOS needs this.
    pub fn is_too_large(&self) -> bool {
        let is_large = |usage: Usage| usage.private > self.limits.memory;
        !platform::LIMITS_MEMORY && self.usage().is_ok_and(is_large)
    }

    /// Ends the process, whatever it's doing. Doesn't wait until it's gone: Windows can hold on to
    /// one that has crashed for seconds.
    pub fn kill(&mut self) -> io::Result<()> {
        self.applied.kill(&mut self.child)
    }

    /// Waits until the process is gone.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.child.wait()
    }
}

impl Drop for Contained {
    fn drop(&mut self) {
        // It may have ended already, and there's nobody left to tell.
        let _ = self.kill();
        // On Unix, a process that nobody asks about stays in the list. This one ends soon, so
        // whoever drops it doesn't have to wait.
        platform::bury(&mut self.child);
    }
}
