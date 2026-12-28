//! Hosts that clients have started, so that nobody holds a handle to them.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
};

/// Every host of a test writes its number into this file, inside the folder for the data.
const NUMBERS: &str = "hosts.txt";

pub fn write_down(folder: &Path) -> io::Result<()> {
    let mut options = OpenOptions::new();
    let mut file = options
        .create(true)
        .append(true)
        .open(folder.join(NUMBERS))?;
    file.write_all(format!("{}\n", std::process::id()).as_bytes())
}

/// The hosts that were started in a folder.
#[derive(Default)]
pub struct Hosts {
    /// So many of them are dead for sure. Their numbers may belong to others by now.
    dead: usize,
}

impl Hosts {
    /// Kills all of them without a warning, like a crash or a power failure. Returns how many
    /// were still alive.
    pub fn kill_all(&mut self, folder: &Path, program: &Path) -> usize {
        let numbers = fs::read_to_string(folder.join(NUMBERS)).unwrap_or_default();
        let numbers: Vec<u32> = numbers.lines().filter_map(|it| it.parse().ok()).collect();
        let new = &numbers[self.dead.min(numbers.len())..];
        let killed = new.iter().filter(|number| kill(**number, program)).count();
        self.dead = numbers.len();
        killed
    }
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
    if named == 0 || !is_it {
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
