//! The launchers in `bin`: programs with a path that never changes. They start the version that
//! counts, whichever that is.
//!
//! Start menus, services, terminals and pinned windows remember the path of a program for years. A
//! version is gone after some weeks.
//!
//! Each version brings its own launchers along, and they get their place when it has proven itself.
//! So a broken one never keeps the user from Kedge.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use kedge_link::{SESSION_MARK, place::Place};

use crate::{
    by_hand,
    files::{replace_program, with_suffix},
    platform,
    state::{self, Stage, Version},
    version::{LAUNCHERS, Versions, program},
};

/// Tells a launcher to end at once with 0, and nothing else.
pub const CHECK: &str = "--check-launcher";

/// Set for an app whose launcher watches it. On its standard output, it says [`WINDOW_IS_THERE`] or
/// [`PROBLEM`] with the reason.
pub const LAUNCHED: &str = "KEDGE_LAUNCHED";
pub const WINDOW_IS_THERE: &str = "the window is there";
pub const PROBLEM: &str = "problem: ";

/// How long one may take for that. A virus scanner may want to look at it first.
const LONGEST_CHECK: Duration = Duration::from_secs(30);

/// Where a launcher is, and what it stands for.
#[derive(Clone, Debug, PartialEq)]
pub struct Launcher {
    /// Kedge's folder.
    pub folder: PathBuf,
    /// The name of the program, such as `kedge`.
    pub program: String,
}

impl Launcher {
    /// The one that's running.
    pub fn own() -> Result<Self, String> {
        let path = env::current_exe().and_then(fs::canonicalize);
        let path = path.map_err(|error| format!("Can't find out where this is: {error}."))?;
        Self::at(&kedge_link::place::without_prefix(path))
    }

    fn at(path: &Path) -> Result<Self, String> {
        let folder = path.parent().filter(|it| it.ends_with(LAUNCHERS));
        let folder = folder.and_then(Path::parent);
        let program = path.file_stem().and_then(|name| name.to_str());
        match (folder, program) {
            (Some(folder), Some(program)) => Ok(Self {
                folder: folder.to_owned(),
                program: program.to_owned(),
            }),
            _ => Err(format!(
                "{} only works in the folder `{LAUNCHERS}` in Kedge's folder.",
                path.display()
            )),
        }
    }

    /// The folder in which this one starts Kedge. That's its own, unless `KEDGE_FOLDER` says
    /// something else.
    pub fn place(&self) -> io::Result<Place> {
        match env::var_os("KEDGE_FOLDER").is_some_and(|it| !it.is_empty()) {
            true => Place::from_env(),
            false => Place::new(&self.folder),
        }
    }

    /// The program in all versions that have it, the best one first. If a new version is already at
    /// work and only on probation, that's the one.
    pub fn programs(&self) -> Vec<PathBuf> {
        let versions = Versions::of(&self.folder);
        let state = state::read(&versions.state()).ok().flatten();
        let state = state.unwrap_or_default();
        let change = state.change.into_iter();
        let new = change.filter(|change| change.stage == Stage::Probation);
        let known = new.map(|change| change.request.to);
        let known = known.chain(state.current).chain(state.before);
        let others = versions.all().into_iter();
        let others = others.map(|other| Version::named(other.name));
        let mut programs = Vec::new();
        for version in known.chain(others) {
            let program = versions.program(&version, &self.program);
            if program.is_file() && !programs.contains(&program) {
                programs.push(program);
            }
        }
        programs
    }
}

/// The whole program, for a terminal or a service.
pub fn main() -> ExitCode {
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    if arguments.first().is_some_and(|it| it == CHECK) {
        return ExitCode::SUCCESS;
    }
    let launcher = match Launcher::own() {
        Ok(launcher) => launcher,
        Err(problem) => return fail(&problem),
    };
    if launcher.program == program::CLI
        // The host has to know if an agent does this, and only the real program can tell it.
        && env::var_os(SESSION_MARK).is_none()
        && let Some(wish) = by_hand::Wish::read(&arguments)
    {
        return match launcher.place() {
            Ok(place) => by_hand::main(&place, &wish),
            Err(error) => fail(&error.to_string()),
        };
    }
    let programs = launcher.programs();
    if programs.is_empty() {
        let folder = launcher.folder.display();
        return fail(&format!("There's no version of Kedge in {folder}."));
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

/// Puts the launchers of this version into their place, if they're different and work. One that's
/// just running stays until the next time. Blocks.
pub fn update(kedge: &Path, versions: &Versions, version: &Version) {
    for (name, hash) in launchers(versions, version) {
        let from = versions.folder(version).join(LAUNCHERS).join(&name);
        let to = kedge.join(LAUNCHERS).join(&name);
        match put(&from, &to, &hash) {
            Ok(true) => tracing::info!("the launcher {name} is new"),
            Ok(false) => {}
            Err(error) => tracing::info!(%error, "the launcher {name} stays as it is for now"),
        }
    }
}

/// Whether each launcher of this version has one in its place, this one or an earlier one. Blocks.
pub fn are_there(kedge: &Path, versions: &Versions, version: &Version) -> bool {
    let mut launchers = launchers(versions, version).into_iter();
    launchers.all(|(name, _)| kedge.join(LAUNCHERS).join(name).is_file())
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
    if crate::version::hash(to).is_ok_and(|there| there == hash) {
        return Ok(false);
    }
    fs::create_dir_all(to.parent().unwrap_or(to))?;
    // It keeps its ending, or Windows wouldn't start it.
    let new = with_suffix(to, &format!(".new{}", env::consts::EXE_SUFFIX));
    crate::version::copy(from, &new)?;
    let put = check(&new).and_then(|()| replace_program(&new, to));
    if put.is_err() {
        let _ = fs::remove_file(&new);
    }
    put.map(|()| true)
}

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
