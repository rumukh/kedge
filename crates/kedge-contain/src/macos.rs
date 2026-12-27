//! macOS has no limit for the memory of a single process, so the host has to look. The engine's own
//! limit usually comes first.
#![allow(unsafe_code)]

use std::{
    io,
    mem::zeroed,
    process::{Child, Command},
    thread,
    time::Duration,
};

use rustix::{
    process::{Pid, Resource, Rlimit, WaitOptions, getppid, setrlimit, waitpid},
    time::{ClockId, clock_gettime},
};

use crate::{Limits, Usage};

pub const LIMITS_MEMORY: bool = false;

#[derive(Debug)]
pub struct Applied;

/// Nothing to do on macOS.
pub fn prepare() {}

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

impl Applied {
    pub fn new(_: &Child, _: Limits) -> io::Result<Self> {
        Ok(Self)
    }

    pub fn kill(&self, child: &mut Child) -> io::Result<()> {
        child.kill()
    }

    pub fn ran_out_of_memory(&self) -> bool {
        false
    }
}

/// How long this thread has really run, without the time in which it waited for its turn.
pub fn thread_cpu_time() -> Duration {
    let time = clock_gettime(ClockId::ThreadCPUTime);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[allow(deprecated)] // The suggested crate would only be there for these two numbers.
pub fn usage(child: &Child) -> io::Result<Usage> {
    // SAFETY: Both structs only have numbers, for which zero is valid.
    let (mut info, mut base): (libc::rusage_info_v2, libc::mach_timebase_info) =
        unsafe { (zeroed(), zeroed()) };
    // SAFETY: The pointer leads to a struct of the kind that the second argument names.
    let result = unsafe {
        let buffer = (&raw mut info).cast();
        libc::proc_pid_rusage(child.id() as i32, libc::RUSAGE_INFO_V2, buffer)
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The pointer leads to a struct of the right kind.
    unsafe { libc::mach_timebase_info(&raw mut base) };
    let ticks = info.ri_user_time + info.ri_system_time;
    let nanos = u128::from(ticks) * u128::from(base.numer) / u128::from(base.denom.max(1));
    Ok(Usage {
        cpu: Duration::from_nanos(nanos as u64),
        private: info.ri_phys_footprint,
        resident: info.ri_resident_size,
    })
}

/// Ends when the host does. Its programs also end when nobody can talk to them any more, but one
/// that's busy wouldn't notice.
pub fn settle_in() {
    let none = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    let _ = setrlimit(Resource::Core, none);
    let host = getppid();
    thread::spawn(move || {
        while getppid() == host {
            thread::sleep(Duration::from_millis(500));
        }
        exit_now(1);
    });
}

/// Zero means no more processes for this process, whatever the user is running.
pub fn start_nothing_more() {
    let none = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    let _ = setrlimit(Resource::Nproc, none);
}

pub fn exit_now(code: i32) -> ! {
    // SAFETY: This ends the current process, so nothing can observe what it leaves behind.
    unsafe { libc::_exit(code) }
}
