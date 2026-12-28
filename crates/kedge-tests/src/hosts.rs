//! Hosts that clients have started, so that nobody holds a handle to them.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
};

/// Every host of a test writes its number into this file, inside the folder for the data, and when
/// it was started. Windows soon gives the number to another process, and that can be a host of the
/// test beside it.
const NUMBERS: &str = "hosts.txt";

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

/// The hosts that were started in a folder.
#[derive(Default)]
pub struct Hosts {
    /// So many of them are dead for sure.
    dead: usize,
}

impl Hosts {
    /// Kills all of them without a warning, like a crash or a power failure. Returns how many
    /// were still alive.
    pub fn kill_all(&mut self, folder: &Path, program: &Path) -> usize {
        let hosts = read(folder);
        let new = hosts[self.dead.min(hosts.len())..].iter();
        let alive = new.filter(|(number, start)| start_of(*number) == Some(*start));
        let killed = alive.filter(|(number, _)| kill(*number, program)).count();
        self.dead = hosts.len();
        killed
    }
}

/// The number of the one that was started last.
pub fn newest(folder: &Path) -> Option<u32> {
    read(folder).last().map(|(number, _)| *number)
}

fn read(folder: &Path) -> Vec<(u32, u64)> {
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
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    // SAFETY: It has no pointers.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: It's a valid handle, and nobody else closes it.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut times = [FILETIME::default(); 4];
    let [start, end, kernel, user] = &mut times;
    // SAFETY: The handle is open, and each pointer is a place of its own for one result.
    let found = unsafe { GetProcessTimes(handle.as_raw_handle(), start, end, kernel, user) };
    let start = u64::from(start.dwHighDateTime) << 32 | u64::from(start.dwLowDateTime);
    (found != 0).then_some(start)
}

/// Nobody gets a number again for a long time here.
#[cfg(unix)]
fn start_of(_: u32) -> Option<u64> {
    Some(0)
}

/// Kills a process and waits until it's gone, but only if it runs this program.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn kill(process: u32, program: &Path) -> bool {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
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
    unsafe {
        let killed = TerminateProcess(handle.as_raw_handle(), 1) != 0;
        WaitForSingleObject(handle.as_raw_handle(), 60_000);
        killed
    }
}

#[cfg(unix)]
pub fn kill(process: u32, program: &Path) -> bool {
    use rustix::{
        io::Errno,
        process::{Pid, Signal, kill_process},
    };
    use std::{
        process::Command,
        thread,
        time::{Duration, Instant},
    };
    let name = || {
        let mut ps = Command::new("ps");
        let ps = ps
            .args(["-o", "comm=", "-p", &process.to_string()])
            .output();
        ps.map(|ps| String::from_utf8_lossy(&ps.stdout).trim().to_owned())
            .unwrap_or_default()
    };
    let program = program.file_name().unwrap_or_default().to_string_lossy();
    // Linux cuts names after 15 letters, and macOS shows the whole path.
    let is_it = |name: &str| {
        let name = name.rsplit('/').next().unwrap_or_default();
        !name.is_empty() && !name.contains("defunct") && program.starts_with(name)
    };
    let pid = i32::try_from(process).ok().and_then(Pid::from_raw);
    let Some(pid) = pid.filter(|_| is_it(&name())) else {
        return false;
    };
    // It lives on until the disk has done what it was just asked for.
    let start = Instant::now();
    if let Err(error) = kill_process(pid, Signal::KILL) {
        // It has just ended by itself.
        assert_eq!(error, Errno::SRCH);
        return false;
    }
    while is_it(&name()) {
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
