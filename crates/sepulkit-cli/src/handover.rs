//! `sepulkit handover`: from the code of Sepulkit to a running version.

use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{IsTerminal, Read, Seek, Write},
    path::{Path, PathBuf},
    process::Stdio,
};

use sepulkit_link::{place::Place, versions::RunningVersion};
use sepulkit_supervisor::{
    platform,
    state::now,
    version::{Manifest, Source, Versions},
};
use serde::Deserialize;
use serde_json::Value;
use tokio::{process::Command, task::spawn_blocking};

use crate::{
    args::Handover,
    link::Result,
    screen::note,
    takeover::{How, Running, add, bring_in, running},
    work::only_for_users,
};

pub async fn run(wish: Handover, json: bool) -> Result<()> {
    if wish.now {
        // It stops what others are doing.
        only_for_users()?;
    }
    let place = Place::from_env().map_err(|error| error.to_string())?;
    // Before it takes an hour to build something that can't start.
    place.check()?;
    let versions = Versions::of(&place.folder);
    let folder = match &wish.folder {
        Some(folder) => folder.clone(),
        None => env::current_dir().map_err(|error| format!("There's no folder: {error}."))?,
    };
    let code = Code::find(&folder).await?;
    let running = running(&place, &versions).await?;
    if let (Running::Host(running), false) = (&running, wish.anyway) {
        code.has_all_of(running).await?;
    }
    let built = code.reserve_folder().await?;
    let has_desktop = running.has_desktop(&versions) || wish.desktop;
    let sources = code.build(has_desktop).await?;
    let manifest = code.manifest(wish.note);
    let version = add(&versions, &running, manifest, sources).await?;
    drop(built);
    let how = How {
        at_once: wish.now,
        waits: !wish.no_wait,
        is_compared: !wish.anyway,
        json,
    };
    let compare = async |other: &RunningVersion| code.has_all_of(other).await;
    bring_in(place, running, &version, how, compare).await
}

/// Sepulkit's source code in a folder.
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
            let build = build.and_then(|it| Vec::deserialize(&it["sepulkit"]["build"]).ok());
            let Some(build) = build else {
                // Some parts of Sepulkit have a workspace of their own.
                start = metadata.workspace_root.parent().map(Into::into);
                continue;
            };
            let root = metadata.workspace_root;
            let mut packages = metadata.packages.into_iter();
            let own = packages.find(|package| package.name == "sepulkit-cli");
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
            "There's no code of Sepulkit in {}. Say in which folder it is.",
            folder.display()
        ))
    }

    /// Whatever another version can do shouldn't be gone in the next one, just because somebody
    /// else has built that.
    async fn has_all_of(&self, running: &RunningVersion) -> Result<()> {
        let (Some(commit), Some(_)) = (&running.commit, &self.commit) else {
            return Ok(());
        };
        let source = running.source.as_deref().map(Path::new);
        if running.has_changes && source.is_some_and(|source| source != self.root) {
            return Err(format!(
                "The version {} was built in {} with changes that aren't in any commit, so they'd \
                 be gone. Commit them there and merge that first, or use `--anyway` if that's what \
                 the user wants.",
                running.name,
                source.unwrap_or(&self.root).display()
            ));
        }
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
            "The version {} was built from the commit {short}{}{}, and this code doesn't have that \
             commit. So what's new in it would be gone.{} Merge it first, or use `--anyway` if \
             that's what the user wants.",
            running.name,
            branch.unwrap_or_default(),
            source.unwrap_or_default(),
            about.unwrap_or_default(),
        ))
    }

    /// Others can build in the same folder, also from another copy of the code. Then what's in there
    /// is theirs a moment later. So this waits until they're done, and keeps them out until the
    /// result is dropped.
    async fn reserve_folder(&self) -> Result<File> {
        let path = self.built.join(".sepulkit-handover");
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
        note(&format!("Building Sepulkit in {}.", self.root.display()));
        let mut command = Command::new("cargo");
        command.args(&self.build).current_dir(&self.root);
        command.args(has_desktop.then_some("--desktop"));
        if !std::io::stderr().is_terminal() {
            // Hundreds of names of packages help no agent. It still hears what's wrong.
            command.env("CARGO_TERM_QUIET", "true");
        }
        command.stdin(Stdio::null()).stdout(Stdio::piped());
        // `output` would keep what's meant for the terminal.
        let build = async { command.spawn()?.wait_with_output().await };
        let output = build.await;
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
        format!("Sepulkit is built with Cargo, and that doesn't start in {folder}: {error}.")
    })?;
    let problem = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() && !problem.contains("could not find `Cargo.toml`") {
        return Err(format!(
            "Cargo can't read the code in {}. It says:\n{}",
            folder.display(),
            problem.trim()
        ));
    }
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
