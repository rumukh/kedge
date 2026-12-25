//! A job object. The kernel enforces it, and ends the process when the host ends.
#![allow(unsafe_code)]

use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::ptr::{from_ref, null};
use std::time::Duration;

use windows_sys::Win32::Foundation::{FILETIME, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_JOB_MEMORY,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PRIORITY_CLASS,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{
    DETACHED_PROCESS, GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetThreadTimes,
    NORMAL_PRIORITY_CLASS, TerminateProcess,
};

use crate::{Limits, Usage};

#[derive(Debug)]
pub struct Applied {
    job: OwnedHandle,
}

/// No console, so nothing flashes on screen and no console host is started for it.
pub fn prepare(command: &mut Command) {
    command.creation_flags(DETACHED_PROCESS);
}

fn check(succeeded: i32) -> io::Result<()> {
    if succeeded == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl Applied {
    pub fn new(child: &Child, limits: Limits) -> io::Result<Self> {
        // SAFETY: both arguments are optional. A new handle has no other owner.
        let job = unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(job)
        };
        // SAFETY: the struct holds only numbers, for which zero is valid and means "no limit".
        let mut settings: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        settings.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_JOB_MEMORY
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_PRIORITY_CLASS
            // A crash ends the process at once, without a dialog or an error report first.
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        settings.BasicLimitInformation.ActiveProcessLimit = 1;
        // Not lower. While the agent compiles something, a process below normal priority hardly gets
        // to run, and its panel would freeze for seconds.
        settings.BasicLimitInformation.PriorityClass = NORMAL_PRIORITY_CLASS;
        settings.JobMemoryLimit = usize::try_from(limits.memory).unwrap_or(usize::MAX);
        // SAFETY: the job is open, and the pointer and size describe `settings`.
        check(unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                from_ref(&settings).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        })?;
        // SAFETY: both handles are open, and `child` keeps its own open.
        check(unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) })?;
        Ok(Self { job })
    }

    pub fn kill(&self, _child: &mut Child) -> io::Result<()> {
        // SAFETY: the job is open.
        check(unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) })
    }

    /// Windows fails the allocation instead, and the process exits with a code of its own.
    pub fn ran_out_of_memory(&self) -> bool {
        false
    }
}

fn duration(time: FILETIME) -> Duration {
    let ticks = u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    Duration::from_nanos(ticks * 100)
}

fn cpu_time(
    handle: HANDLE,
    query: unsafe extern "system" fn(
        HANDLE,
        *mut FILETIME,
        *mut FILETIME,
        *mut FILETIME,
        *mut FILETIME,
    ) -> i32,
) -> io::Result<Duration> {
    let mut times = [FILETIME::default(); 4];
    let [created, ended, kernel, user] = &mut times;
    // SAFETY: the handle is open, and each pointer is a separate place for one result.
    check(unsafe { query(handle, created, ended, kernel, user) })?;
    Ok(duration(times[2]) + duration(times[3]))
}

/// How long this thread has actually run, leaving out the time it was waiting for its turn.
pub fn thread_cpu_time() -> Duration {
    // SAFETY: this returns a constant that always means the current thread.
    let thread = unsafe { GetCurrentThread() };
    cpu_time(thread, GetThreadTimes).unwrap_or_default()
}

pub fn usage(child: &Child) -> io::Result<Usage> {
    let mut memory = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..PROCESS_MEMORY_COUNTERS_EX::default()
    };
    let handle = child.as_raw_handle();
    // SAFETY: the handle is open. The function accepts the longer struct when `cb` says so.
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
        peak: memory.PeakPagefileUsage as u64,
        resident: memory.WorkingSetSize as u64,
    })
}

/// Windows leaves nothing behind.
pub fn tidy_up() {}
/// Makes C's `abort`, which is where a failed assertion in QuickJS ends up, exit at once.
pub fn settle_in() {
    const CALL_REPORT_FAULT: u32 = 2;
    unsafe extern "C" {
        fn _set_abort_behavior(flags: u32, mask: u32) -> u32;
    }
    // SAFETY: it only changes a setting of the C runtime, and no other thread is running yet.
    unsafe { _set_abort_behavior(0, CALL_REPORT_FAULT) };
}

/// The job already forbids it.
pub fn start_nothing_more() {}

pub fn exit_now(code: i32) -> ! {
    // SAFETY: this ends the current process, so nothing can observe what it leaves behind.
    unsafe { TerminateProcess(GetCurrentProcess(), code as u32) };
    std::process::abort()
}
