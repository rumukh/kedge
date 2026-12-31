//! A control group if this process may manage its own, and otherwise a limit of the process itself.
//!
//! A control group limits what's really used, and can end everything in it with one write.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{
        OnceLock,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::Duration,
};

use rustix::{
    event::{PollFd, PollFlags, poll},
    process::{
        DumpableBehavior, Pid, PidfdFlags, Resource, Rlimit, WaitOptions, getppid, pidfd_open,
        prlimit, set_dumpable_behavior, setrlimit, waitpid,
    },
    thread::set_no_new_privs,
    time::{ClockId, clock_gettime},
};

use crate::{Limits, Usage};

pub const LIMITS_MEMORY: bool = true;

/// Threads count, too, so this has to leave room for a few.
const MOST_PROCESSES: &str = "16";

#[derive(Debug)]
pub struct Applied {
    group: Option<PathBuf>,
}

/// Moves this process into a control group of its own, if it may do that. Call it early: later,
/// others that it has started are in the way.
pub fn prepare() {
    own_group();
}

pub fn hide(_: &mut Command) {}

/// Otherwise the system would keep the process in its list.
pub fn bury(child: &mut Child) {
    if matches!(child.try_wait(), Ok(None)) {
        let process = Pid::from_child(child);
        let wait = move || {
            let _ = waitpid(Some(process), WaitOptions::empty());
        };
        let _ = thread::Builder::new().name("burial".into()).spawn(wait);
    }
}

/// The control group in which this process may create others, if there's one.
fn own_group() -> Option<&'static Path> {
    static GROUP: OnceLock<Option<PathBuf>> = OnceLock::new();
    GROUP.get_or_init(find_group).as_deref()
}

fn find_group() -> Option<PathBuf> {
    let line = fs::read_to_string("/proc/self/cgroup").ok()?;
    let group = Path::new("/sys/fs/cgroup").join(line.trim().strip_prefix("0::/")?);
    // Only a group without processes of its own can hand limits to groups inside it. If others are
    // in there, such as the terminal that has started the host, nothing can be done.
    let own = std::process::id().to_string();
    let processes = fs::read_to_string(group.join("cgroup.procs")).ok()?;
    if processes.lines().any(|process| process != own) {
        return None;
    }
    let host = group.join("host");
    fs::create_dir_all(&host).ok()?;
    let moved = fs::write(host.join("cgroup.procs"), "0");
    let moved = moved.and_then(|()| {
        let controllers = group.join("cgroup.subtree_control");
        fs::write(controllers, "+memory +pids")
    });
    if moved.is_err() {
        let _ = fs::write(group.join("cgroup.procs"), "0");
        let _ = fs::remove_dir(&host);
        return None;
    }
    Some(group)
}

impl Applied {
    pub fn new(child: &Child, limits: Limits) -> io::Result<Self> {
        let process = Pid::from_child(child);
        let lower = |resource, value| {
            let limit = Rlimit {
                current: Some(value),
                maximum: Some(value),
            };
            prlimit(Some(process), resource, limit).map(drop)
        };
        lower(Resource::Core, 0)?;
        let Some(parent) = own_group() else {
            // Counts what the process can write to. The size of its address space would be useless:
            // the type checker reserves far more than it uses.
            lower(Resource::Data, limits.memory)?;
            return Ok(Self { group: None });
        };
        tidy_up(parent);
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let group = parent.join(format!("{}{number}", prefix()));
        fs::create_dir(&group)?;
        let applied = Self {
            group: Some(group.clone()),
        };
        fs::write(group.join("memory.max"), limits.memory.to_string())?;
        fs::write(group.join("memory.swap.max"), "0")?;
        fs::write(group.join("pids.max"), MOST_PROCESSES)?;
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
        let events = events.and_then(|path| fs::read_to_string(path).ok());
        let events = events.unwrap_or_default();
        let mut kills = events
            .lines()
            .filter_map(|line| line.strip_prefix("oom_kill "));
        kills.any(|count| count.trim() != "0")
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

fn prefix() -> String {
    format!("contained-{}-", std::process::id())
}

/// Removes the control groups of processes that have ended since.
fn tidy_up(parent: &Path) {
    let prefix = prefix();
    let groups = fs::read_dir(parent).into_iter().flatten().flatten();
    for group in groups {
        if group.file_name().to_string_lossy().starts_with(&prefix) {
            // Only works on empty groups, which is the point.
            let _ = fs::remove_dir(group.path());
        }
    }
}

/// How long this thread has really run, without the time in which it waited for its turn.
pub fn thread_cpu_time() -> Duration {
    let time = clock_gettime(ClockId::ThreadCPUTime);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

pub fn usage(child: &Child) -> io::Result<Usage> {
    let folder = PathBuf::from(format!("/proc/{}", child.id()));
    let stat = fs::read_to_string(folder.join("stat"))?;
    // The name of the program comes second and can have anything in it, so count from its closing
    // bracket.
    let fields = stat.rsplit_once(") ").map_or("", |(_, rest)| rest);
    let fields: Vec<&str> = fields.split(' ').collect();
    let ticks = |field: usize| -> u64 {
        let field = fields.get(field).and_then(|field| field.parse().ok());
        field.unwrap_or(0)
    };
    let ticks = ticks(11) + ticks(12);
    let per_second = rustix::param::clock_ticks_per_second().max(1);
    let status = fs::read_to_string(folder.join("status"))?;
    let bytes = |name: &str| -> u64 {
        let mut lines = status.lines().filter_map(|line| line.strip_prefix(name));
        let size = lines
            .next()
            .and_then(|line| line.trim().strip_suffix(" kB"));
        size.and_then(|size| size.parse().ok()).unwrap_or(0) << 10
    };
    Ok(Usage {
        cpu: Duration::from_millis(ticks * 1000 / per_second),
        private: bytes("RssAnon:") + bytes("VmSwap:"),
        resident: bytes("VmRSS:"),
    })
}

/// Gives up what it won't need, and ends when the host does.
pub fn settle_in() {
    // Without these, the process still works, and the limits from outside still hold.
    let _ = set_no_new_privs(true);
    // No crash dump either, which could take a while to write.
    let _ = set_dumpable_behavior(DumpableBehavior::NotDumpable);
    let host = getppid().and_then(|host| pidfd_open(host, PidfdFlags::empty()).ok());
    let Some(host) = host else { return };
    thread::spawn(move || {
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
    let _ = setrlimit(Resource::Nproc, limit);
}

#[allow(unsafe_code)]
pub fn exit_now(code: i32) -> ! {
    // SAFETY: This ends the current process, so nothing can observe what it leaves behind.
    unsafe { libc::_exit(code) }
}
