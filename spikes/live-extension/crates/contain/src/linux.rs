//! A control group when this process may manage its own, otherwise a limit on the process itself.
//!
//! A control group limits what is really used and can end everything in it with one write. It needs
//! a host that runs as a systemd user service or scope with `Delegate=yes`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::process::{
    DumpableBehavior, Pid, PidfdFlags, Resource, Rlimit, getppid, pidfd_open, prlimit,
    set_dumpable_behavior,
};
use rustix::thread::set_no_new_privs;
use rustix::time::{ClockId, clock_gettime};

use crate::{Limits, Usage};

#[derive(Debug)]
pub struct Applied {
    group: Option<PathBuf>,
}

/// The host has to move into a group of its own before it starts anything. Otherwise the new
/// process is in the way when the limits are switched on.
pub fn prepare(_command: &mut Command) {
    own_group();
}

/// The control group in which this process may create others, if there is one.
fn own_group() -> Option<&'static Path> {
    static GROUP: OnceLock<Option<PathBuf>> = OnceLock::new();
    GROUP
        .get_or_init(|| {
            let line = fs::read_to_string("/proc/self/cgroup").ok()?;
            let group = Path::new("/sys/fs/cgroup").join(line.trim().strip_prefix("0::/")?);
            // Only a group without processes of its own can hand limits to groups inside it.
            let host = group.join("host");
            fs::create_dir_all(&host).ok()?;
            fs::write(host.join("cgroup.procs"), "0").ok()?;
            fs::write(group.join("cgroup.subtree_control"), "+memory +pids").ok()?;
            Some(group)
        })
        .as_deref()
}

impl Applied {
    pub fn new(child: &Child, limits: Limits) -> io::Result<Self> {
        let pid = Pid::from_child(child);
        let lower = |resource, value| {
            let limit = Rlimit {
                current: Some(value),
                maximum: Some(value),
            };
            prlimit(Some(pid), resource, limit).map(drop)
        };
        lower(Resource::Core, 0)?;
        let Some(parent) = own_group() else {
            // Counts what the process can write to. The size of its address space would be useless:
            // the type checker reserves far more than it uses.
            lower(Resource::Data, limits.memory)?;
            return Ok(Self { group: None });
        };
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let group = parent.join(format!("extension-{}-{number}", std::process::id()));
        fs::create_dir(&group)?;
        let applied = Self {
            group: Some(group.clone()),
        };
        fs::write(group.join("memory.max"), limits.memory.to_string())?;
        fs::write(group.join("memory.swap.max"), "0")?;
        // Threads count too, so this has to leave room for a few.
        fs::write(group.join("pids.max"), "16")?;
        fs::write(group.join("cgroup.procs"), child.id().to_string())?;
        Ok(applied)
    }

    pub fn kill(&self, child: &mut Child) -> io::Result<()> {
        match &self.group {
            Some(group) => fs::write(group.join("cgroup.kill"), "1"),
            None => child.kill(),
        }
    }

    /// Whether the system ended the process because of its memory limit.
    pub fn ran_out_of_memory(&self) -> bool {
        let events = self.group.as_ref().map(|group| group.join("memory.events"));
        events
            .and_then(|path| fs::read_to_string(path).ok())
            .is_some_and(|events| {
                events.lines().any(|line| {
                    line.strip_prefix("oom_kill ")
                        .is_some_and(|count| count.trim() != "0")
                })
            })
    }
}

impl Drop for Applied {
    fn drop(&mut self) {
        if let Some(group) = &self.group {
            // Fails while the process is still ending. `tidy_up` gets it later.
            let _ = fs::remove_dir(group);
        }
    }
}

/// Removes the control groups of processes that have ended since.
pub fn tidy_up() {
    let prefix = format!("extension-{}-", std::process::id());
    let groups = own_group().and_then(|parent| fs::read_dir(parent).ok());
    for group in groups.into_iter().flatten().flatten() {
        if group.file_name().to_string_lossy().starts_with(&prefix) {
            // Only works on empty groups, which is the point.
            let _ = fs::remove_dir(group.path());
        }
    }
}

/// How long this thread has actually run, leaving out the time it was waiting for its turn.
pub fn thread_cpu_time() -> Duration {
    let time = clock_gettime(ClockId::ThreadCPUTime);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

pub fn usage(child: &Child) -> io::Result<Usage> {
    let folder = PathBuf::from(format!("/proc/{}", child.id()));
    let stat = fs::read_to_string(folder.join("stat"))?;
    // The program's name comes second and can contain anything, so count from its closing bracket.
    let fields: Vec<&str> = stat
        .rsplit_once(") ")
        .map_or(Vec::new(), |(_, rest)| rest.split(' ').collect());
    let ticks = |field: usize| {
        fields
            .get(field)
            .and_then(|field| field.parse().ok())
            .unwrap_or(0)
    };
    let cpu_ticks: u64 = ticks(11) + ticks(12);
    let status = fs::read_to_string(folder.join("status"))?;
    let bytes = |name: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        line.and_then(|line| line.trim().strip_suffix(" kB")?.parse::<u64>().ok())
            .unwrap_or(0)
            << 10
    };
    Ok(Usage {
        cpu: Duration::from_millis(
            cpu_ticks * 1000 / rustix::param::clock_ticks_per_second().max(1),
        ),
        private: bytes("RssAnon:") + bytes("VmSwap:"),
        peak: bytes("VmHWM:"),
        resident: bytes("VmRSS:"),
    })
}

/// Gives up what it won't need, and ends when the host does.
pub fn settle_in() {
    // Without these the process still works and the host's limits still hold.
    let _ = set_no_new_privs(true);
    // No crash dump either, which could take a while to write.
    let _ = set_dumpable_behavior(DumpableBehavior::NotDumpable);
    let Some(host) = getppid().and_then(|host| pidfd_open(host, PidfdFlags::empty()).ok()) else {
        return;
    };
    std::thread::spawn(move || {
        while poll(&mut [PollFd::new(&host, PollFlags::IN)], None).is_err() {}
        exit_now(1);
    });
}

/// Zero means no more threads or processes for this process, whatever the user is running.
pub fn start_nothing_more() {
    let limit = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    // The host's limit on the number of processes still holds.
    let _ = rustix::process::setrlimit(Resource::Nproc, limit);
}

#[allow(unsafe_code)]
pub fn exit_now(code: i32) -> ! {
    // SAFETY: this ends the current process, so nothing can observe what it leaves behind.
    unsafe { libc::_exit(code) }
}
