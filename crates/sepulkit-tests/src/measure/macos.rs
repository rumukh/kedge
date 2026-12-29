// Rust has no safe way to do this. Every call gets a pointer to a local value and its size.
#![allow(unsafe_code)]

use std::{io, mem, time::Duration};

use super::Used;

/// More than this isn't counted. Without a change, macOS doesn't let a program open even as many.
const MOST_FILES: usize = 20_000;

#[allow(deprecated)] // The suggested crate would only be there for these two numbers.
pub fn used(process: u32) -> io::Result<Used> {
    // SAFETY: Both structs only have numbers, for which zero is valid.
    let (mut usage, mut base): (libc::rusage_info_v2, libc::mach_timebase_info) =
        unsafe { (mem::zeroed(), mem::zeroed()) };
    // SAFETY: The pointer leads to a struct of the kind that the second argument names.
    let failed = unsafe {
        let buffer = (&raw mut usage).cast();
        libc::proc_pid_rusage(process as i32, libc::RUSAGE_INFO_V2, buffer)
    };
    if failed != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The pointer leads to a struct of the right kind.
    unsafe { libc::mach_timebase_info(&raw mut base) };
    let ticks = usage.ri_user_time + usage.ri_system_time;
    let nanos = u128::from(ticks) * u128::from(base.numer) / u128::from(base.denom.max(1));

    // SAFETY: It only has numbers.
    let mut task: libc::proc_taskinfo = unsafe { mem::zeroed() };
    about(
        process,
        libc::PROC_PIDTASKINFO,
        (&raw mut task).cast(),
        mem::size_of_val(&task),
    )?;
    let none = libc::proc_fdinfo {
        proc_fd: 0,
        proc_fdtype: 0,
    };
    let mut files = vec![none; MOST_FILES];
    let size = mem::size_of_val(&files[..]);
    let filled = about(
        process,
        libc::PROC_PIDLISTFDS,
        files.as_mut_ptr().cast(),
        size,
    )?;
    Ok(Used {
        memory: usage.ri_phys_footprint,
        handles: Some((filled / mem::size_of::<libc::proc_fdinfo>()) as u64),
        threads: task.pti_threadnum as u64,
        cpu: Duration::from_nanos(nanos as u64),
        written: Some(usage.ri_diskio_byteswritten),
    })
}

/// Fills the buffer, and returns how many bytes there are in it.
fn about(process: u32, what: i32, buffer: *mut libc::c_void, size: usize) -> io::Result<usize> {
    // SAFETY: The callers have a buffer of this size, for just this kind of answer.
    let filled = unsafe { libc::proc_pidinfo(process as i32, what, 0, buffer, size as i32) };
    match filled {
        1.. => Ok(filled as usize),
        _ => Err(io::Error::last_os_error()),
    }
}
