//! What only the system can do: processes, groups of them, and the room on a disk.

use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    time::Duration,
};

use tokio::{task::spawn_blocking, time::sleep};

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

/// How often to look at a process if the system doesn't say when it ends.
const LOOK_EVERY: Duration = Duration::from_secs(1);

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
    #[cfg(test)]
    tests::note_look(process);
    system::lives(process)
}

/// Returns when a process has ended, also if somebody else has started it. That can take days, so
/// nobody looks at it in the meantime: the system says when it's time.
pub async fn end_of(process: Process) {
    until_gone(process, system::End::of(&process)).await;
}

/// `end` is an error if the system can't say it, such as Linux before 5.3.
async fn until_gone(process: Process, end: io::Result<system::End>) {
    // Only after somebody listens, so that it's the end of this process. Its number could belong to
    // another one by now.
    if is_there(process).await {
        match end {
            Ok(end) => end.wait().await,
            Err(error) => {
                tracing::warn!(
                    ?process,
                    %error,
                    "the system can't say when this process ends, so this looks once a second"
                );
            }
        }
    }
    // Some systems say it a moment too early.
    let mut pause = Duration::from_millis(5);
    while is_there(process).await {
        sleep(pause).await;
        pause = LOOK_EVERY.min(pause * 2);
    }
}

async fn is_there(process: Process) -> bool {
    let look = spawn_blocking(move || lives(&process));
    look.await.unwrap_or(true)
}

/// A program that's running.
#[derive(Clone, Debug)]
pub struct Program {
    pub process: Process,
    /// The number of the process that has started it. That one may be gone.
    pub parent: u32,
    pub path: PathBuf,
}

/// The programs of this user that come from this folder. Blocks.
pub fn programs_in(folder: &Path) -> io::Result<Vec<Program>> {
    system::programs_in(folder)
}

/// Asks a program to end. A window closes as if the user had done it.
pub fn ask_to_end(process: &Process) {
    system::ask_to_end(process);
}

/// Whether this process has a window that the user can see. Everywhere but on Windows, that's the
/// same as whether it's still there.
pub fn has_window(process: &Process) -> bool {
    system::has_window(process)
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

/// Writes the number of a version into the list of apps in the settings of Windows. If the installer
/// hasn't put the Sepulkit in this folder there, nothing happens.
#[cfg(windows)]
pub fn set_listed_version(sepulkit: &Path, number: &str) -> io::Result<()> {
    system::set_listed_version(sepulkit, number)
}

/// How many bytes this user can still write there.
pub fn free_space(folder: &Path) -> io::Result<u64> {
    system::free_space(folder)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        pin::pin,
        process::{Child, Stdio},
        sync::Mutex,
    };

    use tokio::time::timeout;

    use super::*;

    /// Each time that somebody has looked whether a process is still there.
    static LOOKS: Mutex<Vec<Process>> = Mutex::new(Vec::new());

    pub fn note_look(process: &Process) {
        LOOKS.lock().unwrap().push(*process);
    }

    pub fn looks_at(process: &Process) -> usize {
        let looks = LOOKS.lock().unwrap();
        looks.iter().filter(|it| *it == process).count()
    }

    /// A process that does nothing for a minute.
    pub fn idler() -> (Child, Process) {
        let (program, arguments): (_, &[&str]) = match cfg!(windows) {
            true => ("ping", &["-n", "60", "127.0.0.1"]),
            false => ("sleep", &["60"]),
        };
        let mut command = Command::new(program);
        hide_window(command.args(arguments).stdout(Stdio::null()));
        let child = command.spawn().unwrap();
        let process = identify(child.id()).unwrap();
        (child, process)
    }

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

        let (mut child, process) = idler();
        assert!(lives(&process));
        assert!(!wait(&process, Duration::ZERO));
        kill(&process);
        child.wait().unwrap();
        assert!(wait(&process, Duration::from_secs(5)));
        kill(&process);
    }

    #[tokio::test]
    async fn an_end_is_noticed_if_the_system_cant_say_it() {
        let (mut child, process) = idler();
        let cant = Err(io::ErrorKind::Unsupported.into());
        let mut end = pin!(until_gone(process, cant));
        let early = timeout(Duration::from_millis(100), &mut end).await;
        assert!(early.is_err(), "it's still there");
        child.kill().unwrap();
        child.wait().unwrap();
        end.await;
        // It's gone, so nobody waits for anything.
        end_of(process).await;
    }

    #[test]
    fn programs_are_found_by_their_folder() {
        let own = std::env::current_exe().unwrap();
        let own = sepulkit_link::place::without_prefix(own.canonicalize().unwrap());
        let found = programs_in(own.parent().unwrap()).unwrap();
        let it = found.iter().find(|it| it.process == this().unwrap());
        let it = it.unwrap();
        assert_eq!(it.path, own);
        assert!(it.parent != 0 && it.parent != it.process.number);
        assert_eq!(programs_in(&own.join("other")).unwrap().len(), 0);
        assert_eq!(has_window(&it.process), cfg!(unix));
    }

    #[test]
    fn a_disk_has_some_room() {
        let folder = std::env::temp_dir();
        assert!(free_space(&folder).unwrap() > 1000);
        assert!(free_space(&folder.join("there is no such folder")).is_err());
    }
}
