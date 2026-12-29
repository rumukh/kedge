//! Finds out whether a new version is fit, before anything depends on it.
//!
//! Its host is tried separately, because it stays when it works.

use std::{
    io,
    path::Path,
    process::{ExitCode, Stdio},
    time::Duration,
};

use tokio::{process::Command, task::spawn_blocking, time::timeout};

use crate::{
    files::retry,
    platform,
    state::Version,
    version::{Versions, program},
};

/// Tells a program of Sepulkit to find out whether it can start, and to end with 0 if so.
pub const CHECK: &str = "--check";

/// A new program can take a while if a virus scanner wants to look at it first.
const LONGEST_CHECK: Duration = Duration::from_secs(60);

/// How much of what a program says is shown to the user, in bytes.
const LONGEST_WORDS: usize = 1000;

/// `current` is the version that counts, and it works.
pub async fn version(
    versions: &Versions,
    version: &Version,
    current: Option<&Version>,
) -> Result<(), String> {
    let whole = {
        let (versions, version) = (versions.clone(), version.clone());
        spawn_blocking(move || versions.check(&version)).await
    };
    whole.unwrap_or_else(|error| Err(error.to_string()))?;
    let checks = [
        (program::SUPERVISOR, Some(CHECK)),
        (program::CLI, Some("--version")),
        (program::DESKTOP, Some(CHECK)),
        // These two do what they read, and here that's nothing.
        (program::ENGINE, None),
        (program::BUILDER, None),
    ];
    for (program, argument) in checks {
        let path = versions.program(version, program);
        // A server doesn't need a window, for example. What nobody can do without was looked for
        // before.
        if !path.is_file() {
            continue;
        }
        let Err(problem) = try_to_start(&path, argument).await else {
            continue;
        };
        let current = current.map(|current| versions.program(current, program));
        if let Some(current) = current.filter(|it| program == program::DESKTOP && it.is_file())
            && try_to_start(&current, argument).await.is_err()
        {
            // Nobody can open a window here at the moment, so that says nothing about the version.
            tracing::warn!("the window can't be tried: {problem}");
            continue;
        }
        return Err(problem);
    }
    Ok(())
}

/// The error is for the user.
async fn try_to_start(path: &Path, argument: Option<&str>) -> Result<(), String> {
    let program = path.file_stem().unwrap_or_default().to_string_lossy();
    let program = [&*program].into_iter().chain(argument);
    let program = program.collect::<Vec<_>>().join(" ");
    let mut command = Command::new(path);
    command
        .args(argument)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let run = async {
        // If it only can't start at the moment, that says nothing about the version.
        let child = spawn_blocking(move || retry(|| command.spawn())).await;
        child.map_err(io::Error::other)??.wait_with_output().await
    };
    let output = timeout(LONGEST_CHECK, run).await;
    let output = output.map_err(|_| format!("`{program}` takes too long."))?;
    let output = output.map_err(|error| format!("`{program}` doesn't start: {error}."))?;
    if output.status.success() {
        return Ok(());
    }
    let words = [output.stderr, output.stdout].concat();
    let words = String::from_utf8_lossy(&words[..words.len().min(LONGEST_WORDS)]);
    let status = output.status;
    Err(format!("`{program}` ended with {status}. {}", words.trim()))
}

/// For [`CHECK`]: tries what a supervisor needs from the system.
pub fn own() -> ExitCode {
    let mut runtime = tokio::runtime::Builder::new_multi_thread();
    let runtime = runtime.worker_threads(1).enable_all().build();
    let problem = match (runtime, platform::this()) {
        (Ok(_), Ok(_)) => return ExitCode::SUCCESS,
        (Err(error), _) | (_, Err(error)) => error,
    };
    eprintln!("{problem}");
    ExitCode::FAILURE
}
