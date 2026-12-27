//! Finds out whether a new version is fit, before anything depends on it.
//!
//! Its host is tried separately, because it stays when it works.

use std::{
    process::{ExitCode, Stdio},
    time::Duration,
};

use tokio::{process::Command, task::spawn_blocking, time::timeout};

use crate::{
    platform,
    state::Version,
    version::{Versions, program},
};

/// Tells a program of Kedge to find out whether it can start, and to end with 0 if so.
pub const CHECK: &str = "--check";

/// A new program can take a while if a virus scanner wants to look at it first.
const LONGEST_CHECK: Duration = Duration::from_secs(60);

/// How much of what a program says is shown to the user, in bytes.
const LONGEST_WORDS: usize = 1000;

pub async fn version(versions: &Versions, version: &Version) -> Result<(), String> {
    let whole = {
        let (versions, version) = (versions.clone(), version.clone());
        spawn_blocking(move || versions.check(&version)).await
    };
    whole.unwrap_or_else(|error| Err(error.to_string()))?;
    let checks = [
        (program::SUPERVISOR, CHECK),
        (program::CLI, "--version"),
        (program::DESKTOP, CHECK),
    ];
    for (program, argument) in checks {
        let path = versions.program(version, program);
        // A server doesn't need a window. Everything else was looked for before.
        if !path.is_file() {
            continue;
        }
        let mut command = Command::new(&path);
        command
            .arg(argument)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let output = timeout(LONGEST_CHECK, command.output()).await;
        let output = output.map_err(|_| format!("`{program} {argument}` takes too long."))?;
        let output = output.map_err(|error| format!("`{program}` doesn't start: {error}."))?;
        if !output.status.success() {
            let words = [output.stderr, output.stdout].concat();
            let words = String::from_utf8_lossy(&words[..words.len().min(LONGEST_WORDS)]);
            let status = output.status;
            return Err(format!(
                "`{program} {argument}` ended with {status}. {}",
                words.trim()
            ));
        }
    }
    Ok(())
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
