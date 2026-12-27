//! The host on this computer.

use std::{
    ffi::OsString,
    fs, io,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use tokio::{process::Child, task::spawn_blocking, time::sleep};

use super::{IN_USE, Problem, START_PROBLEM};
use crate::{
    pipe::{self, Stream},
    place::Place,
};

/// A host starts within a second, but a virus scanner can take much longer with a new program.
const LONGEST_START: Duration = Duration::from_secs(60);

/// A service that starts hosts may have to wait for the user's shell first.
const LONGEST_SERVICE: Duration = Duration::from_secs(30);

/// If another host is using the folder, it lets clients in within this time. If not, it's about to
/// end, or somebody has killed it.
const LONGEST_ENTRY: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub struct HostProgram {
    pub path: PathBuf,
    pub arguments: Vec<OsString>,
}

/// Connects to the host, and starts one if necessary. Then its process is returned as well, unless
/// it has already ended.
pub async fn reach(
    place: &Place,
    host: Option<&HostProgram>,
) -> Result<(Stream, Option<Child>), Problem> {
    let pipe = &place.pipe;
    let start = Instant::now();
    let mut pause = Duration::from_millis(1);
    let mut starting: Option<Child> = None;
    // Since when the folder belongs to a host that somebody else has started.
    let mut taken: Option<Instant> = None;
    loop {
        match pipe::connect(pipe).await {
            Ok(stream) => return Ok((stream, starting)),
            Err(error) if is_nobody_there(&error) => {}
            Err(error) => {
                let problem = format!("Can't connect to the Kedge host: {error}.");
                return Err(Problem::unclear(problem));
            }
        }
        match (&mut starting, host) {
            (_, None) => return Err(Problem::clear("No Kedge host is running.")),
            // Its hosts know what the user's shell knows, and it looks after them.
            (None, Some(_)) if start.elapsed() < LONGEST_SERVICE && place.has_service() => {}
            (None, Some(program)) if taken.is_none_or(|since| since.elapsed() > LONGEST_ENTRY) => {
                place.check().map_err(Problem::clear)?;
                let (program, place) = (program.clone(), place.clone());
                let path = program.path.clone();
                // A virus scanner may want to look at it first.
                let started = spawn_blocking(move || start_host(&program, &place)).await;
                let started = started.unwrap_or_else(|error| Err(io::Error::other(error)));
                starting = Some(started.map_err(|error| {
                    let path = path.display();
                    Problem::clear(format!("Can't start the Kedge host, {path}: {error}."))
                })?);
            }
            (Some(host), _) => match host.try_wait() {
                Ok(Some(status)) if status.code() == Some(IN_USE) => {
                    // Another client was faster. Its host will answer soon.
                    starting = None;
                    taken = Some(Instant::now());
                }
                Ok(Some(status)) => {
                    let reason = place.logs().join(START_PROBLEM);
                    let problem =
                        |reason: &str| format!("The Kedge host didn't start: {}", reason.trim());
                    return Err(match fs::read_to_string(reason) {
                        Ok(reason) => Problem::clear(problem(&reason)),
                        // It didn't get as far as saying why. Maybe it was killed.
                        Err(_) => Problem::unclear(problem(&status.to_string())),
                    });
                }
                _ => {}
            },
            _ => {}
        }
        if start.elapsed() > LONGEST_START {
            let problem = "The Kedge host was started, but it doesn't answer.";
            return Err(Problem::clear(problem));
        }
        sleep(pause).await;
        pause = (pause * 2).min(Duration::from_millis(20));
    }
}

fn is_nobody_there(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

/// Starts a host that outlives this program. It opens no window, and it keeps nothing of this
/// program open: a script that reads our output would otherwise wait until the host ends.
fn start_host(program: &HostProgram, place: &Place) -> io::Result<Child> {
    let _ = fs::remove_file(place.logs().join(START_PROBLEM));
    let command = || {
        let mut command = Command::new(&program.path);
        command
            .args(&program.arguments)
            .env("KEDGE_FOLDER", &place.folder)
            .env("KEDGE_PIPE", &place.pipe)
            .current_dir(&place.folder)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    };

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let start = |flags| {
            let mut command = command();
            command.creation_flags(flags).inherit_handles(false);
            tokio::process::Command::from(command).spawn()
        };
        // Some terminals end everything in their job when they close. Not all of them let go.
        start(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| start(CREATE_NO_WINDOW))
    }
    #[cfg(unix)]
    {
        // The host leaves our terminal by itself. It couldn't if it had its own group already.
        // Tokio notices when it ends, so that nothing of it stays behind.
        tokio::process::Command::from(command()).spawn()
    }
}
