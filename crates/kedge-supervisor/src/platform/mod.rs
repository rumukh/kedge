//! What only the system can do: processes, groups of them, and the room on a disk.

use std::{
    io,
    path::Path,
    process::{Command, ExitCode},
    time::Duration,
};

use crate::state::Process;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as system;
#[cfg(windows)]
use windows as system;

pub use system::Groups;

/// The process that calls this.
pub fn this() -> io::Result<Process> {
    identify(std::process::id())
}

/// Finds out when a process was started. Only call it while the process is there for sure.
pub fn identify(number: u32) -> io::Result<Process> {
    system::identify(number)
}

/// Whether this process is still there.
pub fn lives(process: &Process) -> bool {
    system::lives(process)
}

/// Ends it at once, wherever it is. Does nothing if it's gone already.
pub fn kill(process: &Process) {
    system::kill(process);
}

/// Waits for the end of a process. Returns false if that takes too long. Blocks.
pub fn wait(process: &Process, patience: Duration) -> bool {
    let start = std::time::Instant::now();
    while lives(process) {
        if start.elapsed() > patience {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

/// Makes Windows report errors to the program, and not to somebody who has to click them away.
/// Without this, starting a file that isn't a program never returns. Other processes get this
/// setting from the one that starts them.
pub fn no_error_dialogs() {
    #[cfg(windows)]
    windows::no_error_dialogs();
}

/// Runs a program in the place of this one: it has the same terminal and the same arguments, and
/// its exit code counts. Only fails if it doesn't start.
pub fn become_program(command: &mut Command) -> io::Result<ExitCode> {
    #[cfg(unix)]
    return Err(std::os::unix::process::CommandExt::exec(command));
    #[cfg(windows)]
    {
        // The program decides what Ctrl+C means.
        windows::ignore_ctrl_c();
        let mut child = command.spawn()?;
        // Whoever kills this one, such as a script with a time limit, doesn't know the other.
        let _tie = windows::tie(&child);
        let status = child.wait()?;
        // Windows has larger numbers, for crashes. The program that asks should see that it's one.
        let code = status.code().unwrap_or(1);
        Ok(u8::try_from(code).map_or(ExitCode::FAILURE, ExitCode::from))
    }
}

/// Keeps Windows from opening a terminal for a program that only works in the background.
pub fn hide_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    let _ = command;
}

/// How many bytes this user can still write there.
pub fn free_space(folder: &Path) -> io::Result<u64> {
    system::free_space(folder)
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;

    use super::*;

    #[test]
    fn a_process_is_recognised_until_it_has_ended() {
        let own = this().unwrap();
        assert!(lives(&own));
        assert_eq!(identify(own.number).unwrap(), own);
        let other = Process {
            started: own.started ^ 1,
            ..own
        };
        assert!(!lives(&other), "the number belongs to another one now");
        // Nothing happens to us.
        kill(&other);

        let mut sleep = match cfg!(windows) {
            true => Command::new("ping"),
            false => Command::new("sleep"),
        };
        let arguments: &[&str] = match cfg!(windows) {
            true => &["-n", "60", "127.0.0.1"],
            false => &["60"],
        };
        sleep.args(arguments).stdout(Stdio::null());
        let mut child = sleep.spawn().unwrap();
        let process = identify(child.id()).unwrap();
        assert!(lives(&process));
        assert!(!wait(&process, Duration::ZERO));
        kill(&process);
        child.wait().unwrap();
        assert!(wait(&process, Duration::from_secs(5)));
        kill(&process);
    }

    #[test]
    fn a_disk_has_some_room() {
        let folder = std::env::temp_dir();
        assert!(free_space(&folder).unwrap() > 1000);
        assert!(free_space(&folder.join("there is no such folder")).is_err());
    }
}
