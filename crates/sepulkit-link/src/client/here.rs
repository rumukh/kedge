//! The host on this computer.

use std::{
    env,
    ffi::OsString,
    fmt, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};

use tokio::{
    process::Child,
    task::spawn_blocking,
    time::{Instant, sleep},
};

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

/// If a host doesn't work, its supervisor starts another one, or one of an older version. It only
/// writes a problem down that goes on for a while. But even then, the next host may be about to work,
/// so whoever has only just come waits this long.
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
            // If somebody has killed it, Windows only takes its pipe away when the disk has done what it still wanted. On
            // a slow one, that can take a while, and the next host comes right after that.
            Err(error)
                if error.kind() == io::ErrorKind::TimedOut && start.elapsed() < LONGEST_START =>
            {
                continue;
            }
            Err(error) => {
                let problem = format!("Can't connect to the Sepulkit host: {error}.");
                return Err(Problem::unclear(problem));
            }
        }
        match (&mut starting, host) {
            (_, None) => return Err(Problem::clear("No Sepulkit host is running.")),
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
                        format!("Can't start the Sepulkit host, {path}: {error}.")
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
            let problem = "The Sepulkit host was started, but it doesn't answer.";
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
    format!("The Sepulkit host didn't start: {}", reason.trim())
}

/// Starts a host or its supervisor so that it outlives this program. It opens no window, and it
/// keeps nothing of this program open: a script that reads our output would otherwise wait until the
/// host ends.
///
/// Better keep the result for as long as it's running. On Unix, a program that nobody waits for
/// stays in the list of processes when it has ended.
pub fn start_host(program: &Path, place: &Place) -> io::Result<Child> {
    start_host_with(program, place, &[])
}

/// The same with these variables.
pub fn start_host_with(
    program: &Path,
    place: &Place,
    variables: &[(&str, &str)],
) -> io::Result<Child> {
    let _ = fs::remove_file(place.logs().join(START_PROBLEM));
    let own = env::current_exe();
    let from_cargo = from_cargo(env::vars_os(), own.ok().as_deref().and_then(Path::parent));
    let command = || {
        let mut command = Command::new(program);
        for (name, value) in &from_cargo {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        command
            .env("SEPULKIT_FOLDER", &place.folder)
            .env("SEPULKIT_PIPE", &place.pipe)
            .envs(variables.iter().copied())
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

type Variable = (OsString, OsString);

/// If somebody has started this program with `cargo run`, Cargo has told it a lot about how it was
/// built. That isn't for the host. Otherwise, all commands of its agents would use this version of
/// Rust, whatever they build, and find the programs in `built` before the ones that run.
///
/// Returns what to change. Without a value, the variable has to go.
fn from_cargo(
    all: impl Iterator<Item = Variable>,
    built: Option<&Path>,
) -> Vec<(OsString, Option<OsString>)> {
    let all: Vec<_> = all.collect();
    let get = |wanted: &str| {
        let mut all = all.iter();
        all.find(|(name, _)| name == wanted).map(|(_, value)| value)
    };
    if get("CARGO_MANIFEST_DIR").is_none() {
        return Vec::new();
    }
    let rust = get("RUSTUP_HOME").zip(get("RUSTUP_TOOLCHAIN"));
    let rust = rust.map(|(home, name)| Path::new(home).join("toolchains").join(name));
    let is_from_cargo = |place: &PathBuf| {
        let mut folders = built.into_iter().chain(rust.as_deref());
        folders.any(|folder| place.starts_with(folder))
    };
    // Somebody may have set it for everything that they do.
    let has_chosen = get("RUSTUP_TOOLCHAIN_SOURCE").is_some_and(|source| source == "env");
    let change = |(name, value): &Variable| {
        // On Windows, it's called `Path`.
        let known = match cfg!(windows) {
            true => name.to_str()?.to_uppercase(),
            false => name.to_str()?.to_owned(),
        };
        let value = match &*known {
            "CARGO" | "RUST_RECURSION_COUNT" => None,
            "RUSTUP_TOOLCHAIN" | "RUSTUP_TOOLCHAIN_SOURCE" if !has_chosen => None,
            it if it.starts_with("CARGO_PKG_") || it.starts_with("CARGO_MANIFEST_") => None,
            "PATH" | "LD_LIBRARY_PATH" | "DYLD_FALLBACK_LIBRARY_PATH" => {
                let places = env::split_paths(value).filter(|place| !is_from_cargo(place));
                env::join_paths(places).ok().filter(|it| !it.is_empty())
            }
            _ => return None,
        };
        Some((name.clone(), value))
    };
    all.iter().filter_map(change).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// For example because somebody has killed it, and Windows isn't done with it yet.
    #[cfg(windows)]
    #[tokio::test(start_paused = true)]
    async fn a_host_that_lets_nobody_in_gets_more_time() {
        let folder = tempfile::tempdir().unwrap();
        let place = Place::new(folder.path()).unwrap();
        let mut listener = pipe::Listener::bind(&place.pipe).await.unwrap();
        let _first = pipe::connect(&place.pipe).await.unwrap();
        let later = async {
            sleep(LONGEST_START / 2).await;
            listener.accept().await.unwrap()
        };
        let (_accepted, second) = tokio::join!(later, reach(&place, None));
        assert!(second.is_ok());

        // Now it's the same again, and that doesn't change any more.
        let third = reach(&place, None).await;
        let text = third.map(drop).map_err(|problem| problem.text);
        let problem = "Can't connect to the Sepulkit host: it lets nobody in.";
        assert_eq!(text, Err(problem.into()));
    }

    #[test]
    fn a_host_doesnt_know_that_cargo_has_started_it() {
        let paths = |paths: &[&str]| env::join_paths(paths).unwrap();
        let folder = |name: &str| {
            if cfg!(windows) {
                format!(r"C:\{name}")
            } else {
                format!("/{name}")
            }
        };
        let [home, built, rust, usual] = [
            "rustup",
            "code/target/handover",
            "rustup/toolchains/1.99.0",
            "bin",
        ]
        .map(folder);
        let path = if cfg!(windows) { "Path" } else { "PATH" };
        let own_rust = Path::new(&rust).join("bin");
        let variables = |source: &str| -> Vec<Variable> {
            let all: [(&str, OsString); 9] = [
                ("CARGO", "cargo".into()),
                ("CARGO_HOME", folder("cargo").into()),
                ("CARGO_MANIFEST_DIR", folder("code").into()),
                ("CARGO_PKG_NAME", "sepulkit-cli".into()),
                ("LD_LIBRARY_PATH", paths(&[&built, &rust])),
                (path, paths(&[&built, own_rust.to_str().unwrap(), &usual])),
                ("RUSTUP_HOME", (&home).into()),
                ("RUSTUP_TOOLCHAIN", "1.99.0".into()),
                ("RUSTUP_TOOLCHAIN_SOURCE", source.into()),
            ];
            all.map(|(name, value)| (name.into(), value)).into()
        };
        let changes = |all: Vec<Variable>| from_cargo(all.into_iter(), Some(Path::new(&built)));

        let expected = [
            ("CARGO", None),
            ("CARGO_MANIFEST_DIR", None),
            ("CARGO_PKG_NAME", None),
            ("LD_LIBRARY_PATH", None),
            (path, Some(OsString::from(&usual))),
            ("RUSTUP_TOOLCHAIN", None),
            ("RUSTUP_TOOLCHAIN_SOURCE", None),
        ];
        let expected = expected.map(|(name, value)| (OsString::from(name), value));
        assert_eq!(changes(variables("toolchain-file")), expected);
        // The user wants this one everywhere.
        assert_eq!(changes(variables("env")), expected[..5]);
        // Without Cargo, everything is what the user has set.
        let mut own = variables("env");
        own.retain(|(name, _)| name != "CARGO_MANIFEST_DIR");
        assert_eq!(changes(own), []);
    }
}
