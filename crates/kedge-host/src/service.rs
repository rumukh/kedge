//! Runs the host as a service, on a computer that nobody has to log in to.
//!
//! Whatever starts programs with the computer knows nothing of what the user has set for their
//! shell, for example where their programs are. So this asks the shell once, and then starts the
//! real host with the answer. When the host ends, it starts the next one. That only takes a moment,
//! because the shell doesn't have to be asked again.

use std::{
    env,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Write},
    os::unix::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{ExitCode, Stdio},
    time::{Duration, Instant},
};

use kedge_link::{AGENT_MARK, client::IN_USE, place::Place};
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use tokio::{
    process::Command,
    runtime::Builder,
    signal::unix::{SignalKind, signal},
    time::{sleep, timeout},
};
use uuid::Uuid;

/// Tells this program to print its environment, see [`print_environment`].
pub const PRINT_ENVIRONMENT: &str = "--print-environment";

/// How long a shell may take to start. Right after the start of the computer, everything is slow.
const LONGEST_SHELL: Duration = Duration::from_secs(20);

/// A host that has lived this long was fine.
const LONG_LIFE: Duration = Duration::from_secs(60);

/// How long to wait before starting a host again that has crashed. It doubles each time.
const FIRST_PAUSE: Duration = Duration::from_millis(50);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// How often to look whether another host has ended.
const ROUND: Duration = Duration::from_secs(1);

/// What only describes the shell itself or the service. The next program would misunderstand it.
const NOT_FOR_OTHERS: [&str; 17] = [
    "_",
    "PWD",
    "OLDPWD",
    "SHLVL",
    "TERM",
    "INVOCATION_ID",
    "JOURNAL_STREAM",
    "LISTEN_FDNAMES",
    "LISTEN_FDS",
    "LISTEN_PID",
    "MAINPID",
    "MANAGERPID",
    "MANAGERPIDFDID",
    "NOTIFY_SOCKET",
    "SYSTEMD_EXEC_PID",
    "WATCHDOG_PID",
    "WATCHDOG_USEC",
];

type Variables = Vec<(OsString, OsString)>;

pub fn run() -> ExitCode {
    let prepared = || -> Result<_, String> {
        // Later, somebody may have put a newer one there.
        let program = env::current_exe().map_err(|error| error.to_string())?;
        let place = Place::from_env().map_err(|error| error.to_string())?;
        place.check()?;
        let runtime = Builder::new_current_thread().enable_all().build();
        Ok((program, place, runtime.map_err(|error| error.to_string())?))
    };
    match prepared() {
        Ok((program, place, runtime)) => {
            let ended = runtime.block_on(supervise(&program, place));
            ended.map_or_else(
                |problem| {
                    say(&problem);
                    ExitCode::FAILURE
                },
                |()| ExitCode::SUCCESS,
            )
        }
        Err(problem) => {
            say(&problem);
            ExitCode::FAILURE
        }
    }
}

/// Goes into the system's log.
fn say(text: &str) {
    let _ = writeln!(io::stderr(), "{text}");
}

/// Returns when the system wants this to end. The error is for the log.
async fn supervise(program: &Path, mut place: Place) -> Result<(), String> {
    let signals = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    );
    let (Ok(mut terminate), Ok(mut interrupt)) = signals else {
        return Err("Can't wait for the end of the service.".into());
    };
    let mut wanted_by_system = async || {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    };
    // From here on, clients leave it to this one to start hosts.
    let mut service = become_service(&place)?;
    let variables = tokio::select! {
        variables = variables(program) => variables,
        () = wanted_by_system() => return Ok(()),
    };
    // The shell may say something else about where the user keeps their data. Then that's where the
    // host will be, and where clients look for it.
    let get = |wanted: &str| {
        let mut variables = variables.iter();
        let found = variables.find(|(name, _)| name == wanted);
        found.map(|(_, value)| value.clone())
    };
    let real = Place::from_variables(get).map_err(|error| error.to_string())?;
    // With another pipe in the same folder, it's still the same service.
    if real.folder != place.folder {
        real.check()?;
        service = become_service(&real)?;
    }
    place = real;
    let mut pause = Duration::ZERO;
    loop {
        let start = Instant::now();
        let mut host = Command::new(program);
        host.env_clear().envs(variables.iter().cloned());
        host.stdin(Stdio::null());
        let cant_start = |error| format!("Can't start {}: {error}.", program.display());
        let mut host = host.spawn().map_err(cant_start)?;
        let end = tokio::select! {
            end = host.wait() => end,
            () = wanted_by_system() => {
                end_politely(host.id());
                let _ = host.wait().await;
                return Ok(());
            }
        };
        let code = end.as_ref().ok().and_then(|end| end.code());
        let rest = async {
            if code == Some(IN_USE) {
                say("Another host is running. This one waits until it ends.");
                wait_until_unused(&place).await;
                return;
            }
            match end {
                Ok(end) => say(&format!(
                    "The host has crashed: {end}. The next one starts."
                )),
                Err(error) => say(&format!("Nobody knows how the host has ended: {error}.")),
            }
            pause = match start.elapsed() > LONG_LIFE {
                true => FIRST_PAUSE,
                false => (pause * 2).clamp(FIRST_PAUSE, LONGEST_PAUSE),
            };
            sleep(pause).await;
        };
        if code == Some(0) {
            // Somebody has wanted this, maybe because of a new version or other settings of the
            // shell. So everything starts anew, including this program.
            let error = std::process::Command::new(program).arg("--service").exec();
            drop(service);
            return Err(cant_start(error));
        }
        tokio::select! {
            () = rest => {}
            () = wanted_by_system() => return Ok(()),
        }
    }
}

/// It counts for as long as the file is open.
fn become_service(place: &Place) -> Result<File, String> {
    let folder = place.folder.display();
    let service = place.become_service();
    let service = service.map_err(|error| format!("Can't write to {folder}: {error}."))?;
    service.ok_or_else(|| format!("There's a service for {folder} already."))
}

fn end_politely(process: Option<u32>) {
    let process = process.and_then(|it| i32::try_from(it).ok());
    if let Some(process) = process.and_then(Pid::from_raw) {
        let _ = kill_process(process, Signal::TERM);
    }
}

async fn wait_until_unused(place: &Place) {
    loop {
        let place = place.clone();
        let is_unused = move || place.wait_until_unused(Duration::ZERO).unwrap_or(false);
        if tokio::task::spawn_blocking(is_unused)
            .await
            .unwrap_or(false)
        {
            return;
        }
        sleep(ROUND).await;
    }
}

/// The variables for the host.
async fn variables(program: &Path) -> Variables {
    let own = env::vars_os().collect();
    match ask_shell(program).await {
        Ok(shell) => {
            say("The host gets the environment of the user's shell.");
            combine(shell, own)
        }
        Err(problem) => {
            say(&format!(
                "Can't get the environment of the user's shell, so agents may not find all \
                 programs. {problem}"
            ));
            combine(own, Vec::new())
        }
    }
}

/// Where Kedge's folder is depends on the service, and everything else on the shell.
fn combine(shell: Variables, own: Variables) -> Variables {
    let is_ours = |name: &OsStr| name.as_bytes().starts_with(b"KEDGE_") && name != AGENT_MARK;
    let own: Variables = own.into_iter().filter(|(name, _)| is_ours(name)).collect();
    let is_fine = |(name, _): &(OsString, OsString)| {
        let is_own = own.iter().any(|(own, _)| own == name);
        !is_own && name != AGENT_MARK && !NOT_FOR_OTHERS.iter().any(|it| name == it)
    };
    let mut all: Variables = shell.into_iter().filter(is_fine).collect();
    all.extend(own);
    all
}

/// Starts the user's shell like a terminal would, and asks for its environment. The files that it
/// reads then can print something, and they can also wait for ever.
async fn ask_shell(program: &Path) -> Result<Variables, String> {
    let shell = env::var_os("SHELL").filter(|shell| !shell.is_empty());
    let shell = PathBuf::from(shell.unwrap_or_else(|| "/bin/sh".into()));
    let name = shell.display();
    let program = program.to_str().filter(|program| !program.contains('\''));
    let program = program.ok_or("The shell can't start this program because of its name.")?;
    let mark = Uuid::new_v4().simple().to_string();

    let mut command = Command::new(&shell);
    command.args(["-i", "-l", "-c"]);
    command.arg(format!("'{program}' {PRINT_ENVIRONMENT} {mark}"));
    command.stdin(Stdio::null()).stderr(Stdio::null());
    command.stdout(Stdio::piped()).process_group(0);
    let shell = command.spawn();
    let shell = shell.map_err(|error| format!("{name} doesn't start: {error}."))?;
    // It leads the group of everything that it starts.
    let group = shell.id().and_then(|id| i32::try_from(id).ok());
    let output = timeout(LONGEST_SHELL, shell.wait_with_output()).await;
    if let Some(group) = group.and_then(Pid::from_raw) {
        let _ = kill_process_group(group, Signal::KILL);
    }
    let output = output.map_err(|_| format!("{name} doesn't come to an end."))?;
    let output = output.map_err(|error| format!("Can't read what {name} says: {error}."))?;
    let variables = read_environment(&output.stdout, &mark);
    variables.ok_or_else(|| {
        format!(
            "{name} doesn't say it. It has ended with {}.",
            output.status
        )
    })
}

/// For [`read_environment`]. Whatever comes before or after the marks isn't from us.
pub fn print_environment(mark: &str) -> io::Result<()> {
    let mut text = mark.as_bytes().to_vec();
    for (name, value) in env::vars_os() {
        text.extend([name.as_bytes(), b"=", value.as_bytes(), b"\0"].concat());
    }
    text.extend(mark.as_bytes());
    let mut out = io::stdout().lock();
    out.write_all(&text)?;
    out.flush()
}

fn read_environment(text: &[u8], mark: &str) -> Option<Variables> {
    let mark = mark.as_bytes();
    let find = |text: &[u8]| text.windows(mark.len()).position(|part| part == mark);
    let start = find(text)? + mark.len();
    let text = &text[start..];
    let text = &text[..find(text)?];
    let pairs = text.split(|byte| *byte == 0).filter_map(|pair| {
        let equals = pair.iter().position(|byte| *byte == b'=')?;
        let part = |bytes: &[u8]| OsStr::from_bytes(bytes).to_owned();
        Some((part(&pair[..equals]), part(&pair[equals + 1..])))
    });
    Some(pairs.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variables(pairs: &[(&str, &str)]) -> Variables {
        let pairs = pairs.iter();
        let mut pairs: Variables = pairs.map(|(a, b)| (a.into(), b.into())).collect();
        pairs.sort();
        pairs
    }

    #[test]
    fn whatever_a_shell_prints_doesnt_matter() {
        let text = b"Welcome! A=1\nmarkPATH=/a:/b\0TWO=1\n2=3\0EMPTY=\0markBye\0B=2\0";
        let expected = variables(&[("PATH", "/a:/b"), ("TWO", "1\n2=3"), ("EMPTY", "")]);
        let mut found = read_environment(text, "mark").unwrap();
        found.sort();
        assert_eq!(found, expected);
        assert_eq!(read_environment(b"Welcome!", "mark"), None);
        assert_eq!(read_environment(b"markA=1\0", "mark"), None, "it's not all");
    }

    #[test]
    fn the_shell_decides_except_for_the_folder() {
        let shell = variables(&[
            ("PATH", "/home/me/bin:/bin"),
            ("SHLVL", "1"),
            ("PWD", "/"),
            ("INVOCATION_ID", "x"),
            ("KEDGE_FOLDER", "/shell"),
            ("KEDGE_LOG", "debug"),
            (AGENT_MARK, "1"),
        ]);
        let own = variables(&[
            ("PATH", "/bin"),
            ("KEDGE_FOLDER", "/own"),
            (AGENT_MARK, "1"),
        ]);
        let mut combined = combine(shell, own);
        combined.sort();
        let expected = variables(&[
            ("PATH", "/home/me/bin:/bin"),
            ("KEDGE_FOLDER", "/own"),
            ("KEDGE_LOG", "debug"),
        ]);
        assert_eq!(combined, expected);
    }
}
