//! Everything a program starts, in one job object.
//!
//! Windows ends the processes in a job when the last handle to it closes, and that's what happens
//! when this process is killed. An ordinary process can't leave the job.
//!
//! Programs from the Microsoft Store can, though. Windows starts them outside, and by default
//! their children leave them, too. PowerShell and Python often come from there. We call them strays,
//! and each gets a job of its own as soon as it's found.
//!
//! Most of them still have the parent that they were started by, and that's how they're recognised.
//! For the few whose parent is gone, there's a variable with a unique value, which all descendants
//! of a program inherit. To see it, we have to read a little of another process's memory. Virus
//! scanners keep an eye on that, so it only happens to the strays themselves, and to new processes
//! outside of the job that have lost their parent. If a scanner forbids it, only those can get away.
//! For what's still there at the end of a command, it tells whether somebody has wanted that.
//!
//! When a command is over, [servers of build tools](super::left) can stay in there.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    io,
    mem::{self, size_of, size_of_val, zeroed},
    os::windows::{
        ffi::OsStringExt,
        io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use serde::{Deserialize, Serialize};
use windows_sys::{
    Wdk::{
        Storage::FileSystem::{
            FILE_PIPE_CLOSING_STATE, FILE_PIPE_LOCAL_INFORMATION, FilePipeLocalInformation,
            NtQueryInformationFile,
        },
        System::Threading::{
            NtQueryInformationProcess, ProcessBasicInformation, ProcessCommandLineInformation,
        },
    },
    Win32::{
        Foundation::{
            DUPLICATE_SAME_ACCESS, DuplicateHandle, FILETIME, HANDLE, NTSTATUS, STATUS_PENDING,
            STATUS_SUCCESS, UNICODE_STRING, WAIT_TIMEOUT,
        },
        System::{
            Diagnostics::Debug::ReadProcessMemory,
            IO::IO_STATUS_BLOCK,
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
                JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_ASSOCIATE_COMPLETION_PORT, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
                JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectAssociateCompletionPortInformation,
                JobObjectBasicAccountingInformation, JobObjectBasicAndIoAccountingInformation,
                JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
                QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
            },
            Threading::{
                GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_BASIC_INFORMATION,
                PROCESS_DUP_HANDLE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
                PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, PROCESS_VM_READ,
                QueryFullProcessImageNameW, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
                TerminateProcess, WaitForSingleObject,
            },
        },
    },
};

use super::{
    super::{AboutCalls, Effort, Interests, Programs},
    PATIENCE, Variables, check,
    left::{Left, asks, end_one, is_server},
    own,
    programs::{self, Before, Watched},
    words,
};

/// The name of that variable.
pub const MARK: &str = "SEPULKIT_SHELL";

/// What it takes to find out who a process is. Everybody may do that with nearly every process.
pub const LOOKING: u32 = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
pub const ENDING: u32 = LOOKING | PROCESS_SET_QUOTA | PROCESS_TERMINATE;
pub const READING: u32 = LOOKING | PROCESS_VM_READ;

/// How long something may take to end that a command has just told to end. Usually it's a few
/// milliseconds.
const A_MOMENT: Duration = Duration::from_millis(200);

/// Every program has a few strays at most, because what a stray starts stays with it.
const MOST_RELATIVES: usize = 10_000;

/// All processes of one program. They end when this is dropped.
pub struct Family {
    job: Job,
    /// The number of the program itself, and when it was created. Its owner keeps a handle to it, so no
    /// other process gets that number.
    main: Option<(usize, u64)>,
    /// The value of [`MARK`], as it's in the memory of the processes.
    mark: Vec<u8>,
    /// Nothing older can belong to it.
    begun: SystemTime,
    strays: Vec<Stray>,
    /// All strays so far by their number, also those that have ended. While we have a handle to a
    /// process, no other one gets its number, so its children can be recognised for good.
    relatives: HashMap<usize, OwnedHandle>,
    /// Those that don't belong to it: their number and when they were created. Finding that out once
    /// is enough.
    strangers: HashSet<(usize, u64)>,
    /// What strays had done that have ended.
    past: Effort,
    /// What [`Self::end`] has returned.
    ended: Option<bool>,
    /// Those that were still there when it began. See [`settle`](super::settle).
    pub leaving: Vec<OwnedHandle>,
    told: Told,
    /// What [`Self::pack`] has made of that.
    given: OnceLock<Option<(programs::Parts, Vec<OwnedHandle>)>>,
}

/// What's known about the single programs.
enum Told {
    Nothing,
    /// Another process knew this until it has given them away.
    Before(Before),
    UpToNow(Watched),
}

/// See [`Packed`](super::super::Packed).
#[derive(Serialize, Deserialize)]
pub struct Parts {
    main: Option<usize>,
    mark: Vec<u8>,
    begun: SystemTime,
    #[serde(default)]
    past: Duration,
    #[serde(default)]
    strays: Vec<StrayParts>,
    #[serde(default)]
    relatives: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    told: Option<programs::Parts>,
}

#[derive(Serialize, Deserialize)]
struct StrayParts {
    /// Its number.
    id: usize,
    has_job: bool,
}

struct Stray {
    process: OwnedHandle,
    id: usize,
    /// Ends the process and what it starts if we can't do it any more. Windows doesn't always
    /// allow that.
    job: Option<Job>,
    /// Whether the job has servers in it that stay after the command.
    stays: bool,
}

impl Stray {
    /// Whether a process is this one, or one that it has started.
    fn has(&self, id: usize, process: &OwnedHandle) -> bool {
        self.id == id || self.job.as_ref().is_some_and(|job| job.has(process))
    }

    /// Whether it's still there, or anything that it has started.
    fn is_alive(&self) -> bool {
        is_alive(&self.process) || self.job.as_ref().is_some_and(|job| job.alive() > 0)
    }

    fn effort(&self) -> Effort {
        self.job.as_ref().map(Job::effort).unwrap_or_default()
    }

    fn end(&self) {
        if let Some(job) = &self.job {
            job.terminate();
        }
        // SAFETY: The handle is open.
        unsafe { TerminateProcess(self.process.as_raw_handle(), 1) };
    }
}

impl Family {
    /// Adds the mark to the variables that the program is going to get.
    pub fn new(variables: &mut Variables) -> io::Result<Family> {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let begun = SystemTime::now();
        let time = begun.duration_since(SystemTime::UNIX_EPOCH);
        let mark = format!(
            "{}-{}-{}",
            std::process::id(),
            time.unwrap_or_default().as_nanos(),
            NUMBER.fetch_add(1, Ordering::Relaxed)
        );
        // If we were started by such a program ourselves, it must recognise our processes, too.
        let mut all = OsString::from(variables.get(MARK).unwrap_or_default());
        all.push(";");
        all.push(&mark);
        variables.set(MARK, all);
        // Microsoft's C++ compiler writes debug information through a server, and all builds on this computer share
        // the one that has this name. If it ended with our program, whoever else is using it would fail.
        variables.set("_MSPDBSRV_ENDPOINT_", &mark);
        Ok(Family {
            job: Job::new()?,
            main: None,
            mark: mark.encode_utf16().flat_map(u16::to_ne_bytes).collect(),
            begun,
            strays: Vec::new(),
            relatives: HashMap::new(),
            strangers: HashSet::new(),
            past: Effort::default(),
            ended: None,
            leaving: Vec::new(),
            told: Told::Nothing,
            given: OnceLock::new(),
        })
    }

    /// From now on, somebody hears about each program. If they already run, that's not `from_the_start`.
    pub fn listen(&mut self, interests: Interests, from_the_start: bool) {
        self.given = OnceLock::new();
        let watched = match mem::replace(&mut self.told, Told::Nothing) {
            Told::UpToNow(watched) => Some(watched),
            Told::Before(before) => before.go_on(&self.job, interests),
            Told::Nothing => {
                let watched = Watched::new(&self.job, interests);
                if let Some(watched) = &watched {
                    watched.starts_now(self.job.total());
                    if !from_the_start {
                        watched.has_missed_something();
                    }
                }
                watched
            }
        };
        let Some(watched) = watched else { return };
        for job in self.strays.iter().filter_map(|stray| stray.job.as_ref()) {
            if watched.add(job).is_err() {
                watched.has_missed_something();
            }
        }
        self.told = Told::UpToNow(watched);
    }

    /// What's known about them by now. Ask before all of them [end](Self::end), or nobody can tell who has done
    /// that.
    pub fn programs(&self) -> Option<Programs> {
        let Told::UpToNow(watched) = &self.told else {
            return None;
        };
        Some(watched.look(self.job.total()))
    }

    /// Call this with the program itself, before it runs.
    pub fn add(&mut self, process: &OwnedHandle) -> io::Result<()> {
        self.know(process);
        self.job.add(process)
    }

    /// This is the program itself. What it starts is recognised by that.
    pub fn know(&mut self, process: &OwnedHandle) {
        let id = basic_information(process).map(|info| info.UniqueProcessId);
        self.main = id.zip(created(process));
    }

    /// From now on it may start others.
    pub fn begin(&mut self) {
        self.begun = SystemTime::now();
    }

    /// Finds strays that have appeared since the last call.
    ///
    /// While the program runs, this only takes those that already run themselves. Windows is still
    /// busy with the others, and starting them would fail if they were in one of our jobs.
    pub fn look_for_strays(&mut self, only_running: bool) -> usize {
        // A long build can have thousands of them.
        for gone in self.strays.extract_if(.., |stray| !stray.is_alive()) {
            self.past += gone.effort();
        }
        let before = self.strays.len();
        // The clock may have been set back a little in the meantime.
        let begun = file_time(self.begun - Duration::from_secs(2));
        let mut new = Vec::new();
        // Only those that are still there, or there'd be more and more of them next to a server.
        let known = std::mem::take(&mut self.strangers);
        let processes = Processes::new();
        let newest_first = processes.newest_first;
        for process in processes {
            let Some(created) = created(&process).filter(|created| *created >= begun) else {
                if newest_first {
                    break;
                }
                continue;
            };
            if self.job.has(&process) || !is_alive(&process) {
                continue;
            }
            let Some(info) = basic_information(&process) else {
                continue;
            };
            let id = info.UniqueProcessId;
            if known.contains(&(id, created)) {
                self.strangers.insert((id, created));
            } else if !self.strays.iter().any(|stray| stray.has(id, &process)) {
                new.push((created, id, info, process));
            }
        }
        // Parents come before their children.
        new.sort_by_key(|(created, id, ..)| (*created, *id));
        for (created, id, info, process) in new {
            let is_ours = self.relatives.contains_key(&id)
                || match self.is_ours(created, &info) {
                    Some(is_ours) => is_ours,
                    // That can't be told yet.
                    None => continue,
                };
            if !is_ours {
                self.strangers.insert((id, created));
                continue;
            }
            if self.relatives.len() < MOST_RELATIVES
                && let Ok(process) = process.try_clone()
            {
                self.relatives.insert(id, process);
            }
            if only_running && !has_started(open(id, READING).as_ref(), created, &info) {
                continue;
            }
            // If that's not allowed, it at least counts as one that couldn't be ended.
            let process = open(id, ENDING).unwrap_or(process);
            let job = Job::new();
            if let Told::UpToNow(watched) = &self.told {
                // It may have started something by now, and that may be gone again.
                watched.has_missed_something();
                let _ = job.as_ref().map(|job| watched.add(job));
            }
            let job = job.and_then(|job| job.add(&process).map(|()| job));
            self.strays.push(Stray {
                process,
                id,
                job: job.ok(),
                stays: false,
            });
        }
        self.strays.len() - before
    }

    /// Whether a process that was created outside of the job still belongs to the program.
    fn is_ours(&self, created_: u64, info: &PROCESS_BASIC_INFORMATION) -> Option<bool> {
        let parent = info.InheritedFromUniqueProcessId;
        // We have all of these open, so their numbers belong to nobody else. But before that, somebody else may
        // have had one of them and left this process behind.
        let main = self.main.filter(|(id, _)| *id == parent);
        let relative = || self.relatives.get(&parent).and_then(created);
        let since = main.map(|(_, created)| created).or_else(relative);
        if since.is_some_and(|since| since <= created_) {
            return Some(true);
        }
        if let Some(process) = open(parent, LOOKING)
            && is_alive(&process)
            // Otherwise it's another process that has the number of the parent by now.
            && created(&process).is_some_and(|created| created <= created_)
        {
            // It may have been started by a stray before that was found.
            let is_from_stray = |stray: &Stray| stray.has(parent, &process);
            return Some(self.job.has(&process) || self.strays.iter().any(is_from_stray));
        }
        let process = open(info.UniqueProcessId, READING);
        // Before that, it may not have its variables yet.
        let has_them = has_started(process.as_ref(), created_, info);
        let variables = process.and_then(|process| variables_of(&process, info));
        let is_marked = variables.is_some_and(|variables| contains(&variables, &self.mark));
        (is_marked || has_them).then_some(is_marked)
    }

    /// The names of what this process has started and left running, and of what that has started. Without the
    /// servers of build tools if those stay, and without what was in a pipe until somebody there had seen enough.
    ///
    /// Others can still be there, too. But they were started by something that has ended, and nobody waits for
    /// them.
    pub fn left_running_by(&mut self, shell: usize, servers_stay: bool) -> Vec<String> {
        let start = Instant::now();
        loop {
            self.look_for_strays(true);
            let names = self.names_below(shell, servers_stay);
            if names.is_empty() || start.elapsed() > A_MOMENT {
                return names;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn names_below(&self, shell: usize, servers_stay: bool) -> Vec<String> {
        let mut all: Vec<_> = self
            .processes()
            .filter(is_alive)
            .filter_map(|process| Some((created(&process)?, basic_information(&process)?, process)))
            // Whoever has another status has ended, and only has to close its files. On a busy PC,
            // that takes longer than a moment.
            .filter(|(_, info, _)| info.ExitStatus == STATUS_PENDING)
            .collect();
        // Parents come before their children.
        all.sort_by_key(|(created, ..)| *created);
        let mut parents = vec![shell];
        let mut names = Vec::new();
        for (_, info, process) in &all {
            let (id, parent) = (info.UniqueProcessId, info.InheritedFromUniqueProcessId);
            // Every console has one of these.
            let name = name(process).filter(|name| name != "conhost");
            if let Some(name) = name
                && parents.contains(&parent)
                && !(servers_stay && is_server(process))
                && !(parent == shell && is_unheard(id))
            {
                parents.push(id);
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        names
    }

    /// Those that are there right now, except for strays that Windows doesn't let into a job.
    fn processes(&self) -> impl Iterator<Item = OwnedHandle> {
        let strays = self.strays.iter().filter_map(|stray| stray.job.as_ref());
        [&self.job]
            .into_iter()
            .chain(strays)
            .flat_map(Job::processes)
    }

    /// Also what has ended by now.
    pub fn effort(&self) -> Effort {
        let mut all = self.job.effort();
        all += self.past;
        self.strays.iter().for_each(|stray| all += stray.effort());
        all
    }

    /// The servers of build tools that may be at work for something in here.
    pub fn asks(&self) -> Vec<&'static str> {
        let mut all: Vec<_> = self.processes().flat_map(|it| asks(&it)).copied().collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    pub fn pack<'a>(&'a self, things: &mut Vec<BorrowedHandle<'a>>) -> Parts {
        things.push(self.job.0.as_handle());
        for stray in &self.strays {
            things.push(stray.process.as_handle());
            things.extend(stray.job.as_ref().map(|job| job.0.as_handle()));
        }
        things.extend(self.relatives.values().map(OwnedHandle::as_handle));
        let told = self.given.get_or_init(|| match &self.told {
            Told::Nothing => None,
            Told::Before(before) => before.pack().ok(),
            Told::UpToNow(watched) => Some(watched.pack()),
        });
        let told = told.as_ref().map(|(told, handles)| {
            // These come last, because earlier versions don't know them.
            things.extend(handles.iter().map(OwnedHandle::as_handle));
            told.clone()
        });
        let strays = self.strays.iter().map(|it| StrayParts {
            id: it.id,
            has_job: it.job.is_some(),
        });
        Parts {
            main: self.main.map(|(id, _)| id),
            mark: self.mark.clone(),
            begun: self.begun,
            past: self.past.time,
            strays: strays.collect(),
            // In the same order as their handles.
            relatives: self.relatives.keys().copied().collect(),
            told,
        }
    }

    pub fn unpack(
        parts: Parts,
        next: &mut impl FnMut() -> io::Result<OwnedHandle>,
    ) -> io::Result<Family> {
        let job = Job(next()?);
        let mut strays = Vec::new();
        for StrayParts { id, has_job } in parts.strays {
            strays.push(Stray {
                process: next()?,
                id,
                job: has_job.then(&mut *next).transpose()?.map(Job),
                stays: false,
            });
        }
        let mut relatives = HashMap::new();
        for id in parts.relatives {
            relatives.insert(id, next()?);
        }
        let told = parts.told.map(|parts| Before::unpack(parts, next));
        // Not before everything is there, because dropping it ends all of them.
        Ok(Family {
            job,
            // Whoever unpacks this knows more about it, see `know`.
            main: parts.main.map(|id| (id, 0)),
            mark: parts.mark,
            begun: parts.begun,
            strays,
            relatives,
            strangers: HashSet::new(),
            past: Effort {
                time: parts.past,
                bytes: 0,
            },
            ended: None,
            leaving: Vec::new(),
            told: told.transpose()?.map_or(Told::Nothing, Told::Before),
            given: OnceLock::new(),
        })
    }

    /// Somebody else ends them now. The jobs stay, because the other one has them open, too.
    pub fn let_go(&mut self) {
        self.ended = Some(true);
    }

    /// The same as [`Self::end`], but the servers of build tools stay, and so does what they've started for
    /// somebody else.
    pub fn end_command(&mut self, about: &AboutCalls) -> (bool, Option<Left>) {
        let start = Instant::now();
        // As long as their parents are there.
        self.look_for_strays(false);
        let mut jobs = Vec::new();
        let main_stays = self.job.has_servers();
        if main_stays {
            jobs.extend(self.job.same());
        }
        for stray in &mut self.strays {
            let job = stray.job.as_ref().filter(|job| job.has_servers());
            let job = job.and_then(Job::same);
            stray.stays = job.is_some();
            jobs.extend(job);
        }
        if jobs.is_empty() {
            return (self.end(), None);
        }
        let left = Left::new(jobs);
        let all_others = |family: &Self| {
            let strays = family.strays.iter().filter(|stray| !stray.stays);
            let jobs = strays.filter_map(|stray| stray.job.as_ref());
            let jobs = jobs.chain((!main_stays).then_some(&family.job));
            let mut others = left.others(about);
            others.extend(jobs.flat_map(Job::processes));
            others
        };
        self.leaving = all_others(self);
        // See `end` for why one look isn't enough.
        let mut empty_looks = 0;
        while empty_looks < 2 && start.elapsed() < PATIENCE {
            self.strays.retain(|stray| stray.stays || stray.is_alive());
            let are_gone =
                all_others(self).is_empty() && self.strays.iter().all(|stray| stray.stays);
            if are_gone && self.look_for_strays(false) == 0 {
                empty_looks += 1;
                continue;
            }
            empty_looks = 0;
            all_others(self).iter().for_each(end_one);
            let strays = self.strays.iter().filter(|stray| !stray.stays);
            strays.for_each(Stray::end);
            thread::sleep(Duration::from_millis(1));
        }
        let worked = empty_looks == 2;
        self.ended = Some(worked);
        (worked, Some(left))
    }

    /// Ends everything and waits for it. Returns whether that worked. If it didn't, there's no
    /// second try.
    pub fn end(&mut self) -> bool {
        if let Some(worked) = self.ended {
            return worked;
        }
        let start = Instant::now();
        // As long as their parents are there.
        self.look_for_strays(false);
        self.leaving = self.processes().collect();
        // One of them could end just after it has started another one, and just before we get to it.
        // So a single look that finds nothing isn't enough.
        let mut empty_looks = 0;
        while empty_looks < 2 && start.elapsed() < PATIENCE {
            self.strays.retain(Stray::is_alive);
            // There's no point in looking for more before these are gone.
            let are_gone = self.job.alive() == 0 && self.strays.is_empty();
            if are_gone && self.look_for_strays(false) == 0 {
                empty_looks += 1;
                continue;
            }
            empty_looks = 0;
            self.job.terminate();
            self.strays.iter().for_each(Stray::end);
            thread::sleep(Duration::from_millis(1));
        }
        let worked = empty_looks == 2;
        self.ended = Some(worked);
        worked
    }
}

impl Drop for Family {
    fn drop(&mut self) {
        // Closing the jobs would do it for all but the strays that nobody has found yet.
        self.end();
    }
}

pub struct Job(pub OwnedHandle);

impl Job {
    pub fn new() -> io::Result<Job> {
        // SAFETY: Both arguments may be null: default security, no name.
        let job = Job(own(unsafe { CreateJobObjectW(null(), null()) })?);
        // SAFETY: A plain C struct for which all zeroes means "no limits".
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            // A program that crashes ends at once. Otherwise Windows may hold it for a while to
            // report the error.
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        // SAFETY: Pointer and size describe `limits`, which outlives the call.
        check(unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        })?;
        Ok(job)
    }

    pub fn add(&self, process: &OwnedHandle) -> io::Result<()> {
        // SAFETY: Both handles are open.
        check(unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process.as_raw_handle()) })
    }

    /// From now on, Windows sends a message to this port when a process begins or ends in here, and nobody else
    /// gets one any more. It starts with those that are there already.
    pub fn reports_to(&self, port: &OwnedHandle, key: usize) -> io::Result<()> {
        // There can only be one.
        self.reports_to_nobody();
        self.send_to(port.as_raw_handle(), key)
    }

    /// Nobody gets a message any more. They only pile up in a port that nobody reads.
    pub fn reports_to_nobody(&self) {
        // This fails if nobody gets one now.
        let _ = self.send_to(null_mut(), 0);
    }

    fn send_to(&self, port: HANDLE, key: usize) -> io::Result<()> {
        let to = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: key as *mut _,
            CompletionPort: port,
        };
        // SAFETY: Pointer and size describe `to`, which outlives the call. The port is open or null.
        check(unsafe {
            SetInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectAssociateCompletionPortInformation,
                (&raw const to).cast(),
                size_of::<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>() as u32,
            )
        })
    }

    fn has(&self, process: &OwnedHandle) -> bool {
        let mut is_inside = 0;
        // SAFETY: Both handles are open, and there's a place for the answer.
        unsafe {
            IsProcessInJob(
                process.as_raw_handle(),
                self.0.as_raw_handle(),
                &mut is_inside,
            )
        };
        is_inside != 0
    }

    /// Those that are in it right now. If there are very many, it's only some of them.
    pub fn processes(&self) -> Vec<OwnedHandle> {
        const MOST: usize = 500;
        // The first place has two numbers: how many there are, and how many of them follow.
        let mut list = vec![0usize; 1 + MOST];
        // SAFETY: Pointer and size describe `list`, which outlives the call. The last argument may
        // be null.
        unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicProcessIdList,
                list.as_mut_ptr().cast(),
                size_of_val(&*list) as u32,
                null_mut(),
            )
        };
        let ids = list[1..].iter().take_while(|id| **id != 0);
        // One of them may have ended, and another process may have its number now.
        ids.filter_map(|id| open(*id, LOOKING))
            .filter(|process| self.has(process))
            .collect()
    }

    fn has_servers(&self) -> bool {
        self.processes()
            .iter()
            .any(|it| is_alive(it) && is_server(it))
    }

    /// The same job. It stays as long as one of them does.
    fn same(&self) -> Option<Job> {
        self.0.try_clone().ok().map(Job)
    }

    pub fn terminate(&self) {
        // SAFETY: The handle is open.
        unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) };
    }

    fn alive(&self) -> u32 {
        self.accounts().map_or(1, |info| info.ActiveProcesses)
    }

    /// How many processes have ever been in it.
    fn total(&self) -> u32 {
        self.accounts().map_or(0, |info| info.TotalProcesses)
    }

    /// What all processes have done that have ever been in it.
    pub fn effort(&self) -> Effort {
        // SAFETY: Windows fills one of these for this question, and it's a plain C struct of numbers.
        let info: Option<JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION> =
            unsafe { self.ask(JobObjectBasicAndIoAccountingInformation) };
        let Some(info) = info else {
            return Effort::default();
        };
        // In units of 100 ns.
        let time = info.BasicInfo.TotalUserTime + info.BasicInfo.TotalKernelTime;
        let io = info.IoInfo;
        Effort {
            time: Duration::from_micros(time.unsigned_abs() / 10),
            // What comes from the network is among the others.
            bytes: [
                io.ReadTransferCount,
                io.WriteTransferCount,
                io.OtherTransferCount,
            ]
            .into_iter()
            .fold(0, u64::saturating_add),
        }
    }

    fn accounts(&self) -> Option<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION> {
        // SAFETY: As in `effort`.
        unsafe { self.ask(JobObjectBasicAccountingInformation) }
    }

    /// # Safety
    /// `T` has to be what Windows fills for this question, and all zeroes have to be fine for it.
    unsafe fn ask<T>(&self, about: i32) -> Option<T> {
        // SAFETY: That's up to the caller.
        let mut answer: T = unsafe { zeroed() };
        // SAFETY: Pointer and size describe `answer`, which outlives the call. The last argument
        // may be null.
        let known = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                about,
                (&raw mut answer).cast(),
                size_of::<T>() as u32,
                null_mut(),
            )
        };
        (known != 0).then_some(answer)
    }
}

// Not in Microsoft's documentation, but in every Windows since Vista. The documented ways to list
// processes take 60 ms on a busy PC, and this one less than a tenth of a millisecond.
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtGetNextProcess(
        process: HANDLE,
        access: u32,
        attributes: u32,
        flags: u32,
        next: *mut HANDLE,
    ) -> NTSTATUS;
}

pub fn open(id: usize, access: u32) -> Option<OwnedHandle> {
    let id = u32::try_from(id).ok().filter(|id| *id != 0)?;
    // SAFETY: Plain numbers.
    own(unsafe { OpenProcess(access, 0, id) }).ok()
}

/// All processes that we may look at.
struct Processes {
    last: Option<OwnedHandle>,
    /// Starting with the one created last. That's quicker, but the first versions of Windows 10
    /// can't do it.
    newest_first: bool,
}

impl Processes {
    fn new() -> Self {
        static CAN_GO_BACKWARDS: OnceLock<bool> = OnceLock::new();
        // There's always at least one process: ours.
        let can = CAN_GO_BACKWARDS.get_or_init(|| next_process(None, true).is_some());
        Self {
            last: None,
            newest_first: *can,
        }
    }
}

impl Iterator for Processes {
    type Item = OwnedHandle;

    fn next(&mut self) -> Option<OwnedHandle> {
        let next = next_process(self.last.as_ref(), self.newest_first)?;
        self.last = next.try_clone().ok();
        self.last.is_some().then_some(next)
    }
}

fn next_process(last: Option<&OwnedHandle>, backwards: bool) -> Option<OwnedHandle> {
    let last = last.map_or(null_mut(), |last| last.as_raw_handle());
    let mut next = null_mut();
    // SAFETY: The first handle is open or null, which means "from the start". There's a place for
    // the second one.
    let status = unsafe { NtGetNextProcess(last, LOOKING, 0, u32::from(backwards), &mut next) };
    // SAFETY: If the call succeeded, this is an open handle that nobody else owns.
    (status == STATUS_SUCCESS).then(|| unsafe { OwnedHandle::from_raw_handle(next) })
}

/// In units of 100 ns since 1601, like all times of processes.
pub fn created(process: &OwnedHandle) -> Option<u64> {
    times(process).map(|[created, _]| created)
}

/// The same for the end of one that isn't there any more.
pub fn ended(process: &OwnedHandle) -> Option<u64> {
    times(process).map(|[_, ended]| ended)
}

fn times(process: &OwnedHandle) -> Option<[u64; 2]> {
    // SAFETY: A plain C struct of numbers.
    let mut times: [FILETIME; 4] = unsafe { zeroed() };
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: The handle is open, and there are four places to write to.
    let known = unsafe { GetProcessTimes(process.as_raw_handle(), created, exited, kernel, user) };
    let time = |it: &FILETIME| u64::from(it.dwHighDateTime) << 32 | u64::from(it.dwLowDateTime);
    (known != 0).then(|| [time(created), time(exited)])
}

const FROM_1601_TO_1970: u64 = 11_644_473_600 * 10_000_000;

fn file_time(time: SystemTime) -> u64 {
    let time = time.duration_since(SystemTime::UNIX_EPOCH);
    FROM_1601_TO_1970 + (time.unwrap_or_default().as_nanos() / 100) as u64
}

/// The other way round.
pub fn when(time: u64) -> SystemTime {
    let time = time.saturating_sub(FROM_1601_TO_1970);
    SystemTime::UNIX_EPOCH + Duration::from_nanos(time.saturating_mul(100))
}

/// Whether it has begun to load its libraries. Before that, Windows may still be busy with creating
/// it, even if it has already used the CPU.
fn has_started(
    process: Option<&OwnedHandle>,
    created: u64,
    info: &PROCESS_BASIC_INFORMATION,
) -> bool {
    const LOADER: usize = 0x18;
    let Some(process) = process else {
        // If we mustn't read its memory, only time can tell.
        return created + 100_000_000 < file_time(SystemTime::now());
    };
    let place = info.PebBaseAddress as usize + LOADER;
    let loader = read(process, place, size_of::<usize>());
    loader.is_some_and(|loader| loader.iter().any(|byte| *byte != 0))
}

/// Whether it's still there, if only with its open files.
pub fn is_alive(process: &OwnedHandle) -> bool {
    // SAFETY: The handle is open.
    unsafe { WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

/// The name of its program, without the ending.
pub fn name(process: &OwnedHandle) -> Option<String> {
    let path = path(process)?;
    Some(path.file_stem()?.to_string_lossy().into_owned())
}

/// Where its program is.
pub fn path(process: &OwnedHandle) -> Option<PathBuf> {
    let mut path = vec![0u16; 1024];
    let mut length = path.len() as u32;
    // SAFETY: The handle is open. Pointer and length describe `path`.
    let known = unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, path.as_mut_ptr(), &mut length)
    };
    let path = path.get(..length as usize).filter(|_| known != 0)?;
    Some(OsString::from_wide(path).into())
}

pub fn basic_information(process: &OwnedHandle) -> Option<PROCESS_BASIC_INFORMATION> {
    // SAFETY: A plain C struct of numbers and pointers.
    let mut info: PROCESS_BASIC_INFORMATION = unsafe { zeroed() };
    // SAFETY: The handle is open. Pointer and size describe `info`, and the last argument may be
    // null.
    let status = unsafe {
        NtQueryInformationProcess(
            process.as_raw_handle(),
            ProcessBasicInformation,
            (&raw mut info).cast(),
            size_of::<PROCESS_BASIC_INFORMATION>() as u32,
            null_mut(),
        )
    };
    (status == STATUS_SUCCESS).then_some(info)
}

/// The program and its arguments, as it was started. Everybody may ask for that, unlike for what follows here.
pub fn line_of(process: &OwnedHandle) -> Option<Vec<String>> {
    // The longest line that Windows allows, with its head.
    let mut buffer = vec![0u64; (2 * 32_768 + size_of::<UNICODE_STRING>()).div_ceil(8)];
    let mut length = 0;
    // SAFETY: The handle is open. Pointer and size describe `buffer`.
    let status = unsafe {
        NtQueryInformationProcess(
            process.as_raw_handle(),
            ProcessCommandLineInformation,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 8) as u32,
            &mut length,
        )
    };
    if status != STATUS_SUCCESS {
        return None;
    }
    // SAFETY: Windows has written one of these to the start, and there's room for it.
    let head = unsafe { buffer.as_ptr().cast::<UNICODE_STRING>().read() };
    let units = usize::from(head.Length) / 2;
    let start = (head.Buffer as usize).checked_sub(buffer.as_ptr() as usize)?;
    let units = (start + 2 * units <= buffer.len() * 8 && start % 2 == 0).then_some(units)?;
    // SAFETY: It's behind the head, in the same buffer, as the line before this has made sure.
    let line = unsafe { std::slice::from_raw_parts(head.Buffer.cast_const(), units) };
    Some(take_apart(&String::from_utf16_lossy(line)))
}

/// `cmd` has rules of its own. Behind `/c`, there's a whole line in quotes, and those within it aren't masked.
fn take_apart(line: &str) -> Vec<String> {
    let all = words(line);
    let is_cmd = all.first().is_some_and(|program| {
        let name = program.rsplit(['/', '\\']).next().unwrap_or_default();
        ["cmd", "cmd.exe"]
            .iter()
            .any(|cmd| name.eq_ignore_ascii_case(cmd))
    });
    let behind = line.to_ascii_lowercase().find(" /c ").filter(|_| is_cmd);
    let Some(at) = behind.map(|at| at + 4) else {
        return all;
    };
    let given = line[at..].trim();
    let inside = given.strip_prefix('"').and_then(|it| it.strip_suffix('"'));
    let inside = inside.filter(|it| it.contains('"')).unwrap_or(given);
    [words(&line[..at]), words(inside)].concat()
}

/// What a process was started with. This place and those in there are the same in every 64-bit Windows, and
/// debuggers and task managers use them, too.
fn parameters_of(process: &OwnedHandle, info: &PROCESS_BASIC_INFORMATION) -> Option<usize> {
    const PARAMETERS: usize = 0x20;
    number(process, info.PebBaseAddress as usize + PARAMETERS)
}

/// The current folder of a process. Mostly, that's the one in which it was started. Virus scanners keep an eye on
/// whoever reads the memory of others, so only ask for this if it matters.
pub fn folder_of(id: usize) -> Option<PathBuf> {
    const FOLDER: usize = 0x38;
    let process = open(id, READING)?;
    let at = parameters_of(&process, &basic_information(&process)?)? + FOLDER;
    // Its length in bytes comes first, and then where it is.
    let length = number(&process, at)? & 0xffff;
    let text = read(&process, number(&process, at + size_of::<usize>())?, length)?;
    let (units, _) = text.as_chunks::<2>();
    let units: Vec<u16> = units.iter().map(|it| u16::from_ne_bytes(*it)).collect();
    let text = String::from_utf16_lossy(&units);
    (!text.is_empty()).then(|| text.into())
}

/// Whether nobody reads any more what a process prints. When somebody behind it in a pipe has seen enough, such as
/// `Select-Object -First`, PowerShell only closes the pipe since version 7.7, and leaves the process alone.
fn is_unheard(id: usize) -> bool {
    /// Until a new thread gets its turn. That can take long if the computer is busy with something else.
    const LONGEST_START: Duration = Duration::from_secs(10);
    /// From then on. Usually, it takes a few microseconds.
    const LONGEST: Duration = Duration::from_millis(50);
    let Some(output) = output_of(id) else {
        return false;
    };
    // As long as the process waits for somebody to take what it has written, Windows lets everybody wait who asks
    // about that pipe. So another thread does it, which goes on once the process has ended.
    let (sender, answer) = mpsc::channel();
    let ask = move || {
        let _ = sender.send(None);
        let _ = sender.send(Some(has_no_reader(&output)));
    };
    let Ok(asks) = thread::Builder::new().name("pipe".into()).spawn(ask) else {
        return false;
    };
    // It goes ahead of other programs, because whoever wants to know this waits for it.
    // SAFETY: The handle is open, and the call is only about this thread.
    unsafe { SetThreadPriority(asks.as_raw_handle(), THREAD_PRIORITY_HIGHEST) };
    answer.recv_timeout(LONGEST_START).is_ok() && answer.recv_timeout(LONGEST) == Ok(Some(true))
}

/// The standard output of another process.
fn output_of(id: usize) -> Option<OwnedHandle> {
    const OUTPUT: usize = 0x28;
    let process = open(id, READING | PROCESS_DUP_HANDLE)?;
    let at = parameters_of(&process, &basic_information(&process)?)? + OUTPUT;
    let theirs = number(&process, at)? as HANDLE;
    let mut ours = null_mut();
    // SAFETY: Both processes are open, and there's a place for our handle. Theirs is only a number for us, and
    // Windows checks it.
    check(unsafe {
        DuplicateHandle(
            process.as_raw_handle(),
            theirs,
            GetCurrentProcess(),
            &mut ours,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    })
    .ok()?;
    own(ours).ok()
}

/// Whether this is the end of a pipe, and nobody has the other one any more.
fn has_no_reader(output: &OwnedHandle) -> bool {
    // SAFETY: Plain C structs of numbers.
    let mut status: IO_STATUS_BLOCK = unsafe { zeroed() };
    // SAFETY: The same.
    let mut pipe: FILE_PIPE_LOCAL_INFORMATION = unsafe { zeroed() };
    // SAFETY: The handle is open. Pointer and size describe `pipe`. The call only returns when it's done, so both
    // places are there for long enough.
    let answer = unsafe {
        NtQueryInformationFile(
            output.as_raw_handle(),
            &mut status,
            (&raw mut pipe).cast(),
            size_of::<FILE_PIPE_LOCAL_INFORMATION>() as u32,
            FilePipeLocalInformation,
        )
    };
    answer == STATUS_SUCCESS && pipe.NamedPipeState == FILE_PIPE_CLOSING_STATE
}

/// The environment variables of another process.
pub fn variables_of(process: &OwnedHandle, info: &PROCESS_BASIC_INFORMATION) -> Option<Vec<u8>> {
    const VARIABLES: usize = 0x80;
    const SIZE: usize = 0x3f0;
    /// More than any real one, so that a strange process can't make us use up the memory.
    const LIMIT: usize = 1 << 20;

    let parameters = parameters_of(process, info)?;
    let size = number(process, parameters + SIZE)?.min(LIMIT);
    read(process, number(process, parameters + VARIABLES)?, size)
}

fn number(process: &OwnedHandle, at: usize) -> Option<usize> {
    let bytes = read(process, at, size_of::<usize>())?;
    Some(usize::from_ne_bytes(bytes.try_into().ok()?))
}

fn read(process: &OwnedHandle, at: usize, size: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0; size];
    let mut length = 0;
    // SAFETY: The handle is open. Pointer and size describe `bytes`. The address belongs to the
    // other process, and Windows checks it.
    let worked = unsafe {
        ReadProcessMemory(
            process.as_raw_handle(),
            at as *const _,
            bytes.as_mut_ptr().cast(),
            size,
            &mut length,
        )
    };
    (worked != 0 && length == size).then_some(bytes)
}

fn contains(bytes: &[u8], part: &[u8]) -> bool {
    bytes.windows(part.len()).any(|window| window == part)
}

#[cfg(test)]
mod tests {
    use std::{
        os::windows::process::CommandExt,
        process::{Child, Command, Stdio},
        sync::atomic::{AtomicBool, AtomicUsize},
    };

    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, GetCurrentThread, THREAD_PRIORITY_ABOVE_NORMAL,
    };

    use super::{super::Ahead, *};

    #[test]
    fn a_line_is_divided_as_its_program_does_it() {
        let arguments = [
            "/nologo",
            "a b",
            r"c\d",
            r#"e"f"#,
            r"g h\",
            r#"i\"j"#,
            "",
            r"f:\\bazel\\A-server.jar",
            "-pipename:x",
        ];
        // It never runs.
        let mut child = Command::new("cmd");
        child
            .args(arguments)
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
        let mut child = child.spawn().unwrap();
        let line = line_of(&child.as_handle().try_clone_to_owned().unwrap());
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(line.unwrap(), [&["cmd"][..], &arguments].concat());

        let java = take_apart(r#""C:\a b\java.exe" -jar x.jar"#);
        assert_eq!(java, [r"C:\a b\java.exe", "-jar", "x.jar"]);
        assert_eq!(take_apart(" java  -version "), ["java", "-version"]);
        assert!(take_apart("").is_empty());
        // What's behind `/c` has its own quotes.
        let batch = take_apart(r#"C:\x\CMD.EXE /d /c ""D:\a b\gradlew.bat" test "c d"""#);
        let behind = [r"D:\a b\gradlew.bat", "test", "c d"];
        assert_eq!(
            batch,
            [&[r"C:\x\CMD.EXE", "/d", "/c"][..], &behind].concat()
        );
    }

    #[test]
    fn it_knows_whom_nobody_hears() {
        let start = |command: &mut Command| {
            command
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null());
            command.stdout(Stdio::piped()).stderr(Stdio::null());
            command.spawn().unwrap()
        };
        let mut talks = start(Command::new("ping").args(["-n", "60", "127.0.0.1"]));
        let id = talks.id() as usize;
        assert!(!is_unheard(id));
        drop(talks.stdout.take());
        assert!(is_unheard(id));
        // A virtual computer can lose its own turn at any moment.
        assert!(while_others_are_busy(|| (0..5).any(|_| is_unheard(id))));

        // Nobody takes what this one writes, so it soon waits for that. Then there's no answer.
        let mut waits = start(Command::new("cmd").raw_arg("/d /c for /l %i in (1,0,2) do @echo x"));
        let begun = Instant::now();
        loop {
            let asked = Instant::now();
            assert!(!is_unheard(waits.id() as usize));
            if asked.elapsed() >= Duration::from_millis(50) {
                break;
            }
            assert!(begun.elapsed() < Duration::from_secs(60), "it never waits");
        }
        for child in [&mut talks, &mut waits] {
            child.kill().unwrap();
            child.wait().unwrap();
        }
    }

    /// Does something while others need all processors, and go ahead of every new thread.
    fn while_others_are_busy<T>(work: impl FnOnce() -> T) -> T {
        let others = thread::available_parallelism().unwrap().get();
        let (busy, is_done) = (AtomicUsize::new(0), AtomicBool::new(false));
        thread::scope(|scope| {
            for _ in 0..others {
                scope.spawn(|| {
                    // SAFETY: It's only about this thread.
                    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
                    busy.fetch_add(1, Ordering::Relaxed);
                    while !is_done.load(Ordering::Relaxed) {
                        std::hint::spin_loop();
                    }
                });
            }
            let _ahead = Ahead::new();
            while busy.load(Ordering::Relaxed) < others {
                thread::sleep(Duration::from_millis(1));
            }
            let result = work();
            is_done.store(true, Ordering::Relaxed);
            result
        })
    }

    /// It has ended, and has left another one behind.
    fn gone() -> Child {
        let mut gone = Command::new("cmd");
        gone.args(["/d", "/c", "start /b ping -n 60 127.0.0.1"]);
        gone.stdin(Stdio::null()).stdout(Stdio::null());
        gone.stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
        let mut gone = gone.spawn().unwrap();
        gone.wait().unwrap();
        gone
    }

    /// Windows soon gives the number of a process to another one. If that's a program of ours, what the last
    /// owner has left behind still isn't.
    #[test]
    fn nobody_inherits_the_children_of_another_process() {
        let last = gone();
        let process = last.as_handle().try_clone_to_owned().unwrap();
        let family = |created: u64| {
            let mut family = Family::new(&mut Variables::default()).unwrap();
            // However long all this takes.
            family.begun -= Duration::from_secs(60);
            family.main = Some((last.id() as usize, created));
            family
        };
        let mut stranger = family(file_time(SystemTime::now()));
        assert_eq!(stranger.look_for_strays(false), 0);
        drop(stranger);

        let mut own = family(created(&process).unwrap());
        assert_ne!(own.look_for_strays(false), 0, "the last one has ended them");
        assert!(own.end());
    }
}
