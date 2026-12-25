//! Processes and groups of processes on Linux. A group is a cgroup, the closest thing to a Job Object.
//!
//! One difference matters: a cgroup doesn't end with the process that made it. If a host dies, its commands keep
//! running, so the supervisor ends them before another host gets the sessions. See `end_leftovers`.
//!
//! Needs a cgroup of its own that it may change. systemd gives one to a service with `Delegate=yes`.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fd::OwnedFd;
use rustix::process::{
    Pid, PidfdFlags, Signal, getpid, kill_process, pidfd_open, pidfd_send_signal,
};

use super::What;

const GROUPS: &str = "/sys/fs/cgroup";

/// A group of processes that end together.
pub struct Job {
    folder: PathBuf,
    deadly: AtomicBool,
}

impl Job {
    /// Everything in the group ends when this is dropped. If this process is killed instead, someone else has to
    /// do it.
    pub fn deadly(name: &str) -> io::Result<Job> {
        let folder = own_group()?.join(name);
        fs::create_dir(&folder)?;
        Ok(Job {
            folder,
            deadly: AtomicBool::new(true),
        })
    }

    pub fn defuse(&self) -> io::Result<()> {
        self.deadly.store(false, Ordering::Relaxed);
        Ok(())
    }

    /// Ends everything in the group and in the groups inside it, and waits until it's gone.
    pub fn terminate(&self) -> io::Result<()> {
        end(&self.folder).map(drop)
    }

    pub fn alive(&self) -> io::Result<u32> {
        if self.folder.exists() {
            count(&self.folder)
        } else {
            Ok(0)
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if self.deadly.load(Ordering::Relaxed) {
            let _ = end(&self.folder);
        }
    }
}

fn own_group() -> io::Result<PathBuf> {
    let text = fs::read_to_string("/proc/self/cgroup")?;
    let path = text
        .trim()
        .strip_prefix("0::/")
        .ok_or_else(|| io::Error::other("not a cgroup v2 system"))?;
    Ok(Path::new(GROUPS).join(path))
}

fn inner_groups(folder: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect()
}

fn count(folder: &Path) -> io::Result<u32> {
    let own = fs::read_to_string(folder.join("cgroup.procs"))?
        .lines()
        .count() as u32;
    inner_groups(folder)
        .iter()
        .try_fold(own, |sum, inner| Ok(sum + count(inner)?))
}

/// Returns how many processes had to be ended.
fn end(folder: &Path) -> io::Result<usize> {
    if !folder.exists() {
        return Ok(0);
    }
    let found = count(folder).unwrap_or(0) as usize;
    let start = Instant::now();
    let kill = || -> io::Result<()> {
        fs::write(folder.join("cgroup.kill"), "1")?;
        while fs::read_to_string(folder.join("cgroup.events"))?.contains("populated 1") {
            if start.elapsed() > Duration::from_secs(10) {
                return Err(io::Error::other("processes don't end"));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    };
    match kill() {
        // Someone else was faster and has already removed it.
        Err(_) if !folder.exists() => {}
        result => result?,
    }
    remove(folder);
    Ok(found)
}

/// An empty group is a folder that can be removed, from the inside out.
fn remove(folder: &Path) {
    inner_groups(folder).iter().for_each(|inner| remove(inner));
    let _ = fs::remove_dir(folder);
}

/// Ends what a host left behind. Must be done before the next one gets the sessions.
pub fn end_leftovers(job: &str) -> io::Result<usize> {
    end(&own_group()?.join(job))
}

/// Ends hosts that a dead supervisor started but didn't get to write down.
pub fn end_unknown(known: &[&str]) -> io::Result<()> {
    for folder in inner_groups(&own_group()?) {
        let name = folder
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if name.starts_with("host-") && !known.contains(&name.as_str()) {
            end(&folder)?;
        }
    }
    Ok(())
}

pub struct Process {
    fd: OwnedFd,
    /// Only for processes that this one started itself.
    child: Option<Mutex<Child>>,
    pub pid: u32,
    /// When it was started. Together with the ID this identifies it for good, because IDs are reused.
    pub created: u64,
}

impl Process {
    pub fn find(pid: u32, created: u64) -> Option<Process> {
        let process = Process::own(pid, None).ok()?;
        (process.created == created && process.wait(Some(Duration::ZERO)).is_none())
            .then_some(process)
    }

    pub fn this() -> io::Result<Process> {
        Process::own(std::process::id(), None)
    }

    fn own(pid: u32, child: Option<Child>) -> io::Result<Process> {
        let id = Pid::from_raw(pid as i32).ok_or_else(|| io::Error::other("not a process ID"))?;
        let fd = pidfd_open(id, PidfdFlags::empty())?;
        let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
        // The name in brackets can contain anything. The start time is the 20th field after it.
        let fields = stat
            .rsplit_once(')')
            .ok_or_else(|| io::Error::other("strange process status"))?
            .1;
        let created = fields
            .split_whitespace()
            .nth(19)
            .and_then(|field| field.parse().ok());
        let created = created.ok_or_else(|| io::Error::other("strange process status"))?;
        Ok(Process {
            fd,
            child: child.map(Mutex::new),
            pid,
            created,
        })
    }

    /// Waits for the end and returns the exit code, or nothing if the time runs out. The exit code of a process
    /// that was started by someone else is unknown.
    pub fn wait(&self, limit: Option<Duration>) -> Option<u32> {
        let limit = limit.map(|limit| Timespec {
            tv_sec: limit.as_secs() as i64,
            tv_nsec: limit.subsec_nanos().into(),
        });
        let mut fds = [PollFd::new(&self.fd, PollFlags::IN)];
        while poll(&mut fds, limit.as_ref()).is_err_and(|error| error == rustix::io::Errno::INTR) {}
        if fds[0].revents().is_empty() {
            return None;
        }
        let Some(child) = &self.child else {
            return Some(u32::MAX);
        };
        let status = child.lock().ok()?.wait().ok()?;
        use std::os::unix::process::ExitStatusExt;
        Some(status.code().map_or_else(
            || 128 + status.signal().unwrap_or(0) as u32,
            |code| code as u32,
        ))
    }

    pub fn kill(&self) {
        let _ = pidfd_send_signal(&self.fd, Signal::KILL);
    }
}

/// How to start something.
pub struct Launch<'a> {
    pub what: What<'a>,
    pub folder: &'a Path,
    /// Added to this process's own environment.
    pub variables: &'a [(&'a str, String)],
    /// Receives stdout and stderr.
    pub output: &'a File,
    pub job: Option<&'a Job>,
    /// Puts it next to this process's own group instead of inside.
    pub leave_job: bool,
}

impl Launch<'_> {
    pub fn start(&self) -> io::Result<Process> {
        let own = own_group()?;
        let group = match self.job {
            Some(job) => job.folder.clone(),
            None if self.leave_job => own
                .parent()
                .ok_or_else(|| io::Error::other("no outer group"))?
                .to_owned(),
            None => own,
        };
        // The shell moves itself into the group and then becomes the program, so there's no moment outside of it.
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "echo $$ > \"$0\" && exec \"$@\""])
            .arg(group.join("cgroup.procs"));
        match self.what {
            What::Program(program, arguments) => command.arg(program).args(arguments),
            What::Shell(line) => command.args(["/bin/sh", "-c", line]),
        };
        command
            .current_dir(self.folder)
            .envs(self.variables.iter().map(|(name, value)| (name, value)));
        command
            .stdin(Stdio::null())
            .stdout(self.output.try_clone()?)
            .stderr(self.output.try_clone()?);
        let child = command.spawn()?;
        Process::own(child.id(), Some(child))
    }
}

pub fn kill_self() -> ! {
    let _ = kill_process(getpid(), Signal::KILL);
    std::process::abort()
}

/// Only Windows opens dialogs.
pub fn no_error_dialogs() {}

/// Not tested on Linux.
pub fn raise_priority() {}

/// How long all processors together have been idle, and how long they've existed, in ticks.
pub fn cpu_times() -> (u64, u64) {
    let stat = fs::read_to_string("/proc/stat").unwrap_or_default();
    let times: Vec<u64> = stat
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .skip(1)
        .filter_map(|time| time.parse().ok())
        .collect();
    (
        times.get(3).copied().unwrap_or(0) + times.get(4).copied().unwrap_or(0),
        times.iter().take(8).sum(),
    )
}

/// Whether the error can go away by itself. A program file can't be started while another process is being
/// created that still has it open for writing.
pub fn is_passing(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::ExecutableFileBusy
}
