//! The servers of build tools that stay when their command is over, see [`known`].
//!
//! Their guardian stays, too. So they still end when this process does, and so does everything that they start.
//! That can be for another command, because they work for whoever asks them. But then its variables say so.
//!
//! Unlike on Windows, nobody can tell for whom a server itself is at work: the system only knows the variables
//! that it was started with.

#[cfg(target_os = "linux")]
use std::sync::OnceLock;
#[cfg(target_os = "linux")]
use std::{collections::HashMap, fs};
use std::{
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    path::PathBuf,
    thread,
    time::{Duration, Instant, SystemTime},
};

use libc::pid_t;
use serde::{Deserialize, Serialize};

use super::{
    super::{
        AboutCalls, Call, Effort, PATIENCE,
        known::{self, Crowd, Member, Server, sort_out},
    },
    GRACE, Guardian, read,
};

/// What's left of a command that's over, because servers of build tools have stayed. Dropping this ends them.
pub struct Left {
    rest: Rest,
    /// As long as this is open, they may stay.
    control: OwnedFd,
    /// Its other end is open as long as there's a guardian, and that's there as long as they are.
    status: OwnedFd,
    guardian: Guardian,
    program: pid_t,
}

/// See [`Packed`](super::super::Packed).
#[derive(Serialize, Deserialize)]
pub struct LeftParts {
    guardian: pid_t,
    program: pid_t,
}

impl Left {
    pub(super) fn new(
        rest: Rest,
        control: OwnedFd,
        status: OwnedFd,
        guardian: Guardian,
        program: pid_t,
    ) -> Self {
        Self {
            rest,
            control,
            status,
            guardian,
            program,
        }
    }

    /// The servers that are still there. Ends what one of them has started for a call that isn't running any more.
    pub fn servers(&mut self, overview: &Overview, about: &AboutCalls) -> Vec<Server> {
        if self.is_empty() {
            return Vec::new();
        }
        let crowd = self.rest.look(overview, about, true);
        self.rest.tell(crowd.others);
        crowd.servers
    }

    /// Ends whatever servers have started for this call.
    pub fn end_work_for(&mut self, overview: &Overview, call: &str) {
        if !self.is_empty() {
            let about = |other: &str| match other == call {
                true => Call::IsOver,
                false => Call::IsUnknown,
            };
            let others = self.rest.look(overview, &about, true).others;
            self.rest.tell(others);
        }
    }

    /// Whether one of the servers has started something for a call that's running.
    pub fn is_at_work(&self, overview: &Overview, about: &AboutCalls) -> bool {
        let all = self.rest.all(overview).into_iter().map(|it| it.process.id);
        let mut calls = all.filter(|id| what_is(*id).is_none()).filter_map(call_of);
        !self.is_empty() && calls.any(|call| about(&call) == Call::Runs)
    }

    /// How much processor time all of it has used so far.
    pub fn used(&self, overview: &Overview) -> Duration {
        let all = overview.counted_in(self.rest.place);
        all.iter().map(|it| it.used).sum()
    }

    /// Once the guardian is gone, somebody else can have its number.
    fn is_empty(&self) -> bool {
        // What it has still said before.
        let mut reports = [0; 64];
        loop {
            match read(&self.status, &mut reports) {
                Ok(None) => return false,
                Ok(Some(1..)) => {}
                Ok(Some(0)) | Err(_) => return true,
            }
        }
    }

    pub fn pack<'a>(&'a self, things: &mut Vec<BorrowedFd<'a>>) -> LeftParts {
        things.extend([&self.control, &self.status].map(OwnedFd::as_fd));
        LeftParts {
            guardian: self.guardian.0,
            program: self.program,
        }
    }

    /// Fails if one of the things is missing. If it does, nothing happens to the servers.
    pub fn unpack(parts: &LeftParts, things: Vec<OwnedFd>) -> io::Result<Self> {
        let [control, status] = <[OwnedFd; 2]>::try_from(things)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        let (guardian, program) = (parts.guardian, parts.program);
        let rest = Rest::new(guardian, program);
        Ok(Self::new(
            rest,
            control,
            status,
            Guardian(guardian),
            program,
        ))
    }

    /// The guardian doesn't notice, because the other process has the same pipe open.
    pub fn let_go(self) {
        drop(self);
    }
}

/// Where everything is that belongs to a program: on Linux below its guardian, and elsewhere in a group of processes
/// that has the number of the program.
pub(super) fn place_of(guardian: pid_t, program: pid_t) -> pid_t {
    if cfg!(target_os = "linux") {
        guardian
    } else {
        program
    }
}

/// Everything that's left of a program.
pub(super) struct Rest {
    /// See [`place_of`].
    place: pid_t,
    /// Those that were asked to end, and when.
    asked: Vec<(Process, Instant)>,
}

/// With the time of its start, because another one can get its number.
#[derive(Clone, Copy, PartialEq)]
struct Process {
    id: pid_t,
    started: u64,
}

/// What the system says about one.
#[derive(Clone, Copy)]
struct Found {
    process: Process,
    parent: pid_t,
    since: SystemTime,
    used: Duration,
    /// Its parent hasn't noticed yet that it has ended.
    is_over: bool,
}

impl Rest {
    pub fn new(guardian: pid_t, program: pid_t) -> Self {
        Self {
            place: place_of(guardian, program),
            asked: Vec::new(),
        }
    }

    pub fn has_servers(&self) -> bool {
        let all = self.all(&Overview::now());
        all.iter().any(|it| what_is(it.process.id).is_some())
    }

    /// Ends everything but the servers, and what they do for others. Returns whether that has worked.
    pub fn end_others(&mut self, about: &AboutCalls) -> bool {
        let begun = Instant::now();
        // One of them could end just after it has started another one, and just before we get to it. So a single
        // look that finds nothing isn't enough.
        let mut empty_looks = 0;
        while empty_looks < 2 {
            let others = self.look(&Overview::now(), about, false).others;
            if others.is_empty() {
                empty_looks += 1;
                continue;
            }
            if begun.elapsed() >= PATIENCE {
                return false;
            }
            empty_looks = 0;
            self.tell(others);
            thread::sleep(Duration::from_millis(5));
        }
        true
    }

    /// Asks these to end. Whoever was asked before and didn't do it is killed.
    fn tell(&mut self, others: Vec<Process>) {
        self.asked.retain(|(process, _)| others.contains(process));
        for process in others {
            let asked = self.asked.iter().find(|(it, _)| *it == process);
            let signal = match asked {
                None => {
                    self.asked.push((process, Instant::now()));
                    libc::SIGTERM
                }
                Some((_, at)) if at.elapsed() >= GRACE => libc::SIGKILL,
                // Many programs give up cleaning up when they're asked twice.
                Some(_) => continue,
            };
            if find(process.id).is_some_and(|it| it.process == process && !it.is_over) {
                // SAFETY: Only sends a signal.
                unsafe { libc::kill(process.id, signal) };
            }
        }
    }

    fn look(&self, overview: &Overview, about: &AboutCalls, is_over: bool) -> Crowd<Process> {
        let all = self.all(overview).into_iter().map(|it| {
            let id = it.process.id;
            let server = what_is(id);
            Member {
                process: it.process,
                id: id.unsigned_abs(),
                parent: it.parent.unsigned_abs(),
                since: it.since,
                server,
                is_console: false,
                call: server.is_none().then(|| call_of(id)).flatten(),
            }
        });
        sort_out(all.collect(), about, is_over)
    }

    fn all(&self, overview: &Overview) -> Vec<Found> {
        let mut all = overview.all_in(self.place);
        all.retain(|it| !it.is_over);
        all
    }
}

fn what_is(id: pid_t) -> Option<&'static str> {
    known::server(&program_of(id)?, || line_of(id))
}

fn call_of(id: pid_t) -> Option<String> {
    variables_of(id)?.into_iter().find_map(|variable| {
        let (name, call) = variable.split_once('=')?;
        (name == crate::CALL_MARK).then(|| call.to_owned())
    })
}

/// See [`Origin`](super::super::Origin).
pub fn origin(id: u32) -> Option<(SystemTime, Vec<String>)> {
    let id = pid_t::try_from(id).ok()?;
    let found = find(id).filter(|it| !it.is_over)?;
    let variables = variables_of(id)?;
    // In the meantime, another one may have got its number.
    (find(id)?.process == found.process).then_some((found.since, variables))
}

#[cfg(target_os = "linux")]
fn program_of(id: pid_t) -> Option<PathBuf> {
    fs::read_link(format!("/proc/{id}/exe")).ok()
}

/// How somebody has started it, with the name of the program first.
#[cfg(target_os = "linux")]
fn line_of(id: pid_t) -> Option<Vec<String>> {
    texts_of(id, "cmdline")
}

#[cfg(target_os = "linux")]
fn variables_of(id: pid_t) -> Option<Vec<String>> {
    texts_of(id, "environ")
}

#[cfg(target_os = "linux")]
fn texts_of(id: pid_t, file: &str) -> Option<Vec<String>> {
    let all = fs::read(format!("/proc/{id}/{file}")).ok()?;
    let all = all.split(|byte| *byte == 0).map(String::from_utf8_lossy);
    Some(all.map(Into::into).collect())
}

/// What runs on this computer at one moment. It can take some milliseconds to find that out, so once is enough for
/// several questions.
#[cfg(target_os = "linux")]
pub struct Overview {
    all: Vec<Found>,
    /// Where in there the children of a process are.
    children: HashMap<pid_t, Vec<usize>>,
}

#[cfg(target_os = "linux")]
impl Overview {
    pub fn now() -> Self {
        let names = fs::read_dir("/proc").into_iter().flatten().flatten();
        let ids = names.filter_map(|entry| entry.file_name().to_str()?.parse().ok());
        let all: Vec<Found> = ids.filter_map(find).collect();
        let mut children: HashMap<pid_t, Vec<usize>> = HashMap::new();
        for (at, found) in all.iter().enumerate() {
            children.entry(found.parent).or_default().push(at);
        }
        Self { all, children }
    }

    fn all_in(&self, guardian: pid_t) -> Vec<Found> {
        let mut found: Vec<Found> = Vec::new();
        let mut parents = vec![guardian];
        while let Some(parent) = parents.pop() {
            for at in self.children.get(&parent).into_iter().flatten() {
                parents.push(self.all[*at].process.id);
                found.push(self.all[*at]);
            }
        }
        found
    }

    /// The guardian has waited for whatever had nobody else, so that's in its own numbers.
    fn counted_in(&self, guardian: pid_t) -> Vec<Found> {
        let own = self.all.iter().find(|it| it.process.id == guardian);
        self.all_in(guardian)
            .into_iter()
            .chain(own.copied())
            .collect()
    }
}

/// Here, each group is asked for on its own.
#[cfg(not(target_os = "linux"))]
pub struct Overview;

#[cfg(not(target_os = "linux"))]
impl Overview {
    pub fn now() -> Self {
        Self
    }

    fn all_in(&self, group: pid_t) -> Vec<Found> {
        apple::group(group)
    }

    /// If something has ended whose parent was gone by then, nobody knows any more what it has used.
    fn counted_in(&self, group: pid_t) -> Vec<Found> {
        self.all_in(group)
    }
}

impl Overview {
    /// How much a program has done with everything that belongs to it, also what has ended by now. For where that is,
    /// see [`place_of`].
    pub fn effort_in(&self, place: pid_t) -> Effort {
        let all = self.counted_in(place);
        let bytes = all.iter().filter_map(|it| bytes_of(it.process.id));
        Effort {
            time: all.iter().map(|it| it.used).sum(),
            bytes: bytes.fold(0, u64::saturating_add),
        }
    }

    /// The servers of build tools that may be at work for something in there.
    pub fn asks_in(&self, place: pid_t) -> Vec<&'static str> {
        let all = self.all_in(place).into_iter().map(|it| it.process.id);
        let asks = all.filter_map(|id| match known::asks(&program_of(id)?) {
            all if all.is_empty() || what_is(id).is_some() => None,
            all => Some(all),
        });
        let mut all: Vec<_> = asks.flatten().copied().collect();
        all.sort_unstable();
        all.dedup();
        all
    }
}

/// How much a process has read and written, and those that it has waited for. What it only gets from the network
/// isn't there, but nearly everybody writes that to a file.
#[cfg(target_os = "linux")]
fn bytes_of(id: pid_t) -> Option<u64> {
    let io = fs::read_to_string(format!("/proc/{id}/io")).ok()?;
    let of = |name: &str| {
        let mut lines = io.lines();
        let bytes = lines.find_map(|line| line.strip_prefix(name)?.trim().parse::<u64>().ok());
        bytes.unwrap_or(0)
    };
    Some(of("rchar:").saturating_add(of("wchar:")))
}

#[cfg(target_os = "linux")]
fn find(id: pid_t) -> Option<Found> {
    let stat = fs::read_to_string(format!("/proc/{id}/stat")).ok()?;
    // The name before that can contain anything.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let number = |at: usize| fields.get(at).and_then(|field| field.parse::<u64>().ok());
    let started = number(19)?;
    Some(Found {
        process: Process { id, started },
        parent: fields.get(1)?.parse().ok()?,
        since: SystemTime::UNIX_EPOCH + since_boot()? + from_ticks(started),
        // That has the children in it that it has waited for.
        used: from_ticks((11..15).filter_map(number).sum()),
        is_over: matches!(*fields.first()?, "Z" | "X"),
    })
}

#[cfg(target_os = "linux")]
fn from_ticks(ticks: u64) -> Duration {
    // SAFETY: Only asks for a number.
    let in_a_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1);
    Duration::from_millis(ticks * 1000 / in_a_second.unsigned_abs())
}

/// When this computer was started, in the time since 1970.
#[cfg(target_os = "linux")]
fn since_boot() -> Option<Duration> {
    static BOOT: OnceLock<Option<u64>> = OnceLock::new();
    let boot = BOOT.get_or_init(|| {
        let stat = fs::read_to_string("/proc/stat").ok()?;
        let mut lines = stat.lines();
        lines.find_map(|line| line.strip_prefix("btime ")?.trim().parse().ok())
    });
    boot.map(Duration::from_secs)
}

#[cfg(not(target_os = "linux"))]
use apple::{bytes_of, find, line_of, program_of, variables_of};

/// The same for macOS. It has no `/proc`, but functions for all of that.
#[cfg(not(target_os = "linux"))]
mod apple {
    use std::{
        ffi::OsStr,
        mem::{size_of, size_of_val, zeroed},
        os::unix::ffi::OsStrExt,
        ptr::null_mut,
        sync::OnceLock,
    };

    use libc::c_int;

    use super::*;

    /// All processes that are in this group.
    pub fn group(group: pid_t) -> Vec<Found> {
        const MOST: usize = 1024;
        let mut ids: Vec<pid_t> = vec![0; MOST];
        // SAFETY: Pointer and size describe `ids`.
        unsafe {
            let size = size_of_val(&*ids) as c_int;
            libc::proc_listpgrppids(group, ids.as_mut_ptr().cast(), size)
        };
        let ids = ids.into_iter().filter(|id| *id > 0);
        ids.filter_map(find).collect()
    }

    pub fn find(id: pid_t) -> Option<Found> {
        const ZOMBIE: u32 = 5;
        // SAFETY: A plain C struct of numbers.
        let mut about: libc::proc_bsdinfo = unsafe { zeroed() };
        let size = size_of::<libc::proc_bsdinfo>() as c_int;
        // SAFETY: Pointer and size describe `about`.
        let length = unsafe {
            let about = (&raw mut about).cast();
            libc::proc_pidinfo(id, libc::PROC_PIDTBSDINFO, 0, about, size)
        };
        if length != size {
            return None;
        }
        let started = about.pbi_start_tvsec * 1_000_000 + about.pbi_start_tvusec;
        Some(Found {
            process: Process { id, started },
            parent: about.pbi_ppid as pid_t,
            since: SystemTime::UNIX_EPOCH + Duration::from_micros(started),
            used: used_by(id),
            is_over: about.pbi_status == ZOMBIE,
        })
    }

    /// With the children in it that it has waited for.
    fn used_by(id: pid_t) -> Duration {
        let Some(usage) = usage_of(id) else {
            return Duration::ZERO;
        };
        let own = usage.ri_user_time + usage.ri_system_time;
        let of_children = usage.ri_child_user_time + usage.ri_child_system_time;
        let (times, by) = in_nanoseconds();
        let time = u128::from(own + of_children);
        Duration::from_nanos((time * u128::from(times) / u128::from(by)) as u64)
    }

    /// How much it has read from the disk, and written to files. What its children have done isn't there once they've
    /// ended, and nothing of the network is. But nearly everybody writes what comes from there to a file.
    pub fn bytes_of(id: pid_t) -> Option<u64> {
        let usage = usage_of(id)?;
        // It takes a while until something gets from the memory to the disk.
        let written = usage.ri_logical_writes.max(usage.ri_diskio_byteswritten);
        Some(usage.ri_diskio_bytesread.saturating_add(written))
    }

    fn usage_of(id: pid_t) -> Option<libc::rusage_info_v4> {
        // SAFETY: A plain C struct of numbers.
        let mut usage: libc::rusage_info_v4 = unsafe { zeroed() };
        // SAFETY: There's a place for what this version of it has.
        let result = unsafe {
            let usage = (&raw mut usage).cast();
            libc::proc_pid_rusage(id, libc::RUSAGE_INFO_V4, usage)
        };
        (result == 0).then_some(usage)
    }

    /// How long a tick of its clock is. That depends on the processor.
    fn in_nanoseconds() -> (u32, u32) {
        #[repr(C)]
        struct Ratio {
            times: u32,
            by: u32,
        }
        unsafe extern "C" {
            fn mach_timebase_info(ratio: *mut Ratio) -> c_int;
        }
        static RATIO: OnceLock<(u32, u32)> = OnceLock::new();
        *RATIO.get_or_init(|| {
            let mut ratio = Ratio { times: 0, by: 0 };
            // SAFETY: There's a place for the answer.
            unsafe { mach_timebase_info(&mut ratio) };
            (ratio.times.max(1), ratio.by.max(1))
        })
    }

    pub fn program_of(id: pid_t) -> Option<PathBuf> {
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: Pointer and size describe `path`.
        let length = unsafe { libc::proc_pidpath(id, path.as_mut_ptr().cast(), path.len() as u32) };
        let path = path.get(..usize::try_from(length).ok()?)?;
        (!path.is_empty()).then(|| OsStr::from_bytes(path).into())
    }

    /// How somebody has started it, with the name of the program first.
    pub fn line_of(id: pid_t) -> Option<Vec<String>> {
        Some(started_with(id)?.0)
    }

    pub fn variables_of(id: pid_t) -> Option<Vec<String>> {
        Some(started_with(id)?.1)
    }

    /// Its line and its variables.
    fn started_with(id: pid_t) -> Option<(Vec<String>, Vec<String>)> {
        /// Everything together can't be longer than that.
        const LONGEST: usize = 1 << 20;
        let mut all = vec![0u8; LONGEST];
        let mut size = all.len();
        let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, id];
        // SAFETY: Each pointer comes with the length of what's behind it, and nothing is changed.
        let result = unsafe {
            let (name, length) = (name.as_mut_ptr(), name.len() as u32);
            libc::sysctl(
                name,
                length,
                all.as_mut_ptr().cast(),
                &mut size,
                null_mut(),
                0,
            )
        };
        all.truncate(size);
        // The number of arguments, the path of the program, zeros, and then the arguments and the variables.
        let (count, rest) = all.split_first_chunk().filter(|_| result == 0)?;
        let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
        let path = rest.iter().position(|byte| *byte == 0)?;
        let zeros = rest[path..].iter().take_while(|byte| **byte == 0).count();
        let texts = rest[path + zeros..].split(|byte| *byte == 0);
        let texts = texts.map(|text| String::from_utf8_lossy(text).into_owned());
        let mut line: Vec<String> = texts.collect();
        let variables = line.split_off(count.min(line.len()));
        Some((line, variables))
    }
}
