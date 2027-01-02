//! How one supervisor follows another one.
//!
//! The new one prepares everything, and then asks the old one to let go. The old one watches it for
//! a while, and goes on by itself if the new one doesn't work.

use std::{
    fs::File,
    io,
    process::Stdio,
    time::{Duration, Instant},
};

use sepulkit_link::place::Place;
use tokio::{
    process::Command,
    task::spawn_blocking,
    time::{sleep, timeout},
};

use super::Problem;
use crate::{
    client,
    message::{BY_HOST, ToClient, ToSupervisor},
    platform,
    state::{self, Process, Version},
    version::Versions,
};

/// Tells a supervisor to take over from the one that's running.
pub const SUCCESSOR: &str = "--successor";

/// How long a supervisor may take to answer. If it takes longer, it's stuck.
const PATIENCE: Duration = Duration::from_secs(5);

/// How long the last one may take to let go.
const LONGEST_EXIT: Duration = Duration::from_secs(20);

/// How long everything may take to end. Hosts are killed before that, and systemd waits a little
/// longer.
const LONGEST_END: Duration = Duration::from_secs(45);

/// How long a new one may take until it answers.
const LONGEST_START: Duration = Duration::from_secs(30);

/// A supervisor looks after everything at least once a second. If it hasn't done so for this long,
/// it isn't well, and after the longer time, it's stuck. A disk can keep it waiting for a while.
const LONGEST_ROUND: Duration = Duration::from_secs(5);
const STUCK_AFTER: Duration = Duration::from_secs(30);

/// Returns the lock that only one supervisor can have. If there's one already, it has to let go if
/// `must_ask`, or if it's stuck.
///
/// Whoever removes Sepulkit has this lock, too, and ends everybody who waits for it in Sepulkit's folder. But one from
/// another folder, such as the one of a release, mustn't bring Sepulkit back after that.
pub async fn enter(place: &Place, own: &Version, must_ask: bool) -> Result<File, Problem> {
    let start = Instant::now();
    let (mut has_waited, mut stuck_since) = (false, None);
    loop {
        let has_let_go = must_ask && ask_to_leave(place, own).await;
        let lock = place.become_service().map_err(|error| {
            let folder = place.folder.display();
            Problem::Other(format!("Can't write to {folder}: {error}."))
        })?;
        if let Some(lock) = lock {
            let is_removed = has_waited && !Versions::of(&place.folder).state().exists();
            return match is_removed {
                true => Err(Problem::Other("Somebody has just removed Sepulkit.".into())),
                false => Ok(lock),
            };
        }
        has_waited = true;
        if !has_let_go {
            match client::ask(&place.pipe, &ToSupervisor::Status, PATIENCE).await {
                // If the computer was asleep, it only needs a moment.
                Ok(status) if age(&status) > STUCK_AFTER => {
                    let since: &mut Instant = stuck_since.get_or_insert_with(Instant::now);
                    if since.elapsed() > LONGEST_ROUND {
                        end_stuck(place).await;
                    }
                }
                Ok(_) if !must_ask => return Err(Problem::InUse),
                Err(error) if error.kind() == io::ErrorKind::TimedOut => end_stuck(place).await,
                _ => {}
            }
        }
        if start.elapsed() > LONGEST_EXIT {
            return Err(Problem::InUse);
        }
        sleep(Duration::from_millis(50)).await;
    }
}

/// How long ago a supervisor has looked after everything.
fn age(status: &ToClient) -> Duration {
    match status {
        ToClient::Status { age, .. } => Duration::from_millis(*age),
        _ => Duration::ZERO,
    }
}

/// Returns whether the last one has let go.
async fn ask_to_leave(place: &Place, own: &Version) -> bool {
    let Ok(process) = platform::this() else {
        return false;
    };
    let question = ToSupervisor::Successor {
        process,
        version: own.clone(),
    };
    let answer = client::ask(&place.pipe, &question, PATIENCE).await;
    matches!(answer, Ok(ToClient::Accepted))
}

/// Nobody can do anything while a stuck supervisor has the lock.
pub(crate) async fn end_stuck(place: &Place) {
    if let Some(process) = last_process(place).await {
        tracing::warn!(?process, "a stuck supervisor has to go");
        platform::kill(&process);
    }
}

/// The last supervisor that has written the state, unless it has ended in an orderly way.
pub(super) async fn last_process(place: &Place) -> Option<Process> {
    let path = Versions::of(&place.folder).state();
    let state = spawn_blocking(move || state::read(&path)).await;
    state.ok()?.ok()??.process
}

/// Whether the last supervisor has ended in an orderly way, and everything with it. `false` if nobody can tell.
pub(super) async fn has_ended_all(place: &Place) -> bool {
    let path = Versions::of(&place.folder).state();
    let state = spawn_blocking(move || state::read(&path)).await;
    let has_nobody = matches!(state, Ok(Ok(Some(state))) if state.process.is_none());
    has_nobody && is_unused(place).await
}

/// Starts the supervisor of another version. When that one is ready, it ends this one. So this only
/// returns if something has gone wrong.
pub async fn start(place: Place, mut command: std::process::Command) -> Result<(), String> {
    command
        .arg(SUCCESSOR)
        .env_remove(BY_HOST)
        .env("SEPULKIT_FOLDER", &place.folder)
        .env("SEPULKIT_PIPE", &place.pipe)
        .current_dir(&place.folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let started = spawn_blocking(move || Command::from(command).spawn()).await;
    let started = started.map_err(|error| error.to_string())?;
    let mut child = started.map_err(|error| error.to_string())?;
    match timeout(LONGEST_START, child.wait()).await {
        Ok(Ok(status)) => Err(format!("it has ended with {status}")),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => {
            let _ = child.start_kill();
            Err("it doesn't get ready".into())
        }
    }
}

/// The same for a service. `detach` prints the number of the successor, which isn't our child then,
/// see [`super::service::detach`].
#[cfg(unix)]
pub async fn start_detached(place: Place, detach: std::process::Command) -> Result<(), String> {
    let mut detach = Command::from(detach);
    detach
        .env("SEPULKIT_FOLDER", &place.folder)
        .env("SEPULKIT_PIPE", &place.pipe)
        .current_dir(&place.folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // It goes into the system's log, and so does what the successor says.
        .stderr(Stdio::inherit());
    let detach = detach.spawn().map_err(|error| error.to_string())?;
    let output = timeout(LONGEST_START, detach.wait_with_output()).await;
    let output = output.map_err(|_| "it doesn't start")?;
    let output = output.map_err(|error| error.to_string())?;
    let number = String::from_utf8_lossy(&output.stdout).trim().parse();
    let number = number.map_err(|_| format!("it has ended with {}", output.status))?;
    let Ok(process) = platform::identify(number) else {
        return Err("it has ended at once".into());
    };
    let start = Instant::now();
    while platform::lives(&process) {
        if start.elapsed() > LONGEST_START {
            platform::kill(&process);
            return Err("it doesn't get ready".into());
        }
        sleep(Duration::from_millis(100)).await;
    }
    Err("it has ended".into())
}

/// Watches the one that has taken over. Returns whether this one can go.
pub async fn watch(place: &Place, process: &Process, guard: Duration) -> bool {
    let start = Instant::now();
    let mut works_since = None;
    loop {
        sleep(Duration::from_millis(100)).await;
        if !platform::lives(process) {
            // If it isn't in the state any more, it has ended in an orderly way, or there's yet
            // another one.
            return last_process(place).await != Some(*process);
        }
        let answer = client::ask(&place.pipe, &ToSupervisor::Status, PATIENCE).await;
        let works = answer.is_ok_and(|status| {
            let is_it = |it: &ToClient| {
                matches!(it, ToClient::Status { supervisor, .. } if supervisor == process)
            };
            is_it(&status) && age(&status) < LONGEST_ROUND
        });
        if works {
            let since = works_since.get_or_insert_with(Instant::now);
            if since.elapsed() > guard {
                return true;
            }
            continue;
        }
        works_since = None;
        if start.elapsed() > LONGEST_START {
            platform::kill(process);
            let process = *process;
            let _ = spawn_blocking(move || platform::wait(&process, PATIENCE)).await;
            return false;
        }
    }
}

/// Ends everything that another supervisor does, and that one, too.
pub async fn stop(place: &Place, process: &Process) {
    let start = Instant::now();
    while platform::lives(process) && start.elapsed() < LONGEST_END {
        // It may just be about to take over, so maybe it doesn't hear the first one.
        let _ = client::ask(&place.pipe, &ToSupervisor::Stop, PATIENCE).await;
        sleep(Duration::from_millis(200)).await;
    }
    platform::kill(process);
}

/// Whether no host uses the folder.
pub async fn is_unused(place: &Place) -> bool {
    let place = place.clone();
    let look = move || place.wait_until_unused(Duration::ZERO).unwrap_or(false);
    spawn_blocking(look).await.unwrap_or(false)
}
