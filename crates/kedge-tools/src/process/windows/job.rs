//! Everything a program starts, in one job object.
//!
//! Windows ends the processes in a job when the last handle to it closes, and that's what happens
//! when this process is killed. An ordinary process can't leave the job.
//!
//! Programs from the Microsoft Store can, though. Windows starts them outside, and by default
//! their children leave them, too. PowerShell itself often comes from there. That's why every
//! program also gets a variable with a unique value, which all of its descendants inherit.
//! Processes that have it but aren't in the job are strays, and each gets a job of its own.

use std::{
    collections::HashSet,
    ffi::OsString,
    io,
    mem::{size_of, zeroed},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use windows_sys::{
    Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation},
    Win32::{
        Foundation::{FILETIME, HANDLE, NTSTATUS, STATUS_SUCCESS, WAIT_TIMEOUT},
        System::{
            Diagnostics::Debug::ReadProcessMemory,
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
                JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
                QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
            },
            Threading::{
                GetProcessTimes, PROCESS_BASIC_INFORMATION, PROCESS_QUERY_INFORMATION,
                PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, PROCESS_VM_READ,
                TerminateProcess, WaitForSingleObject,
            },
        },
    },
};

use super::{PATIENCE, Variables, check, own};

/// The name of that variable.
pub const MARK: &str = "KEDGE_SHELL";

/// All processes of one program. They end when this is dropped.
pub struct Family {
    job: Job,
    /// The value of [`MARK`], as it's in the memory of the processes.
    mark: Vec<u8>,
    /// Nothing older can belong to it.
    begun: SystemTime,
    strays: Vec<Stray>,
    /// Those that don't belong to it: their number and when they were created. Looking into the
    /// memory of thousands of processes once is enough.
    strangers: HashSet<(usize, u64)>,
    has_ended: bool,
}

struct Stray {
    process: OwnedHandle,
    id: usize,
    /// Ends the process and what it starts if we can't do it any more. Windows doesn't always
    /// allow that.
    job: Option<Job>,
}

impl Stray {
    /// Whether it's still there, or anything that it has started.
    fn is_alive(&self) -> bool {
        is_alive(&self.process) || self.job.as_ref().is_some_and(|job| job.alive() > 0)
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
        Ok(Family {
            job: Job::new()?,
            mark: mark.encode_utf16().flat_map(u16::to_ne_bytes).collect(),
            begun,
            strays: Vec::new(),
            strangers: HashSet::new(),
            has_ended: false,
        })
    }

    /// Call this with the program itself, before it runs.
    pub fn add(&self, process: &OwnedHandle) -> io::Result<()> {
        self.job.add(process)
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
        self.strays.retain(Stray::is_alive);
        let before = self.strays.len();
        // The clock may have been set back a little in the meantime.
        let begun = file_time(self.begun - Duration::from_secs(2));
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
            // While we have a handle to a process, its number can't be used again.
            let id = info.UniqueProcessId;
            let is_known = |stray: &Stray| {
                stray.id == id || stray.job.as_ref().is_some_and(|job| job.has(&process))
            };
            if self.strangers.contains(&(id, created)) || self.strays.iter().any(is_known) {
                continue;
            }
            let Some(memory) = Memory::of(&process, &info) else {
                continue;
            };
            if !contains(&memory.variables, &self.mark) {
                if memory.is_running {
                    self.strangers.insert((id, created));
                }
                continue;
            }
            if only_running && !memory.is_running {
                continue;
            }
            let job = Job::new().and_then(|job| job.add(&process).map(|()| job));
            self.strays.push(Stray {
                process,
                id,
                job: job.ok(),
            });
        }
        self.strays.len() - before
    }

    /// Ends everything and waits for it. Returns whether that worked.
    pub fn end(&mut self) -> bool {
        let start = Instant::now();
        while !self.has_ended {
            let alive = self.job.alive();
            // Only look once the others can't start any more of them.
            let found = if alive == 0 {
                self.look_for_strays(false)
            } else {
                0
            };
            self.strays.retain(Stray::is_alive);
            if alive == 0 && found == 0 && self.strays.is_empty() {
                self.has_ended = true;
                break;
            }
            if start.elapsed() > PATIENCE {
                return false;
            }
            self.job.terminate();
            self.strays.iter().for_each(Stray::end);
            thread::sleep(Duration::from_millis(1));
        }
        true
    }
}

impl Drop for Family {
    fn drop(&mut self) {
        // Closing the jobs would do it for all but the strays that nobody has found yet.
        self.end();
    }
}

struct Job(OwnedHandle);

impl Job {
    fn new() -> io::Result<Job> {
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

    fn add(&self, process: &OwnedHandle) -> io::Result<()> {
        // SAFETY: Both handles are open.
        check(unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process.as_raw_handle()) })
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

    fn terminate(&self) {
        // SAFETY: The handle is open.
        unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) };
    }

    fn alive(&self) -> u32 {
        // SAFETY: A plain C struct of numbers.
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { zeroed() };
        // SAFETY: Pointer and size describe `info`, which outlives the call. The last argument
        // may be null.
        let known = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                null_mut(),
            )
        };
        if known == 0 { 1 } else { info.ActiveProcesses }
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

/// The processes that we may look into.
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
    const ACCESS: u32 = PROCESS_QUERY_INFORMATION
        | PROCESS_VM_READ
        | PROCESS_SET_QUOTA
        | PROCESS_SYNCHRONIZE
        | PROCESS_TERMINATE;
    let last = last.map_or(null_mut(), |last| last.as_raw_handle());
    let mut next = null_mut();
    // SAFETY: The first handle is open or null, which means "from the start". There's a place for
    // the second one.
    let status = unsafe { NtGetNextProcess(last, ACCESS, 0, u32::from(backwards), &mut next) };
    // SAFETY: If the call succeeded, this is an open handle that nobody else owns.
    (status == STATUS_SUCCESS).then(|| unsafe { OwnedHandle::from_raw_handle(next) })
}

/// In units of 100 ns since 1601, like all times of processes.
fn created(process: &OwnedHandle) -> Option<u64> {
    // SAFETY: A plain C struct of numbers.
    let mut times: [FILETIME; 4] = unsafe { zeroed() };
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: The handle is open, and there are four places to write to.
    let known = unsafe { GetProcessTimes(process.as_raw_handle(), created, exited, kernel, user) };
    (known != 0).then(|| u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

fn file_time(time: SystemTime) -> u64 {
    const FROM_1601_TO_1970: u64 = 11_644_473_600 * 10_000_000;
    let time = time.duration_since(SystemTime::UNIX_EPOCH);
    FROM_1601_TO_1970 + (time.unwrap_or_default().as_nanos() / 100) as u64
}

fn is_alive(process: &OwnedHandle) -> bool {
    // SAFETY: The handle is open.
    unsafe { WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

fn basic_information(process: &OwnedHandle) -> Option<PROCESS_BASIC_INFORMATION> {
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

/// What we need from the memory of another process.
struct Memory {
    /// Whether it has begun to load its libraries. That's the first thing it does by itself.
    is_running: bool,
    variables: Vec<u8>,
}

impl Memory {
    /// These places are the same in every 64-bit Windows, and debuggers use them, too.
    fn of(process: &OwnedHandle, info: &PROCESS_BASIC_INFORMATION) -> Option<Memory> {
        const LOADER: usize = 0x18;
        const PARAMETERS: usize = 0x20;
        const VARIABLES: usize = 0x80;
        const SIZE: usize = 0x3f0;
        /// More than any real one, so that a strange process can't make us use up the memory.
        const LIMIT: usize = 1 << 20;

        let base = info.PebBaseAddress as usize;
        let number = |at: usize| {
            let bytes = read(process, at, size_of::<usize>())?;
            Some(usize::from_ne_bytes(bytes.try_into().ok()?))
        };
        let parameters = number(base + PARAMETERS)?;
        let size = number(parameters + SIZE)?.min(LIMIT);
        Some(Memory {
            is_running: number(base + LOADER)? != 0,
            variables: read(process, number(parameters + VARIABLES)?, size)?,
        })
    }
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
