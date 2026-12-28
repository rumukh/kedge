//! A job object. The kernel enforces it, and ends the process when the host ends.
#![allow(unsafe_code)]

use std::{
    io,
    mem::{size_of, zeroed},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    process::{Child, Command},
    ptr::{from_ref, null},
    thread,
    time::Duration,
};

use windows_sys::Win32::{
    Foundation::{ERROR_ACCESS_DENIED, FILETIME, HANDLE},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_JOB_MEMORY,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PRIORITY_CLASS,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject, TerminateJobObject,
        },
        ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
        },
        Threading::{
            DETACHED_PROCESS, GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetThreadTimes,
            NORMAL_PRIORITY_CLASS, TerminateProcess,
        },
    },
};

use crate::{Limits, Usage};

pub const LIMITS_MEMORY: bool = true;

#[derive(Debug)]
pub struct Applied {
    job: OwnedHandle,
}

/// Nothing to do on Windows.
pub fn prepare() {}

/// No console, so nothing flashes on the screen, and no console host is started for it.
pub fn hide(command: &mut Command) {
    command.creation_flags(DETACHED_PROCESS);
}

/// Windows doesn't keep a list of those that have ended.
pub fn bury(_: &mut Child) {}

/// See [`crate::be_silent_if_ending`]. There's no better way to find out.
pub fn be_silent_if_ending() {
    let refused = thread::Builder::new().spawn(|| {}).err();
    let refused = refused.and_then(|error| error.raw_os_error());
    if refused == Some(ERROR_ACCESS_DENIED as i32) {
        // It's gone long before this is over. If not, there's another reason.
        thread::sleep(Duration::from_secs(5));
    }
}

fn check(succeeded: i32) -> io::Result<()> {
    match succeeded {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

impl Applied {
    pub fn new(child: &Child, limits: Limits) -> io::Result<Self> {
        // SAFETY: Both arguments are optional. A new handle has no other owner.
        let job = unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(job)
        };
        // SAFETY: The struct only has numbers, for which zero is valid and means "no limit".
        let mut settings: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        settings.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_JOB_MEMORY
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_PRIORITY_CLASS
            // A crash ends the process at once, without a dialog or an error report first.
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        settings.BasicLimitInformation.ActiveProcessLimit = 1;
        // Not lower. While an agent compiles something, a process below normal priority hardly gets
        // to run, and its panel would freeze for seconds.
        settings.BasicLimitInformation.PriorityClass = NORMAL_PRIORITY_CLASS;
        settings.JobMemoryLimit = usize::try_from(limits.memory).unwrap_or(usize::MAX);
        // SAFETY: The job is open, and the pointer and the size describe `settings`.
        check(unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                from_ref(&settings).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        })?;
        // SAFETY: Both handles are open, and `child` keeps its own open.
        check(unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) })?;
        Ok(Self { job })
    }

    pub fn kill(&self, _: &mut Child) -> io::Result<()> {
        // SAFETY: The job is open.
        check(unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) })
    }

    /// Windows fails the allocation instead, and the process ends with a code of its own.
    pub fn ran_out_of_memory(&self) -> bool {
        false
    }
}

fn duration(time: FILETIME) -> Duration {
    let ticks = u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    Duration::from_nanos(ticks * 100)
}

type QueryTimes = unsafe extern "system" fn(
    HANDLE,
    *mut FILETIME,
    *mut FILETIME,
    *mut FILETIME,
    *mut FILETIME,
) -> i32;

fn cpu_time(handle: HANDLE, query: QueryTimes) -> io::Result<Duration> {
    let mut times = [FILETIME::default(); 4];
    let [created, ended, kernel, user] = &mut times;
    // SAFETY: The handle is open, and each pointer is a place of its own for one result.
    check(unsafe { query(handle, created, ended, kernel, user) })?;
    Ok(duration(times[2]) + duration(times[3]))
}

/// How long this thread has really run, without the time in which it waited for its turn.
pub fn thread_cpu_time() -> Duration {
    // SAFETY: This returns a constant that always means the current thread.
    let thread = unsafe { GetCurrentThread() };
    cpu_time(thread, GetThreadTimes).unwrap_or_default()
}

pub fn usage(child: &Child) -> io::Result<Usage> {
    let mut memory = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..PROCESS_MEMORY_COUNTERS_EX::default()
    };
    let handle = child.as_raw_handle();
    // SAFETY: The handle is open. The function takes the longer struct if `cb` says so.
    check(unsafe {
        GetProcessMemoryInfo(
            handle,
            (&raw mut memory).cast::<PROCESS_MEMORY_COUNTERS>(),
            memory.cb,
        )
    })?;
    Ok(Usage {
        cpu: cpu_time(handle, GetProcessTimes)?,
        private: memory.PrivateUsage as u64,
        resident: memory.WorkingSetSize as u64,
    })
}

/// Makes C's `abort`, which is where a failed assertion in QuickJS ends up, end at once.
pub fn settle_in() {
    const CALL_REPORT_FAULT: u32 = 2;
    unsafe extern "C" {
        fn _set_abort_behavior(flags: u32, mask: u32) -> u32;
    }
    // SAFETY: It only changes a setting of the C runtime, and no other thread is running yet.
    unsafe { _set_abort_behavior(0, CALL_REPORT_FAULT) };
}

/// The job already forbids it.
pub fn start_nothing_more() {}

pub fn exit_now(code: i32) -> ! {
    // SAFETY: This ends the current process, so nothing can observe what it leaves behind.
    unsafe { TerminateProcess(GetCurrentProcess(), code as u32) };
    std::process::abort()
}
