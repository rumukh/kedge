//! Processes on Linux and macOS, and control groups on Linux.
//!
//! Unlike a job on Windows, a control group doesn't end with the process that has made it. So if a
//! host crashes, the commands of its agents run on. This ends them before the next host tells the
//! agents that they were interrupted.
//!
//! It only works where the supervisor may manage groups, which systemd says with `Delegate=yes` and
//! `DelegateSubgroup=supervisor` in the description of the service.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use rustix::process::{Pid, Signal, kill_process, test_kill_process};
use uuid::Uuid;

use crate::state::Process;

/// The name of the group for the supervisor itself. The ones of the hosts are next to it, because
/// `kedge-contain` needs one without other processes in it.
const OWN_GROUP: &str = "supervisor";
const HOST_GROUP: &str = "host-";

/// How long processes may take to end that can't do anything against it.
const LONGEST_END: Duration = Duration::from_secs(10);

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

/// One group for each host, if that's possible here.
#[derive(Clone, Default)]
pub struct Groups {
    folder: Option<PathBuf>,
}

impl Groups {
    pub fn prepare() -> Self {
        let folder = own_group().filter(|group| group.ends_with(OWN_GROUP));
        let folder = folder.and_then(|group| Some(group.parent()?.to_owned()));
        let folder = folder.filter(|folder| {
            // So that the groups in here can have limits.
            let controllers = folder.join("cgroup.subtree_control");
            match fs::write(controllers, "+memory +pids") {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!(%error, "hosts don't get groups of their own");
                    false
                }
            }
        });
        Self { folder }
    }

    fn group(&self, instance: Uuid) -> Option<PathBuf> {
        let folder = self.folder.as_ref()?;
        Some(folder.join(format!("{HOST_GROUP}{instance}")))
    }

    pub fn command(&self, program: &Path, instance: Uuid) -> io::Result<Command> {
        let Some(group) = self.group(instance) else {
            return Ok(Command::new(program));
        };
        fs::create_dir(&group)?;
        // The shell moves itself into the group and becomes the program there. So there's no moment
        // in which the program is somewhere else.
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "echo $$ > \"$0\" && exec \"$@\""]);
        command.arg(group.join("cgroup.procs")).arg(program);
        Ok(command)
    }

    /// After the end of a host. If it was in order, whatever is still there was meant to stay, such
    /// as a server that an agent has started. After a crash, everything has to go. Blocks.
    pub fn tidy_up(&self, instance: Uuid, was_in_order: bool) {
        match self.group(instance) {
            Some(group) if was_in_order => remove(&group),
            Some(group) => end(&group),
            None => {}
        }
    }

    /// Ends everything that any host has left behind. If systemd has started this supervisor, `unit`
    /// is the name of the service. Then that's possible without groups for hosts, too, because
    /// nobody else is in the group of the service. Blocks.
    pub fn end_all(&self, unit: Option<&str>) {
        let groups = self.folder.iter().flat_map(|folder| inner_groups(folder));
        for group in groups {
            let name = group.file_name().unwrap_or_default().to_string_lossy();
            if name.starts_with(HOST_GROUP) {
                end(&group);
            }
        }
        if let (None, Some(unit), Some(group)) = (&self.folder, unit, own_group())
            && group.ends_with(unit)
        {
            end_others(&group);
        }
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

fn end(group: &Path) {
    let start = Instant::now();
    let is_populated = || {
        let events = fs::read_to_string(group.join("cgroup.events"));
        events.is_ok_and(|events| events.contains("populated 1"))
    };
    if is_populated() {
        let _ = fs::write(group.join("cgroup.kill"), "1");
        while is_populated() {
            if start.elapsed() > LONGEST_END {
                return tracing::error!("processes in {} don't end", group.display());
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
    remove(group);
}

/// Ends all other processes in our own group, and in the ones inside it.
fn end_others(group: &Path) {
    let own = std::process::id();
    let start = Instant::now();
    loop {
        let mut others: Vec<u32> = Vec::new();
        let mut groups = vec![group.to_owned()];
        while let Some(group) = groups.pop() {
            let processes = fs::read_to_string(group.join("cgroup.procs")).unwrap_or_default();
            others.extend(processes.lines().filter_map(|it| it.parse::<u32>().ok()));
            groups.extend(inner_groups(&group));
        }
        others.retain(|process| *process != own);
        if others.is_empty() {
            return;
        }
        if start.elapsed() > LONGEST_END {
            return tracing::error!(?others, "some processes don't end");
        }
        let others = others.iter().filter_map(|it| i32::try_from(*it).ok());
        for process in others.filter_map(Pid::from_raw) {
            let _ = kill_process(process, Signal::KILL);
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Only empty groups can be removed, so from the inside out.
fn remove(group: &Path) {
    inner_groups(group).iter().for_each(|inner| remove(inner));
    let _ = fs::remove_dir(group);
}
