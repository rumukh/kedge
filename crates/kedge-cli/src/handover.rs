//! `kedge handover`: from the code of Kedge to a running version.
//!
//! This only builds, looks and asks. The change itself is up to the host and its supervisor, so it
//! goes on whatever happens to this program, and to the agent that has started it.

use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    process::Stdio,
};

use kedge_link::{place::Place, versions::RunningVersion};
use kedge_supervisor::{
    by_hand::{self, Progress},
    client,
    message::{ToClient, ToSupervisor},
    platform,
    run::own_folder,
    start::host_program,
    state::{self, Version, now},
    version::{Manifest, Source, Versions, program},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{process::Command, task::spawn_blocking};
use uuid::Uuid;

use crate::{
    args::Handover,
    link::{Link, Result},
    once::{line, print_json},
    screen::note,
    versions::change,
    work::{only_for_users, own_session},
};

/// How long the supervisor may take to answer.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(10);

pub async fn run(wish: Handover, json: bool) -> Result<()> {
    if wish.now {
        // It stops what others are doing.
        only_for_users()?;
    }
    let place = Place::from_env().map_err(|error| error.to_string())?;
    let versions = Versions::of(&place.folder);
    let folder = match &wish.folder {
        Some(folder) => folder.clone(),
        None => env::current_dir().map_err(|error| format!("There's no folder: {error}."))?,
    };
    let code = Code::find(&folder).await?;
    let running = running(&place, &versions).await;
    if let Running::Host(running) = &running {
        code.check_history(running, wish.anyway).await?;
    }
    let built = code.reserve_folder().await?;
    let sources = code
        .build(running.has_desktop(&versions) || wish.desktop)
        .await?;
    if let Some(missing) = running.missing(&versions, &sources) {
        return Err(format!(
            "The version that runs has the program `{missing}`, and this one doesn't. Then it \
             would be gone."
        ));
    }

    let manifest = code.manifest(wish.note);
    let added = {
        let versions = versions.clone();
        spawn_blocking(move || versions.add(manifest, &sources)).await
    };
    drop(built);
    let version = added
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("The new version can't be saved: {error}."))?;
    note(&format!("This is the version {}.", version.name));

    let Running::Host(running) = running else {
        // There's nobody who could hand over to it.
        by_hand::put(&place, &version).await?;
        let host = host_program(&place, &versions.folder(&version));
        Link::connect_here(place.clone(), Some(host)).await?;
        by_hand::until_launchers(&place, &version).await;
        return say(&version, "works", json, "Kedge runs now.");
    };
    if running.name == version.name {
        let words = "This version is running already, so nothing has changed.";
        return say(&version, "works", json, words);
    }
    keep(&place, &versions, &running).await;

    let session = own_session();
    let is_agent = session.is_some();
    let mut link = Link::connect(None).await?;
    let id = change(&mut link, &version.name, session, wish.now).await?;
    drop(link);
    if is_agent || wish.no_wait {
        let words = "Kedge changes to it now, and everything goes on in it by itself. That includes \
                     this conversation, so just end this step. At the next one, you hear whether it \
                     has worked.";
        let words = if is_agent {
            words
        } else {
            "Kedge changes to it now."
        };
        return say(&version, "requested", json, words);
    }
    follow(&place, id, &version, json).await
}

fn say(version: &Version, state: &str, json: bool, words: &str) -> Result<()> {
    match json {
        true => print_json(&json!({ "version": version.name, "state": state })),
        false => line(words),
    }
    Ok(())
}

/// For people, who want to know how it ends.
async fn follow(place: &Place, id: Uuid, version: &Version, json: bool) -> Result<()> {
    let show = |progress| {
        note(match progress {
            Progress::Waiting => return,
            Progress::Checking => "Looking whether it works here...",
            Progress::Pausing => {
                "The agents finish what they're doing. If that takes long, `kedge versions \
                 interrupt` stops their commands."
            }
            Progress::Changing => "Changing...",
            Progress::Works => return,
        });
    };
    match by_hand::wait(place, id, show).await? {
        Some(outcome) if outcome.problem.is_some() => {
            let problem = outcome.problem.unwrap_or_default();
            Err(format!(
                "It's still the version {}. {problem}",
                outcome.from.name
            ))
        }
        Some(_) => say(version, "works", json, "Kedge is the new version now."),
        None => {
            let words = "Kedge is the new version now. It's on probation for a moment: if it \
                         fails, the last one comes back.";
            say(version, "works", json, words)
        }
    }
}

/// What runs at the moment.
enum Running {
    /// There's no version yet, or none that starts.
    Nothing,
    Host(RunningVersion),
}

async fn running(place: &Place, versions: &Versions) -> Running {
    let state = state::read(&versions.state()).ok().flatten();
    let is_there = state.is_some_and(|state| state.current.is_some());
    // If it's only not running at the moment, it still has to hand over. Then nothing that this
    // version can do gets lost, and there's one to go back to.
    let host = match own_folder() {
        Ok(own) if is_there => Some(host_program(place, &own)),
        _ => None,
    };
    match Link::connect_here(place.clone(), host).await {
        // Without a supervisor, the host itself says that it can't change.
        Ok(link) => Running::Host(link.host().running.clone().unwrap_or_default()),
        Err(problem) => {
            if is_there {
                note(&format!(
                    "! The last version doesn't start any more. {problem}"
                ));
            }
            Running::Nothing
        }
    }
}

impl Running {
    fn folder(&self, versions: &Versions) -> Option<PathBuf> {
        let Self::Host(running) = self else {
            return None;
        };
        let folder = Path::new(&running.name);
        // One that runs where it was built has a path for a name.
        Some(match folder.is_absolute() {
            true => folder.to_owned(),
            false => versions.folder(&Version::named(&*running.name)),
        })
    }

    /// A server has no window. Everyone else would miss it.
    fn has_desktop(&self, versions: &Versions) -> bool {
        let folder = self.folder(versions);
        let has_one = |folder: PathBuf| program::path(&folder, program::DESKTOP).is_file();
        cfg!(windows) || folder.is_some_and(has_one)
    }

    /// A program of this version that isn't among the new ones.
    fn missing(&self, versions: &Versions, new: &[Source]) -> Option<&'static str> {
        let folder = self.folder(versions)?;
        let all = [
            program::CLI,
            program::DESKTOP,
            program::HOST,
            program::SUPERVISOR,
            program::ENGINE,
            program::BUILDER,
        ];
        let is_missing = |program: &&str| {
            let name = program::file_name(program);
            folder.join(&name).is_file() && !new.iter().any(|source| source.name == name)
        };
        all.into_iter().find(is_missing)
    }
}

/// If the version that runs is just a folder with a build, the next build changes it. Then there
/// would be nothing to go back to. So this keeps a copy, if it's still the same as when it started.
async fn keep(place: &Place, versions: &Versions, running: &RunningVersion) {
    let folder = PathBuf::from(&running.name);
    if !folder.is_absolute() {
        return;
    }
    let copy = {
        let (versions, folder, since) = (versions.clone(), folder.clone(), running.since);
        spawn_blocking(move || copy_of(&versions, &folder, since)).await
    };
    let kept = match copy {
        Ok(Ok(copy)) => {
            let version = Version {
                name: running.name.clone(),
                folder: Some(folder),
            };
            let kept = ToSupervisor::Kept { version, copy };
            let answer = client::ask(&place.pipe, &kept, PATIENCE).await;
            matches!(answer, Ok(ToClient::Accepted)).then_some(())
        }
        _ => None,
    };
    if kept.is_none() {
        note("! There's no copy of the version that runs now, so don't build it again.");
    }
}

fn copy_of(versions: &Versions, folder: &Path, since: u64) -> std::io::Result<Version> {
    let names = [
        program::CLI,
        program::DESKTOP,
        program::HOST,
        program::SUPERVISOR,
        program::ENGINE,
        program::BUILDER,
    ];
    let names = names.map(program::file_name).into_iter();
    let names = names.chain(["tools/ripgrep-licences.txt".into()]);
    let names = names.chain([format!("tools/{}", program::file_name("rg"))]);
    let sources = names.map(|name| Source {
        path: folder.join(&name),
        name,
    });
    let sources: Vec<_> = sources.filter(|source| source.path.is_file()).collect();
    let mut built = 0;
    for source in &sources {
        let changed = std::fs::metadata(&source.path)?.modified()?;
        let changed = changed.duration_since(std::time::UNIX_EPOCH);
        let changed = changed.map_or(0, |changed| changed.as_millis() as u64);
        if changed > since {
            return Err(std::io::Error::other("it was built again since"));
        }
        built = built.max(changed);
    }
    let manifest = Manifest {
        source: Some(folder.to_owned()),
        built,
        ..Manifest::default()
    };
    versions.add(manifest, &sources)
}

/// Kedge's source code in a folder.
struct Code {
    root: PathBuf,
    /// Where Cargo puts what it makes.
    built: PathBuf,
    /// How to build it: the arguments for Cargo. Then that prints where all files are.
    build: Vec<String>,
    /// The number of the version.
    number: String,
    branch: Option<String>,
    commit: Option<String>,
    /// The first line that somebody has written about the commit.
    subject: Option<String>,
    has_changes: bool,
}

#[derive(Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    target_directory: PathBuf,
    metadata: Option<Value>,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    version: String,
}

impl Code {
    async fn find(folder: &Path) -> Result<Self> {
        let folder = std::path::absolute(folder).map_err(|error| error.to_string())?;
        let mut start = Some(folder.clone());
        while let Some(folder) = start {
            let Some(metadata) = metadata(&folder).await? else {
                break;
            };
            let build = metadata.metadata.as_ref();
            let build = build.and_then(|it| Vec::deserialize(&it["kedge"]["build"]).ok());
            let Some(build) = build else {
                // Some parts of Kedge have a workspace of their own.
                start = metadata.workspace_root.parent().map(Into::into);
                continue;
            };
            let root = metadata.workspace_root;
            let mut packages = metadata.packages.into_iter();
            let own = packages.find(|package| package.name == "kedge-cli");
            let git = |arguments: &'static [&'static str]| git(&root, arguments);
            let changes = git(&["status", "--porcelain"]).await;
            return Ok(Self {
                built: metadata.target_directory,
                build,
                number: own.map(|own| own.version).unwrap_or_default(),
                branch: git(&["branch", "--show-current"]).await,
                commit: git(&["rev-parse", "HEAD"]).await,
                subject: git(&["log", "-1", "--format=%s"]).await,
                has_changes: changes.is_some(),
                root,
            });
        }
        Err(format!(
            "There's no code of Kedge in {}. Say in which folder it is.",
            folder.display()
        ))
    }

    /// Whatever the running version can do shouldn't be gone in the next one, just because somebody
    /// else has built that.
    async fn check_history(&self, running: &RunningVersion, anyway: bool) -> Result<()> {
        let (Some(commit), Some(_), false) = (&running.commit, &self.commit, anyway) else {
            return Ok(());
        };
        let mut command = Command::new("git");
        command.args(["merge-base", "--is-ancestor", commit, "HEAD"]);
        command.current_dir(&self.root).stdin(Stdio::null());
        let has_it = command.output().await;
        if has_it.is_ok_and(|output| output.status.success()) {
            return Ok(());
        }
        let short = commit.get(..7).unwrap_or(commit);
        let branch = running.branch.as_ref();
        let branch = branch.map(|branch| format!(" of the branch {branch}"));
        let source = running.source.as_ref();
        let source = source.map(|source| format!(" in {source}"));
        let about = running.about.as_ref();
        let about = about.map(|about| format!(" It brought: {about}"));
        Err(format!(
            "The version that runs was built from the commit {short}{}{}, and this code doesn't have \
             that commit. So what's new in it would be gone.{} Merge it first, or use `--anyway` if \
             that's what the user wants.",
            branch.unwrap_or_default(),
            source.unwrap_or_default(),
            about.unwrap_or_default(),
        ))
    }

    /// Others can build in the same folder, also from another copy of the code. Then what's in there
    /// is theirs a moment later. So this waits until they're done, and keeps them out until the
    /// result is dropped.
    async fn reserve_folder(&self) -> Result<File> {
        let path = self.built.join(".kedge-handover");
        let problem = |error: std::io::Error| format!("Can't use {}: {error}.", path.display());
        fs::create_dir_all(&self.built).map_err(problem)?;
        let mut options = File::options();
        options.read(true).write(true).create(true).truncate(false);
        let file = options.open(&path).map_err(problem)?;
        let mut file = match file.try_lock() {
            Ok(()) => file,
            Err(_) => {
                note("Another version is being built in the same folder. This one comes next.");
                let locked = spawn_blocking(move || file.lock().map(|()| file)).await;
                locked
                    .map_err(|error| error.to_string())?
                    .map_err(problem)?
            }
        };

        // This program may be one of those that are built now. On Windows, nobody can replace it as
        // long as it runs, but it can get another name.
        let own = env::current_exe().map_err(problem)?;
        if cfg!(windows) && own.starts_with(&self.built) {
            fs::rename(&own, own.with_extension("old.exe")).map_err(problem)?;
        }

        // Cargo only looks whether files have changed since the last build. So it doesn't see that
        // the program that builds everything comes from another copy. That program takes care of the
        // rest.
        let root = self.root.to_string_lossy();
        let mut last = String::new();
        let is_ours = self.built.starts_with(&self.root)
            || file.read_to_string(&mut last).is_ok() && last == root;
        let mut arguments = self.build.iter();
        let builder = arguments
            .find(|it| *it == "--package")
            .and_then(|_| arguments.next());
        if let Some(builder) = builder.filter(|_| !is_ours) {
            let mut command = Command::new("cargo");
            command.args(["clean", "--quiet", "--package", builder]);
            command.current_dir(&self.root).stdin(Stdio::null());
            let status = command.status().await.map_err(problem)?;
            if !status.success() {
                return Err("Cargo can't forget what another copy of the code has built.".into());
            }
            let write = |file: &mut File| {
                file.set_len(0)?;
                file.rewind()?;
                file.write_all(root.as_bytes())
            };
            write(&mut file).map_err(problem)?;
        }
        Ok(file)
    }

    /// Builds everything. What Cargo says goes to the terminal.
    async fn build(&self, has_desktop: bool) -> Result<Vec<Source>> {
        note(&format!("Building Kedge in {}.", self.root.display()));
        let mut command = Command::new("cargo");
        command.args(&self.build).current_dir(&self.root);
        command.args(has_desktop.then_some("--desktop"));
        command.stdin(Stdio::null()).stderr(Stdio::inherit());
        let output = command.output().await;
        let output = output.map_err(|error| format!("Cargo doesn't start: {error}."))?;
        if !output.status.success() {
            return Err("The new version can't be built. Nothing has changed.".into());
        }
        #[derive(Deserialize)]
        struct Built {
            files: BTreeMap<String, PathBuf>,
        }
        let text = String::from_utf8_lossy(&output.stdout);
        // Something else may come first.
        let last = text.trim().lines().next_back().unwrap_or_default();
        let built: Built = serde_json::from_str(last)
            .map_err(|_| "The build doesn't say what it has made.".to_owned())?;
        let files = built.files.into_iter();
        Ok(files.map(|(name, path)| Source { path, name }).collect())
    }

    fn manifest(&self, note: Option<String>) -> Manifest {
        let subject = self.subject.clone().filter(|_| !self.has_changes);
        Manifest {
            number: self.number.clone(),
            about: note.or(subject),
            source: Some(self.root.clone()),
            branch: self.branch.clone(),
            commit: self.commit.clone(),
            has_changes: self.has_changes,
            built: now(),
            ..Manifest::default()
        }
    }
}

/// What Cargo knows about the workspace of a folder. `None` if there's none.
async fn metadata(folder: &Path) -> Result<Option<Metadata>> {
    let mut command = Command::new("cargo");
    command.args(["metadata", "--no-deps", "--format-version", "1"]);
    command.current_dir(folder).stdin(Stdio::null());
    let output = command.output().await;
    let output = output.map_err(|error| {
        let folder = folder.display();
        format!("Kedge is built with Cargo, and that doesn't start in {folder}: {error}.")
    })?;
    Ok(serde_json::from_slice(&output.stdout).ok())
}

/// What Git says. `None` if it says nothing.
async fn git(folder: &Path, arguments: &[&str]) -> Option<String> {
    let mut command = std::process::Command::new("git");
    command.args(arguments).current_dir(folder);
    platform::hide_window(&mut command);
    let output = Command::from(command).stdin(Stdio::null()).output().await;
    let output = output.ok().filter(|output| output.status.success())?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Some(text).filter(|text| !text.is_empty())
}
