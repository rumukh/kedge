//! The host on this computer.

use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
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

/// If a host doesn't work, its supervisor starts another one, or one of an older version. So a
/// problem only counts if it's still there after this time.
const LONGEST_REPAIR: Duration = Duration::from_secs(5);

/// How many supervisors to try before the user hears about it.
const MOST_SUPERVISORS: usize = 3;

/// What to start if there's no host.
#[derive(Clone)]
pub enum HostProgram {
    /// A host that nobody looks after.
    Host(PathBuf),
    /// A supervisor, which starts hosts and looks after them. Called with the number of those that
    /// didn't work before, so that the next one can be another one.
    Supervisor(Arc<dyn Fn(usize) -> PathBuf + Send + Sync>),
}

impl fmt::Debug for HostProgram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Host(path) => f.debug_tuple("Host").field(path).finish(),
            Self::Supervisor(find) => f.debug_tuple("Supervisor").field(&find(0)).finish(),
        }
    }
}

impl HostProgram {
    fn find(&self, failures: usize) -> PathBuf {
        match self {
            Self::Host(path) => path.clone(),
            Self::Supervisor(find) => find(failures),
        }
    }

    pub fn is_supervisor(&self) -> bool {
        matches!(self, Self::Supervisor(_))
    }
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
    let mut failures = 0;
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
                // A virus scanner may want to look at it first.
                let start = move || {
                    let path = program.find(failures);
                    start_host(&path, &place).map_err(|error| {
                        let path = path.display();
                        format!("Can't start the Kedge host, {path}: {error}.")
                    })
                };
                let started = spawn_blocking(start).await;
                starting = match started.unwrap_or_else(|error| Err(error.to_string())) {
                    Ok(started) => Some(started),
                    Err(_) if may_try_again(host, &mut failures) => None,
                    Err(problem) => return Err(Problem::clear(problem)),
                };
            }
            (Some(child), _) => match child.try_wait() {
                Ok(Some(status)) if status.code() == Some(IN_USE) => {
                    // Another client was faster. Its host will answer soon.
                    starting = None;
                    taken = Some(Instant::now());
                }
                Ok(Some(_)) if may_try_again(host, &mut failures) => starting = None,
                Ok(Some(status)) => {
                    return Err(match start_problem(place) {
                        Some(problem) => problem,
                        // It didn't get as far as saying why. Maybe it was killed.
                        None => Problem::unclear(did_not_start(&status.to_string())),
                    });
                }
                _ => {}
            },
            _ => {}
        }
        let is_looked_after = host.is_some_and(HostProgram::is_supervisor);
        if is_looked_after
            && start.elapsed() > LONGEST_REPAIR
            && let Some(problem) = start_problem(place)
        {
            return Err(problem);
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

fn may_try_again(host: Option<&HostProgram>, failures: &mut usize) -> bool {
    *failures += 1;
    host.is_some_and(HostProgram::is_supervisor) && *failures < MOST_SUPERVISORS
}

/// Why the last host didn't start, if it could say so.
fn start_problem(place: &Place) -> Option<Problem> {
    let reason = fs::read_to_string(place.logs().join(START_PROBLEM)).ok()?;
    Some(Problem::clear(did_not_start(&reason)))
}

fn did_not_start(reason: &str) -> String {
    format!("The Kedge host didn't start: {}", reason.trim())
}

/// Starts a host or its supervisor so that it outlives this program. It opens no window, and it
/// keeps nothing of this program open: a script that reads our output would otherwise wait until the
/// host ends.
///
/// Better keep the result for as long as it's running. On Unix, a program that nobody waits for
/// stays in the list of processes when it has ended.
pub fn start_host(program: &Path, place: &Place) -> io::Result<Child> {
    let _ = fs::remove_file(place.logs().join(START_PROBLEM));
    let command = || {
        let mut command = Command::new(program);
        command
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
