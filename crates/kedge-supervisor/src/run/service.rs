//! What's different if systemd looks after Kedge, on a computer that nobody has to log in to.
//!
//! systemd knows nothing of what the user has set for their shell, for example where their programs
//! are. So this asks the shell once, and hosts get the answer.
//!
//! When the supervisor changes to another version, a new process takes over. systemd has to know
//! that, or it would start yet another one.

use std::{
    env,
    ffi::{OsStr, OsString},
    io::{self, Write},
    os::unix::{
        ffi::OsStrExt,
        net::{SocketAddr, UnixDatagram},
    },
    path::{Path, PathBuf},
    process::{ExitCode, Stdio},
    time::Duration,
};

use kedge_link::{AGENT_MARK, SESSION_MARK};
use rustix::process::{Pid, Signal, kill_process_group};
use tokio::{process::Command, time::timeout};
use uuid::Uuid;

use super::{hosts::Variables, succession::SUCCESSOR};

/// Tells a supervisor that systemd has started it, or the one before it.
pub const SERVICE: &str = "--service";

/// Tells this program to print its environment, see [`print_environment`].
pub const PRINT_ENVIRONMENT: &str = "--print-environment";

/// How long a shell may take to start. Right after the start of the computer, everything is slow.
const LONGEST_SHELL: Duration = Duration::from_secs(20);

const SOCKET: &str = "NOTIFY_SOCKET";

/// What systemd tells its services.
const FROM_SYSTEM: [&str; 12] = [
    "INVOCATION_ID",
    "JOURNAL_STREAM",
    "LISTEN_FDNAMES",
    "LISTEN_FDS",
    "LISTEN_PID",
    "MAINPID",
    "MANAGERPID",
    "MANAGERPIDFDID",
    SOCKET,
    "SYSTEMD_EXEC_PID",
    "WATCHDOG_PID",
    "WATCHDOG_USEC",
];

/// What only describes the shell itself.
const FROM_SHELL: [&str; 5] = ["_", "PWD", "OLDPWD", "SHLVL", "TERM"];

/// The next program would misunderstand the others.
fn is_for_others(name: &OsStr) -> bool {
    let mut names = FROM_SYSTEM.iter().chain(&FROM_SHELL);
    !is_from_agent(name) && !names.any(|it| name == *it)
}

fn is_from_agent(name: &OsStr) -> bool {
    name == AGENT_MARK || name == SESSION_MARK
}

/// Whether that's really so. Hosts don't get this variable, and so no agent can have it.
pub(super) fn is_real() -> bool {
    env::var_os(SOCKET).is_some_and(|path| !path.is_empty())
}

/// Tells systemd something about this service. If it doesn't listen, nothing happens.
pub fn tell(words: &str) {
    let Some(path) = env::var_os(SOCKET).filter(|path| !path.is_empty()) else {
        return;
    };
    let send = || {
        let address = match path.as_bytes().strip_prefix(b"@") {
            #[cfg(target_os = "linux")]
            Some(name) => {
                use std::os::linux::net::SocketAddrExt;
                SocketAddr::from_abstract_name(name)?
            }
            _ => SocketAddr::from_pathname(&path)?,
        };
        UnixDatagram::unbound()?.send_to_addr(words.as_bytes(), &address)
    };
    if let Err(error) = send() {
        tracing::warn!(%error, "can't tell systemd \"{words}\"");
    }
}

/// Tells a supervisor to start another one with the arguments that come after this, see [`detach`].
pub const DETACH: &str = "--detach";

/// The start of the supervisor that takes over from this one. It gets everything that this one has
/// got from systemd, and the environment for hosts.
pub fn successor(program: &Path, variables: &Variables) -> std::process::Command {
    let ours = env::vars_os();
    let from_system = ours.filter(|(name, _)| FROM_SYSTEM.iter().any(|it| name == *it));
    let mut command = std::process::Command::new(program);
    command.args([DETACH, SERVICE, SUCCESSOR]).env_clear();
    command.envs(variables.iter().cloned()).envs(from_system);
    command
}

/// Starts this program once more, prints the number of that process, and ends. So that one has no
/// parent any more, and systemd becomes it. If it had another one when it becomes the main process
/// of the service, systemd wouldn't wait for its end, but kill it at once.
pub fn detach(arguments: impl Iterator<Item = String>) -> ExitCode {
    let start = || {
        let mut command = std::process::Command::new(env::current_exe()?);
        command.args(arguments).stdin(Stdio::null());
        command.stdout(Stdio::null()).spawn()
    };
    match start() {
        Ok(child) => {
            println!("{}", child.id());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Can't start the next supervisor: {error}.");
            ExitCode::FAILURE
        }
    }
}

/// The variables for hosts. If this one takes over from another supervisor, it has got them from
/// there. The rest is for the log.
pub async fn variables(is_successor: bool) -> (Variables, String) {
    let own: Variables = env::vars_os().collect();
    if is_successor {
        let words = "hosts get the same environment as before";
        return (combine(own, Vec::new()), words.into());
    }
    match ask_shell().await {
        Ok(shell) => {
            let words = "hosts get the environment of the user's shell";
            (combine(shell, own), words.into())
        }
        Err(problem) => {
            let words = format!(
                "can't get the environment of the user's shell, so agents may not find all \
                 programs. {problem}"
            );
            (combine(own, Vec::new()), words)
        }
    }
}

/// Where Kedge's folder is depends on the service, and everything else on the shell.
fn combine(shell: Variables, own: Variables) -> Variables {
    let is_ours = |name: &OsStr| name.as_bytes().starts_with(b"KEDGE_") && !is_from_agent(name);
    let own: Variables = own.into_iter().filter(|(name, _)| is_ours(name)).collect();
    let is_fine = |(name, _): &(OsString, OsString)| {
        let is_own = own.iter().any(|(own, _)| own == name);
        !is_own && is_for_others(name)
    };
    let mut all: Variables = shell.into_iter().filter(is_fine).collect();
    all.extend(own);
    all
}

/// Starts the user's shell like a terminal would, and asks for its environment. The files that it
/// reads then can print something, and they can also wait for ever.
async fn ask_shell() -> Result<Variables, String> {
    let program = env::current_exe().map_err(|error| error.to_string())?;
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
