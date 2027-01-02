//! Hosts that clients have started, and clients that a failed test has left behind. Nobody holds a
//! handle to them.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    mem,
    path::Path,
    process::Child,
};

/// Every host of a test writes its number into this file, inside the folder for the data, and when
/// it was started. Windows soon gives the number to another process, and that can be a host of the
/// test beside it. Clients do the same in the folder for their logs.
pub const NUMBERS: &str = "hosts.txt";

pub fn write_down(folder: &Path) -> io::Result<()> {
    let mut options = OpenOptions::new();
    let mut file = options
        .create(true)
        .append(true)
        .open(folder.join(NUMBERS))?;
    let number = std::process::id();
    let start = start_of(number).unwrap_or_default();
    file.write_all(format!("{number} {start}\n").as_bytes())
}

/// Whoever runs tests in the background while somebody else works on this computer wants the same for their
/// hosts. But a host raises itself above all others when it starts. So call this before that, and what it
/// returns afterwards.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn stay_in_background() -> impl FnOnce() {
    use windows_sys::Win32::System::Threading::{
        BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetPriorityClass, IDLE_PRIORITY_CLASS,
        SetPriorityClass,
    };
    // SAFETY: The handle always refers to this process, and there are no pointers.
    let class = unsafe { GetPriorityClass(GetCurrentProcess()) };
    move || {
        if matches!(class, IDLE_PRIORITY_CLASS | BELOW_NORMAL_PRIORITY_CLASS) {
            // SAFETY: The same.
            unsafe { SetPriorityClass(GetCurrentProcess(), class) };
        }
    }
}

#[cfg(unix)]
pub fn stay_in_background() -> impl FnOnce() {
    || {}
}

/// The hosts or clients that were started in a folder.
#[derive(Default)]
pub struct Hosts {
    /// So many of them are dead for sure.
    dead: usize,
}

impl Hosts {
    /// Kills all of them without a warning, like a crash or a power failure. Returns how many
    /// were still alive.
    pub fn kill_all(&mut self, folder: &Path, program: &Path) -> usize {
        let new = self.take(folder).into_iter();
        let killed = new.filter(|(number, start)| kill(*number, Some(*start), program));
        killed.count()
    }

    /// The numbers of those that may still be alive, and when they were started. Whoever takes them has to
    /// [`kill`] them, because from now on, they count as dead.
    pub fn take(&mut self, folder: &Path) -> Vec<(u32, u64)> {
        let mut hosts = read(folder);
        let dead = mem::replace(&mut self.dead, hosts.len());
        hosts.split_off(dead.min(hosts.len()))
    }
}

/// Hosts are killed at any time, also while they create a process, and nobody else would wake that up. This
/// ends it, but only what comes from this host. It has to have ended.
pub fn tidy_up_after(host: &Child) {
    #[cfg(windows)]
    end_what_sleeps(std::os::windows::io::AsHandle::as_handle(host));
    #[cfg(unix)]
    let _ = host;
}

#[cfg(windows)]
fn end_what_sleeps(host: std::os::windows::io::BorrowedHandle) {
    for sleeper in sepulkit_contain::sleepers::left_by(host).unwrap() {
        sleeper.end().unwrap();
    }
}

/// What the hosts in this folder have left behind all the same. This only looks.
#[cfg(windows)]
pub fn left_behind(folder: &Path) -> Vec<sepulkit_contain::sleepers::About> {
    let hosts = read(folder);
    let is_theirs = |parent: u32, created: u64| {
        let mut hosts = hosts.iter();
        hosts.any(|(number, start)| *number == parent && *start <= created)
    };
    let orphans = sepulkit_contain::sleepers::orphans().unwrap().into_iter();
    orphans
        .filter(|it| is_theirs(it.parent, it.created))
        .collect()
}

/// The number of the one that was started last.
pub fn newest(folder: &Path) -> Option<u32> {
    read(folder).last().map(|(number, _)| *number)
}

/// Kills that one.
pub fn kill_newest(folder: &Path, program: &Path) {
    let (number, start) = *read(folder).last().expect("there's a host");
    assert!(kill(number, Some(start), program), "it's gone already");
}

/// The numbers of all that were ever started in this folder, and when that was.
pub fn read(folder: &Path) -> Vec<(u32, u64)> {
    let hosts = fs::read_to_string(folder.join(NUMBERS)).unwrap_or_default();
    let hosts = hosts.lines().filter_map(|line| {
        let (number, start) = line.split_once(' ')?;
        Some((number.parse().ok()?, start.parse().ok()?))
    });
    hosts.collect()
}

/// When the process with this number was started. `None` if there's none.
#[cfg(windows)]
#[allow(unsafe_code)]
fn start_of(process: u32) -> Option<u64> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: It has no pointers.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: It's a valid handle, and nobody else closes it.
    start_of_open(&unsafe { OwnedHandle::from_raw_handle(handle) })
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn start_of_open(handle: &std::os::windows::io::OwnedHandle) -> Option<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{Foundation::FILETIME, System::Threading::GetProcessTimes};
    let mut times = [FILETIME::default(); 4];
    let [start, end, kernel, user] = &mut times;
    // SAFETY: The handle is open, and each pointer is a place of its own for one result.
    let found = unsafe { GetProcessTimes(handle.as_raw_handle(), start, end, kernel, user) };
    let start = u64::from(start.dwHighDateTime) << 32 | u64::from(start.dwLowDateTime);
    (found != 0).then_some(start)
}

/// Nobody gets a number again for a long time here, so it's enough that there is one.
#[cfg(unix)]
fn start_of(process: u32) -> Option<u64> {
    use rustix::process::{Pid, test_kill_process};
    let process = Pid::from_raw(i32::try_from(process).ok()?)?;
    test_kill_process(process).is_ok().then_some(0)
}

/// Kills a process and waits until it's gone, but only if it runs this program and was started at this time. The
/// last one can only be missing if somebody has it open, so that nobody else gets its number.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn kill(process: u32, start: Option<u64>, program: &Path) -> bool {
    use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    };
    let rights = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE;
    // SAFETY: It has no pointers.
    let handle = unsafe { OpenProcess(rights, 0, process) };
    if handle.is_null() {
        return false;
    }
    // SAFETY: It's a valid handle, and nobody else closes it.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    if start.is_some() && start_of_open(&handle) != start {
        return false;
    }
    let mut name = [0_u16; 1024];
    let mut length = name.len() as u32;
    // SAFETY: The handle is open, and `length` is the length of `name`.
    let named = unsafe {
        let handle = handle.as_raw_handle();
        QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, name.as_mut_ptr(), &mut length)
    };
    let name = String::from_utf16_lossy(&name[..length as usize]);
    let is_it = Path::new(&name).file_name() == program.file_name();
    // The host of the next version has taken its path. Windows puts the deleted name there.
    let has_made_room = name.ends_with(".old") || name.contains(r"\$Extend\$Deleted\");
    if named == 0 || !(is_it || has_made_room) {
        return false;
    }
    // SAFETY: The handle is open and has these rights.
    let killed = unsafe {
        let killed = TerminateProcess(handle.as_raw_handle(), 1) != 0;
        WaitForSingleObject(handle.as_raw_handle(), 60_000);
        killed
    };
    end_what_sleeps(handle.as_handle());
    killed
}

#[cfg(unix)]
pub fn kill(process: u32, _start: Option<u64>, program: &Path) -> bool {
    use rustix::{
        io::Errno,
        process::{Pid, Signal, kill_process},
    };
    use std::{
        process::Command,
        thread,
        time::{Duration, Instant},
    };
    let program = program.file_name().unwrap_or_default().to_string_lossy();
    let runs = || {
        let mut ps = Command::new("ps");
        ps.args(["-o", "stat=", "-o", "comm=", "-p", &process.to_string()]);
        let output = ps.output().map(|ps| ps.stdout).unwrap_or_default();
        let output = String::from_utf8_lossy(&output);
        let (state, name) = output.trim().split_once(' ').unwrap_or_default();
        // Linux cuts names after 15 letters, and macOS shows the whole path.
        let name = name.trim().rsplit('/').next().unwrap_or_default();
        // One that has ended keeps its number until its parent has noticed.
        let has_ended = state.starts_with('Z');
        !has_ended && !name.is_empty() && program.starts_with(name)
    };
    let pid = i32::try_from(process).ok().and_then(Pid::from_raw);
    let Some(pid) = pid.filter(|_| runs()) else {
        return false;
    };
    // It lives on until the disk has done what it was just asked for.
    let start = Instant::now();
    if let Err(error) = kill_process(pid, Signal::KILL) {
        // It has just ended by itself.
        assert_eq!(error, Errno::SRCH);
        return false;
    }
    while runs() {
        assert!(
            start.elapsed().as_secs() < 60,
            "process {process} doesn't die"
        );
        thread::sleep(Duration::from_millis(5));
    }
    true
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// This test would kill itself.
    #[test]
    fn whoever_only_has_the_same_number_lives_on() {
        let folder = tempfile::tempdir().unwrap();
        let line = format!("{} 1\n", std::process::id());
        fs::write(folder.path().join(NUMBERS), line).unwrap();
        let program = std::env::current_exe().unwrap();
        assert_eq!(Hosts::default().kill_all(folder.path(), &program), 0);
    }
}
