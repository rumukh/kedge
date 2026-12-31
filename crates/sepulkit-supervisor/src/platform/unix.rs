//! Processes on Linux and macOS, and control groups on Linux.
//!
//! Unlike a job on Windows, a control group doesn't end with the process that has made it. So if a
//! host crashes, the commands of its agents run on. This ends them before the next host tells the
//! agents that they were interrupted. Without systemd, there are no groups for that.

use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Read},
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use rustix::process::{Pid, Signal, kill_process, test_kill_process};
use tokio::io::{Interest, unix::AsyncFd};
use uuid::Uuid;

use super::Program;
use crate::state::Process;

/// How long processes may take to end that can't do anything against it.
const LONGEST_END: Duration = Duration::from_secs(10);

/// How long systemd may take to make a control group. Usually it's some milliseconds.
const LONGEST_TRY: Duration = Duration::from_secs(10);

pub fn identify(number: u32) -> io::Result<Process> {
    let started = started(number)?;
    Ok(Process { number, started })
}

pub fn lives(process: &Process) -> bool {
    let Some(id) = id(process) else {
        return false;
    };
    test_kill_process(id).is_ok()
        && started(process.number).is_ok_and(|started| started == process.started)
}

pub fn kill(process: &Process) {
    if let Some(id) = id(process).filter(|_| lives(process)) {
        let _ = kill_process(id, Signal::KILL);
    }
}

/// Hears when a process ends. Whoever doesn't need that any more can drop it.
pub struct End(AsyncFd<OwnedFd>);

impl End {
    /// Fails if it has ended already, or if this system can't do that.
    pub fn of(process: &Process) -> io::Result<Self> {
        let id = id(process).ok_or(io::ErrorKind::NotFound)?;
        let signal = signal_at_end(id)?;
        // SAFETY: It's open, and stays so until its only owner drops it.
        #[allow(unsafe_code)]
        let signal = unsafe { AsyncFd::register_with_interest(signal, Interest::READABLE) };
        Ok(Self(signal?))
    }

    pub async fn wait(&self) {
        // If this fails, somebody has to look.
        let _ = self.0.readable().await;
    }
}

/// It can be read when the process has ended. Linux has this since 5.3.
#[cfg(target_os = "linux")]
fn signal_at_end(id: Pid) -> io::Result<OwnedFd> {
    use rustix::process::{PidfdFlags, pidfd_open};
    Ok(pidfd_open(id, PidfdFlags::empty())?)
}

#[cfg(not(target_os = "linux"))]
fn signal_at_end(id: Pid) -> io::Result<OwnedFd> {
    use rustix::event::kqueue::{Event, EventFilter, EventFlags, ProcessEvents, kevent, kqueue};
    let flags = ProcessEvents::EXIT;
    let end = EventFilter::Proc { pid: id, flags };
    let end = Event::new(end, EventFlags::ADD, std::ptr::null_mut());
    let queue = kqueue()?;
    let mut nothing: [Event; 0] = [];
    // SAFETY: Only a file could be closed too early, and this is about a process.
    #[allow(unsafe_code)]
    unsafe {
        kevent(&queue, &[end], &mut nothing, Some(Duration::ZERO))?;
    }
    Ok(queue)
}

pub fn programs_in(folder: &Path) -> io::Result<Vec<Program>> {
    let mut programs = all()?;
    programs.retain(|(_, _, path)| path.starts_with(folder));
    let programs = programs.into_iter().filter_map(|(number, parent, path)| {
        let process = identify(number).ok()?;
        Some(Program {
            process,
            parent,
            path,
        })
    });
    Ok(programs.collect())
}

/// The number of each process, that of its parent, and its program, as far as this user may know it.
#[cfg(target_os = "linux")]
fn all() -> io::Result<Vec<(u32, u32, PathBuf)>> {
    let entries = fs::read_dir("/proc")?.flatten();
    let all = entries.filter_map(|entry| {
        let number = entry.file_name().to_str()?.parse().ok()?;
        let path = fs::read_link(entry.path().join("exe")).ok()?;
        // That's what it says once somebody has deleted the file.
        let path = path.to_str()?.trim_end_matches(" (deleted)").into();
        let stat = fs::read_to_string(entry.path().join("stat")).ok()?;
        let parent = stat.rsplit_once(") ")?.1.split(' ').nth(1)?.parse().ok()?;
        Some((number, parent, path))
    });
    Ok(all.collect())
}

#[cfg(not(target_os = "linux"))]
fn all() -> io::Result<Vec<(u32, u32, PathBuf)>> {
    let mut ps = Command::new("/bin/ps");
    ps.args(["-axo", "pid=,ppid=,comm="]).env("LC_ALL", "C");
    let output = ps.output()?.stdout;
    let output = String::from_utf8_lossy(&output);
    let all = output.lines().filter_map(|line| {
        let (number, line) = line.trim_start().split_once(' ')?;
        let (parent, path) = line.trim_start().split_once(' ')?;
        Some((
            number.parse().ok()?,
            parent.parse().ok()?,
            path.trim().into(),
        ))
    });
    Ok(all.collect())
}

pub fn ask_to_end(process: &Process) {
    if let Some(id) = id(process).filter(|_| lives(process)) {
        let _ = kill_process(id, Signal::TERM);
    }
}

pub fn has_window(process: &Process) -> bool {
    lives(process)
}

fn id(process: &Process) -> Option<Pid> {
    Pid::from_raw(i32::try_from(process.number).ok()?)
}

/// In ticks since the computer was started, mixed with the name of that start. After the next one,
/// another process could have the same number at the same time. Fails if the process has ended, even
/// if nobody has asked for its exit code yet.
#[cfg(target_os = "linux")]
fn started(number: u32) -> io::Result<u64> {
    let stat = fs::read_to_string(format!("/proc/{number}/stat"))?;
    // The name of the program comes before that, and can have anything in it.
    let fields = stat.rsplit_once(") ").map_or("", |(_, fields)| fields);
    let mut fields = fields.split(' ');
    let state = fields.next().unwrap_or("Z");
    let ticks = fields.nth(18).and_then(|ticks| ticks.parse::<u64>().ok());
    match ticks {
        Some(ticks) if !matches!(state, "Z" | "X") => {
            let start = fs::read("/proc/sys/kernel/random/boot_id")?;
            Ok(ticks ^ hash(&start))
        }
        _ => Err(io::Error::new(io::ErrorKind::NotFound, "it has ended")),
    }
}

#[cfg(not(target_os = "linux"))]
fn started(number: u32) -> io::Result<u64> {
    let mut ps = Command::new("/bin/ps");
    ps.args(["-o", "stat=,lstart=", "-p", &number.to_string()]);
    // The same process has to look the same to everybody.
    ps.env("LC_ALL", "C").env("TZ", "UTC");
    let output = ps.output()?.stdout;
    let output = String::from_utf8_lossy(&output);
    match output.trim_start().split_once(' ') {
        Some((state, time)) if !state.starts_with('Z') => Ok(hash(time.trim().as_bytes())),
        _ => Err(io::Error::new(io::ErrorKind::NotFound, "it has ended")),
    }
}

/// FNV-1a.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    })
}

pub fn free_space(folder: &Path) -> io::Result<u64> {
    let disk = rustix::fs::statvfs(folder)?;
    Ok(disk.f_bavail * disk.f_frsize)
}

/// Not needed here: no process has to be created asleep.
pub struct Leftovers;

impl Leftovers {
    pub fn of(_host: &Process) -> Self {
        Self
    }

    pub fn end(&self) {}
}

/// A scope of systemd for each host, if systemd looks after Sepulkit.
///
/// So hosts have control groups of their own, and nothing of them is in the one of the service.
/// systemd could start the supervisor again otherwise only when the host is gone, too: it doesn't
/// put a process into a group that has given limits to others.
#[derive(Clone, Default)]
pub struct Groups(Option<Scopes>);

#[derive(Clone)]
struct Scopes {
    /// Where systemd puts them.
    slice: PathBuf,
    /// The program that makes one and becomes the host in it.
    systemd_run: PathBuf,
    /// What it needs to find systemd.
    variables: Vec<(&'static str, OsString)>,
    /// Without this, systemd ends a scope if the computer runs out of memory and one of its
    /// commands has to go. Older versions than 253 don't do that, and don't know the setting.
    has_policy: bool,
}

impl Groups {
    /// `is_service` says whether systemd has started this.
    pub fn prepare(is_service: bool) -> Self {
        let scopes = is_service.then(Scopes::find).flatten();
        if is_service && scopes.is_none() {
            tracing::warn!("hosts don't get groups of their own, so extensions have fewer limits");
        }
        Self(scopes)
    }

    pub fn command(&self, program: &Path, instance: Uuid) -> Command {
        let Some(scopes) = &self.0 else {
            return Command::new(program);
        };
        let mut command = Command::new(&scopes.systemd_run);
        command.args(["--user", "--scope", "--quiet", "--collect"]);
        command.arg(format!("--unit={}", name(instance)));
        command.arg(format!("--slice={SLICE}"));
        command.args(["--property=Delegate=yes", "--description=Sepulkit's host"]);
        command.args(scopes.has_policy.then_some("--property=OOMPolicy=continue"));
        command.arg("--").arg(program);
        command
    }

    /// Whether systemd makes a group at the moment. The user's shell may say something wrong about
    /// where it is, for example, or it's too busy. The error is for the log. Blocks.
    pub fn try_out(&self, prepare: impl Fn(&mut Command)) -> Result<(), String> {
        if self.0.is_none() {
            return Ok(());
        }
        let mut command = self.command(Path::new("true"), Uuid::new_v4());
        prepare(&mut command);
        command.stdout(Stdio::null()).stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|error| error.to_string())?;
        let start = Instant::now();
        let status = loop {
            match child.try_wait().map_err(|error| error.to_string())? {
                Some(status) => break status,
                None if start.elapsed() > LONGEST_TRY => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("systemd doesn't answer.".into());
                }
                None => thread::sleep(Duration::from_millis(2)),
            }
        };
        if status.success() {
            return Ok(());
        }
        let mut words = String::new();
        let _ = child
            .stderr
            .take()
            .map(|mut it| it.read_to_string(&mut words));
        Err(format!(
            "systemd-run has ended with {status}: {}",
            words.trim()
        ))
    }

    /// What [`Self::command`] needs in its environment, besides what the host gets.
    pub fn variables(&self) -> &[(&'static str, OsString)] {
        self.0.as_ref().map_or(&[], |scopes| &scopes.variables)
    }

    /// After the end of a host. If it was in order, whatever is still there was meant to stay, such
    /// as a server that an agent has started. After a crash, everything has to go. systemd removes
    /// the scope when it's empty. Blocks.
    pub fn tidy_up(&self, instance: Uuid, was_in_order: bool) {
        if let (Some(scopes), false) = (&self.0, was_in_order) {
            end(&scopes.slice.join(name(instance)));
        }
    }

    /// Ends everything that any host has left behind. Blocks.
    pub fn end_all(&self) {
        let slices = self.0.iter().map(|scopes| &*scopes.slice);
        for group in slices.flat_map(inner_groups) {
            let name = group.file_name().unwrap_or_default().to_string_lossy();
            if name.starts_with(PREFIX) && name.ends_with(SCOPE) {
                end(&group);
            }
        }
    }
}

/// The slice of a user's programs.
const SLICE: &str = "app.slice";
const PREFIX: &str = "sepulkit-";
const SCOPE: &str = ".scope";

fn name(instance: Uuid) -> String {
    format!("{PREFIX}{instance}{SCOPE}")
}

impl Scopes {
    fn find() -> Option<Self> {
        let group = own_group()?;
        let manager = group.ancestors().find(|group| {
            let name = group.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with("user@") && name.ends_with(".service")
        })?;
        let path = env::var_os("PATH").unwrap_or_default();
        let mut folders = env::split_paths(&path);
        let systemd_run = folders.find_map(|folder| {
            let program = folder.join("systemd-run");
            program.is_file().then_some(program)
        })?;
        let about = Command::new(&systemd_run).arg("--version").output().ok()?;
        let about = String::from_utf8_lossy(&about.stdout);
        let version = about.split_whitespace().nth(1)?;
        let version = version.split(|c: char| !c.is_ascii_digit()).next()?;
        let variables = ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"];
        let variables = variables.map(|name| Some((name, env::var_os(name)?)));
        Some(Self {
            slice: manager.join(SLICE),
            systemd_run,
            variables: variables.into_iter().flatten().collect(),
            has_policy: version.parse::<u32>().ok()? >= 253,
        })
    }
}

fn own_group() -> Option<PathBuf> {
    let line = fs::read_to_string("/proc/self/cgroup").ok()?;
    let path = line.trim().strip_prefix("0::/")?;
    Some(Path::new("/sys/fs/cgroup").join(path))
}

fn inner_groups(group: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(group).into_iter().flatten().flatten();
    let entries = entries.map(|entry| entry.path());
    entries.filter(|path| path.is_dir()).collect()
}

/// Ends all processes in a group, and in the ones inside it.
fn end(group: &Path) {
    let start = Instant::now();
    loop {
        // Linux before 5.14 doesn't have this. Then it's one process after the other.
        let _ = fs::write(group.join("cgroup.kill"), "1");
        let mut processes: Vec<i32> = Vec::new();
        let mut groups = vec![group.to_owned()];
        while let Some(group) = groups.pop() {
            let inside = fs::read_to_string(group.join("cgroup.procs")).unwrap_or_default();
            processes.extend(inside.lines().filter_map(|it| it.parse::<i32>().ok()));
            groups.extend(inner_groups(&group));
        }
        if processes.is_empty() {
            return;
        }
        if start.elapsed() > LONGEST_END {
            return tracing::error!(?processes, "some processes don't end");
        }
        for process in processes.into_iter().filter_map(Pid::from_raw) {
            let _ = kill_process(process, Signal::KILL);
        }
        thread::sleep(Duration::from_millis(5));
    }
}
