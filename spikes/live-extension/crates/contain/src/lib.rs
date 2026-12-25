//! Starts a process with limits it can't escape.
//!
//! The program has to wait for its first message before it does anything risky. The limits are in
//! place before `spawn` returns, so nothing untrusted ever runs without them.

use std::io;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::time::Duration;

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
mod platform;

pub mod inside;

pub use platform::{thread_cpu_time, tidy_up};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Bytes the process can allocate. More makes the allocation fail or ends the process.
    pub memory: u64,
}

/// A running process and the limits around it. Dropping it ends the process.
#[derive(Debug)]
pub struct Contained {
    child: Child,
    limits: platform::Applied,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Usage {
    pub cpu: Duration,
    /// What the process has allocated for itself, whether or not it's in RAM.
    pub private: u64,
    /// The most it ever had. On Windows the most it allocated, on Linux the most that was in RAM.
    pub peak: u64,
    /// What is in RAM right now, including parts of the program shared with other copies of it.
    pub resident: u64,
}

impl Contained {
    pub fn spawn(program: &Path, args: &[&str], limits: Limits) -> io::Result<Self> {
        let mut command = Command::new(program);
        command
            .args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        // Errors go to whoever reads the host's own output.
        command.stderr(Stdio::inherit());
        platform::prepare(&mut command);
        let mut child = command.spawn()?;
        match platform::Applied::new(&child, limits) {
            Ok(limits) => Ok(Self { child, limits }),
            Err(error) => {
                child.kill()?;
                child.wait()?;
                Err(error)
            }
        }
    }

    /// The pipes to talk to it. Can be taken once.
    pub fn pipes(&mut self) -> (ChildStdin, ChildStdout) {
        let stdin = self.child.stdin.take().expect("the pipes are still here");
        let stdout = self.child.stdout.take().expect("the pipes are still here");
        (stdin, stdout)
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
    /// is reported to the process instead, its exit code says so: see `inside::OUT_OF_MEMORY`.
    pub fn ran_out_of_memory(&self) -> bool {
        self.limits.ran_out_of_memory()
    }

    /// Ends the process and everything in it, whatever it's doing. Doesn't wait for it to be gone:
    /// Windows can hold on to a crashed process for seconds.
    pub fn kill(&mut self) -> io::Result<()> {
        self.limits.kill(&mut self.child)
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
    }
}
