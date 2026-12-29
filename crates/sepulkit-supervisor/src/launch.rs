//! The launchers in `bin`: programs with a path that never changes. They start the version that
//! counts, whichever that is.
//!
//! Start menus, services, terminals and pinned windows remember the path of a program for years. A
//! version is gone after some weeks.
//!
//! Each version brings its own launchers along, and they get their place when it has proven itself.
//! So a broken one never keeps the user from Sepulkit.

use std::{
    collections::HashSet,
    env,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::Arc,
    thread::sleep,
    time::{Duration, Instant},
};

use sepulkit_link::{
    AGENT_MARK, SESSION_MARK,
    client::{HostProgram, wake_host},
    place::Place,
};
use tokio::runtime::Builder;

use crate::{
    by_hand,
    files::replace_program,
    platform,
    run::SERVICE,
    state::{self, Version},
    version::{self, LAUNCHERS, Versions, program},
};

/// A new launcher has to show that it can start the version that counts, with this argument. So
/// every program that has a launcher knows it.
pub const CHECK: &str = "--version";

/// Where it does that, in [`LAUNCHERS`]. Everything else is as it will be in its place.
const TRIAL: &str = "new";

/// Where the number of starts is that haven't led to a supervisor that works.
pub(crate) const STARTS: &str = "starts";

/// Locked by whoever changes the launchers.
pub(crate) const LOCK: &str = "launchers.lock";

/// So often, the best supervisor is tried before the next one gets its turn.
const TRIES: usize = 2;

/// Set for an app whose launcher watches it. On its standard output, it says [`WINDOW_IS_THERE`],
/// or one of the others with the reason.
pub const LAUNCHED: &str = "SEPULKIT_LAUNCHED";
pub const WINDOW_IS_THERE: &str = "the window is there";
pub const PROBLEM: &str = "problem: ";
/// The same if no other version would do any better.
pub const IN_THE_WAY: &str = "in the way: ";

/// How long one may take for that. A virus scanner may want to look at it first.
const LONGEST_CHECK: Duration = Duration::from_secs(30);

/// Where a launcher is, and what it stands for.
#[derive(Clone, Debug, PartialEq)]
pub struct Launcher {
    /// Sepulkit's folder.
    pub folder: PathBuf,
    /// The name of the program, such as `sepulkit`.
    pub program: String,
}

impl Launcher {
    /// The one that's running.
    pub fn own() -> Result<Self, String> {
        let path = env::current_exe().and_then(|path| {
            // A new version may have put another one in its place since it was started. Linux writes
            // that behind the name.
            let place = path.to_str().and_then(|it| it.strip_suffix(" (deleted)"));
            let place = place.filter(|_| cfg!(target_os = "linux"));
            fs::canonicalize(place.map_or(&*path, Path::new))
        });
        let path = path.map_err(|error| format!("Can't find out where this is: {error}."))?;
        Self::at(&sepulkit_link::place::without_prefix(path))
    }

    fn at(path: &Path) -> Result<Self, String> {
        let folder = path.parent();
        let folder = folder.map(|it| match it.ends_with(TRIAL) {
            true => it.parent().unwrap_or(it),
            false => it,
        });
        let folder = folder.filter(|it| it.ends_with(LAUNCHERS));
        let folder = folder.and_then(Path::parent);
        let program = path.file_stem().and_then(|name| name.to_str());
        match (folder, program) {
            (Some(folder), Some(program)) => Ok(Self {
                folder: folder.to_owned(),
                program: program.to_owned(),
            }),
            _ => Err(format!(
                "{} only works in the folder `{LAUNCHERS}` in Sepulkit's folder.",
                path.display()
            )),
        }
    }

    /// The folder in which this one starts Sepulkit. That's its own, unless `SEPULKIT_FOLDER` says
    /// something else.
    pub fn place(&self) -> io::Result<Place> {
        match env::var_os("SEPULKIT_FOLDER").is_some_and(|it| !it.is_empty()) {
            true => Place::from_env(),
            false => Place::new(&self.folder),
        }
    }

    /// The program in all versions that have it, the best one first. If a new version is already at
    /// work and only on probation, that's the one, except for supervisors: those only change when
    /// it's over.
    pub fn programs(&self) -> Vec<PathBuf> {
        let versions = Versions::of(&self.folder);
        let state = state::read(&versions.state()).ok().flatten();
        let state = state.unwrap_or_default();
        let known: Vec<&Version> = match self.program == program::SUPERVISOR {
            true => {
                let last = state.supervisor.iter().chain(&state.current);
                last.chain(&state.before).collect()
            }
            false => {
                let (current, before) = state.in_use();
                current.into_iter().chain(before).collect()
            }
        };
        let others = versions.all().into_iter();
        let others = others.map(|other| Version::named(other.name));
        let mut programs = Vec::new();
        for version in known.into_iter().cloned().chain(others) {
            let program = versions.program(&version, &self.program);
            if program.is_file() && !programs.contains(&program) {
                programs.push(program);
            }
        }
        programs
    }

    /// What the launcher of the supervisor does on Windows: like every client, it makes sure that there's
    /// a host. It also works with versions that don't know this launcher yet. Or it only finds out
    /// whether it could do that, see [`CHECK`]. Blocks.
    pub fn wake(&self, is_check: bool) -> Result<(), String> {
        let programs = self.programs();
        let Some(first) = programs.first() else {
            let folder = self.folder.display();
            return Err(format!("There's no version of Sepulkit in {folder}."));
        };
        if is_check {
            return check(first).map_err(|error| format!("{}: {error}.", first.display()));
        }
        let place = self.place().map_err(|error| error.to_string())?;
        let find = move |failures: usize| programs[failures % programs.len()].clone();
        let host = HostProgram::Supervisor(Arc::new(find));
        let runtime = Builder::new_current_thread().enable_all().build();
        let runtime = runtime.map_err(|error| error.to_string())?;
        let done = runtime.block_on(wake_host(&place, &host));
        let words = match &done {
            Ok(()) => "Sepulkit works in the background.",
            Err(problem) => problem,
        };
        let log = place.logs().join("started-with-windows.log");
        let _ = fs::write(log, format!("{} {words}\n", by_hand::time(state::now())));
        done
    }
}

/// How often systemd has started a supervisor without a result. The launcher becomes the program
/// that it starts, so it can't see what comes of that.
struct Starts(PathBuf);

impl Starts {
    fn of(sepulkit: &Path) -> Self {
        Self(sepulkit.join(version::FOLDER).join(STARTS))
    }

    fn count(&self) -> usize {
        let count = fs::read_to_string(&self.0).ok();
        count
            .and_then(|count| count.trim().parse().ok())
            .unwrap_or(0)
    }
}

/// A supervisor works, so the next start isn't one more in a row.
pub fn has_started(sepulkit: &Path) {
    let _ = fs::remove_file(Starts::of(sepulkit).0);
}

/// The whole program, for a terminal or a service.
pub fn main() -> ExitCode {
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    let launcher = match Launcher::own() {
        Ok(launcher) => launcher,
        Err(problem) => return fail(&problem),
    };
    // The host has to know if an agent does this, and only the real program can tell it.
    let mut marks = [AGENT_MARK, SESSION_MARK].iter();
    let is_agent = marks.any(|mark| env::var_os(mark).is_some());
    if launcher.program == program::CLI
        && !is_agent
        && let Some(wish) = by_hand::Wish::read(&arguments)
    {
        return match launcher.place() {
            Ok(place) => by_hand::main(&place, &wish),
            Err(error) => fail(&error.to_string()),
        };
    }
    let mut programs = launcher.programs();
    if programs.is_empty() {
        let folder = launcher.folder.display();
        return fail(&format!("There's no version of Sepulkit in {folder}."));
    }
    if launcher.program == program::SUPERVISOR && arguments.iter().any(|it| it == SERVICE) {
        let starts = Starts::of(&launcher.folder);
        let count = starts.count();
        let next = count / TRIES % programs.len();
        programs.rotate_left(next);
        // Without that, it starts the same one again, as if nothing had happened.
        let _ = fs::write(starts.0, (count + 1).to_string());
    }
    let mut problems = Vec::new();
    for program in programs {
        // If it starts, this only returns when it has ended.
        match platform::become_program(Command::new(&program).args(&arguments)) {
            Ok(code) => return code,
            Err(error) => problems.push(format!("{} doesn't start: {error}.", program.display())),
        }
    }
    fail(&problems.join("\n"))
}

fn fail(problem: &str) -> ExitCode {
    eprintln!("{problem}");
    ExitCode::FAILURE
}

/// Puts the launchers of this version into their place, if they're different and work. Fails if one
/// of them can't have its place, for example because it's just running. Then it stays as it is. The
/// error is for the user. Blocks.
pub fn update(sepulkit: &Path, versions: &Versions, version: &Version) -> Result<(), String> {
    let launchers = launchers(versions, version);
    if launchers.is_empty() {
        return Ok(());
    }
    // One supervisor follows another one, and `sepulkit install` does this as well.
    let lock = File::create(sepulkit.join(version::FOLDER).join(LOCK));
    let locked = lock.and_then(|lock| lock.lock().map(|()| lock));
    let _lock =
        locked.map_err(|error| format!("Can't write to {}: {error}.", sepulkit.display()))?;
    let mut problems = Vec::new();
    for (name, hash) in launchers {
        let from = versions.folder(version).join(LAUNCHERS).join(&name);
        let to = sepulkit.join(LAUNCHERS).join(&name);
        match put(&from, &to, &hash) {
            Ok(true) => tracing::info!("the launcher {name} is new"),
            Ok(false) => {}
            Err(error) => problems.push(format!("{}: {error}.", to.display())),
        }
    }
    match problems.is_empty() {
        true => Ok(()),
        false => Err(problems.join(" ")),
    }
}

/// Whether each launcher of this version has one in its place, this one or an earlier one. Blocks.
pub fn are_there(sepulkit: &Path, versions: &Versions, version: &Version) -> bool {
    let mut launchers = launchers(versions, version).into_iter();
    launchers.all(|(name, _)| sepulkit.join(LAUNCHERS).join(name).is_file())
}

/// All launchers that Sepulkit has ever put into its folder. Somebody else may have programs in `bin`,
/// too. Blocks.
pub fn own_files(sepulkit: &Path, versions: &Versions) -> Vec<PathBuf> {
    let usual = [program::CLI, program::DESKTOP, program::SUPERVISOR];
    let mut names = HashSet::from(usual.map(program::file_name));
    for version in versions.all() {
        let launchers = launchers(versions, &Version::named(version.name));
        names.extend(launchers.into_iter().map(|(name, _)| name));
    }
    let bin = sepulkit.join(LAUNCHERS);
    let mut files = Vec::new();
    for place in [bin.join(TRIAL), bin] {
        files.extend(names.iter().map(|name| place.join(name)));
    }
    files
}

/// Their names and what's in them.
fn launchers(versions: &Versions, version: &Version) -> Vec<(String, String)> {
    let manifest = versions.manifest(version).unwrap_or_default();
    let prefix = format!("{LAUNCHERS}/");
    let files = manifest.files.into_iter();
    let launchers = files.filter_map(|(name, hash)| {
        let name = name.strip_prefix(&prefix)?;
        Some((name.to_owned(), hash))
    });
    launchers.collect()
}

/// Returns whether there's a new one.
fn put(from: &Path, to: &Path, hash: &str) -> io::Result<bool> {
    if version::hash(to).is_ok_and(|there| there == hash) {
        return Ok(false);
    }
    let trial = to.parent().unwrap_or(to).join(TRIAL);
    fs::create_dir_all(&trial)?;
    let new = trial.join(to.file_name().unwrap_or_default());
    let put = version::copy(from, &new)
        .and_then(|_| check(&new))
        .and_then(|()| replace_program(&new, to));
    let _ = fs::remove_file(&new);
    let _ = fs::remove_dir(&trial);
    put.map(|()| true)
}

/// Does the same as every other start of it, and the program that it starts ends at once. Without
/// a launcher that works, there would be no way back.
fn check(launcher: &Path) -> io::Result<()> {
    let mut command = Command::new(launcher);
    command.arg(CHECK).stdin(Stdio::null());
    command.stdout(Stdio::null()).stderr(Stdio::null());
    platform::hide_window(&mut command);
    let mut child = command.spawn()?;
    let start = Instant::now();
    loop {
        match child.try_wait()? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => return Err(io::Error::other(format!("it ended with {status}"))),
            None if start.elapsed() > LONGEST_CHECK => {
                child.kill()?;
                child.wait()?;
                return Err(io::Error::other("it doesn't end"));
            }
            None => sleep(Duration::from_millis(10)),
        }
    }
}
