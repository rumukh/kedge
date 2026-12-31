//! A new version takes over, wherever it comes from.
//!
//! This only looks and asks. The change itself is up to the host and its supervisor, so it goes on
//! whatever happens to this program, and to the agent that has started it.

use std::{
    env,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use sepulkit_link::{
    AGENT_MARK,
    place::{self, Place},
    versions::RunningVersion,
};
use sepulkit_supervisor::{
    by_hand::{self, Progress},
    client,
    message::{ToClient, ToSupervisor},
    run::own_folder,
    start::host_program,
    state::{self, Version},
    version::{Manifest, Source, Versions, program},
};
use serde_json::json;
use tokio::{task::spawn_blocking, time::sleep};
use uuid::Uuid;

use crate::{
    link::{Link, Result},
    once::{line, print_json},
    screen::note,
    versions::{Answer, Change},
    work::own_session,
};

/// How long the supervisor may take to answer, or to write something down.
const PATIENCE: Duration = Duration::from_secs(10);

/// Puts a new version into Sepulkit's folder.
pub async fn add(
    versions: &Versions,
    running: &Running,
    manifest: Manifest,
    sources: Vec<Source>,
) -> Result<Version> {
    if let Some(missing) = running.missing(versions, &sources) {
        return Err(format!(
            "The version that runs has the program `{missing}`, and this one doesn't. Then it \
             would be gone."
        ));
    }
    let versions = versions.clone();
    let added = spawn_blocking(move || versions.add(manifest, &sources)).await;
    let version = added
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("The new version can't be saved: {error}."))?;
    note(&format!("This is the version {}.", version.name));
    Ok(version)
}

/// How a version should come in.
pub struct How {
    /// Doesn't wait for anything that's running.
    pub at_once: bool,
    /// Returns when it's known how it has gone.
    pub waits: bool,
    /// Only if it has everything that the version before it has.
    pub is_compared: bool,
    pub json: bool,
}

/// Lets a version that's in Sepulkit's folder take over. `compare` fails if something of another one
/// would be gone then.
pub async fn bring_in(
    place: Place,
    running: Running,
    version: &Version,
    how: How,
    compare: impl AsyncFn(&RunningVersion) -> Result<()>,
) -> Result<()> {
    let versions = Versions::of(&place.folder);
    let done = take_over(place, running, version, how, compare).await;
    done.map_err(|problem| match versions.manifest(version) {
        Some(_) => problem,
        // Whatever the problem is, this is why.
        None => format!(
            "The version {} isn't there any more. Somebody has probably removed Sepulkit in the \
             meantime, so try again if you still want it.",
            version.name
        ),
    })
}

async fn take_over(
    place: Place,
    running: Running,
    version: &Version,
    how: How,
    compare: impl AsyncFn(&RunningVersion) -> Result<()>,
) -> Result<()> {
    let versions = Versions::of(&place.folder);
    // If there's no host, this starts one: of the version that counts, or of the new one if there's
    // no other. Never of the one in the folder of this program, because that may be gone after an
    // installation.
    let connect = || {
        let host = host_program(&place, &versions.folder(version));
        Link::connect_here(place.clone(), Some(host))
    };
    let runs_now = async || {
        // The supervisor does that, too. But whoever has asked for it needs them next.
        by_hand::put_launchers(&place).await?;
        say(&version.name, "works", how.json, "Sepulkit runs now.")
    };
    let running = match running {
        // Somebody may have started it since.
        Running::Nothing => match Link::connect_here(place.clone(), None).await {
            Ok(link) => Some(version_of(&place, &link).await?),
            Err(_) => None,
        },
        Running::Host(running) => Some(running),
    };
    let Some(running) = running else {
        // There's nobody who could hand over to it.
        by_hand::put(&place, version).await?;
        connect().await?;
        return runs_now().await;
    };
    // Whoever installs Sepulkit once more may do it because these are gone.
    by_hand::put_launchers(&place).await?;
    if running.name == version.name {
        let words = "This version is running already, so nothing has changed.";
        return say(&version.name, "works", how.json, words);
    }
    keep(&place, &versions, &running).await;

    let session = own_session();
    // The change waits for the end of this step, so an agent can't wait for the change.
    let is_agent = session.is_some() || env::var_os(AGENT_MARK).is_some();
    let mut link = connect().await?;
    let now = link.host().running.as_ref();
    if now.is_some_and(|now| now.name == version.name) {
        // Somebody has removed the last one since.
        return runs_now().await;
    }
    let mut wish = Change {
        to: &version.name,
        session,
        at_once: how.at_once,
        is_way_back: false,
        after: how.is_compared.then_some(running.name),
    };
    let id = loop {
        match wish.ask(&mut link).await? {
            Answer::Coming(id) => break id,
            Answer::Overtaken(by) => {
                let other = versions.manifest(&Version::named(&*by)).unwrap_or_default();
                compare(&RunningVersion {
                    name: by.clone(),
                    about: other.about,
                    is_release: other.is_release,
                    source: other.source.map(|source| source.display().to_string()),
                    branch: other.branch,
                    commit: other.commit,
                    has_changes: other.has_changes,
                    ..RunningVersion::default()
                })
                .await?;
                wish.after = Some(by);
            }
        }
    };
    drop(link);
    if is_agent || !how.waits {
        let words = match is_agent {
            true => {
                "Sepulkit changes to it now, and everything goes on in it by itself. That includes \
                 this conversation, so just end this step. At the next one, you hear whether it has \
                 worked."
            }
            false => "Sepulkit changes to it now.",
        };
        return say(&version.name, "requested", how.json, words);
    }
    follow(&place, id, version, how.json).await
}

/// How far this version is, for a person or for a script.
pub fn say(version: &str, state: &str, json: bool, words: &str) -> Result<()> {
    match json {
        true => print_json(&json!({ "version": version, "state": state })),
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
                "The agents finish what they're doing. If that takes too long, `sepulkit versions \
                 interrupt` ends it."
            }
            Progress::Changing => "Changing...",
        });
    };
    let end = by_hand::wait(place, id, show).await?;
    if let Some(problem) = end.problem {
        return Err(format!("It's still the version {}. {problem}", end.version));
    }
    let words = match end.is_on_probation {
        true => {
            "Sepulkit is the new version now. It's on probation for a moment: if it fails, the last \
             one comes back."
        }
        false => "Sepulkit is the new version now.",
    };
    say(&version.name, "works", json, words)
}

/// What runs at the moment.
pub enum Running {
    /// There's no version yet, or none that starts.
    Nothing,
    Host(RunningVersion),
}

pub async fn running(place: &Place, versions: &Versions) -> Result<Running> {
    let is_agent = env::var_os(AGENT_MARK).is_some();
    let own = place::own_folder().filter(|own| is_agent && *own != place.folder);
    if let Some(own) = own {
        // It may want that, for a test. But more likely, a test before this one has left it behind.
        note(&format!(
            "! `SEPULKIT_FOLDER` is {} in this shell, so this isn't about the Sepulkit that you run in. \
             That one is in {}.",
            place.folder.display(),
            own.display()
        ));
    }
    let state = state::read(&versions.state()).ok().flatten();
    let is_there = state.is_some_and(|state| state.current.is_some());
    // If it's only not running at the moment, it still has to hand over. Then nothing that this
    // version can do gets lost, and there's one to go back to.
    let host = match own_folder() {
        Ok(own) if is_there => Some(host_program(place, &own)),
        _ => None,
    };
    match Link::connect_here(place.clone(), host).await {
        Ok(link) => version_of(place, &link).await.map(Running::Host),
        Err(problem) => {
            if is_there {
                note(&format!(
                    "! The last version doesn't start any more. {problem}"
                ));
            }
            Ok(Running::Nothing)
        }
    }
}

/// The version of a host that has answered. Fails if that isn't the one of this folder, because then
/// the new version would go somewhere where nobody looks for it.
async fn version_of(place: &Place, link: &Link) -> Result<RunningVersion> {
    let host = link.host();
    let Some(running) = host.running.clone() else {
        // Nobody looks after it, or it's from before there was somebody who did.
        let service = match cfg!(target_os = "linux") {
            true => ", or `systemctl --user stop sepulkit-host.service` if it's a service",
            false => "",
        };
        return Err(format!(
            "The Sepulkit that runs now can't change to another version by itself, so it has to end \
             first. `sepulkit stop-host` does that{service}. Then try again."
        ));
    };
    let start = Instant::now();
    loop {
        let state = state::read(&Versions::of(&place.folder).state());
        let state = state.ok().flatten().unwrap_or_default();
        let hosts = state.active.iter().chain(&state.candidate);
        let mut processes = hosts.filter_map(|host| host.process);
        if processes.any(|process| process.number == host.identity.process) {
            return Ok(running);
        }
        // It may just have taken over.
        if start.elapsed() > PATIENCE {
            return Err(format!(
                "The Sepulkit that answers doesn't belong to {}. `SEPULKIT_FOLDER` and `SEPULKIT_PIPE` lead \
                 to two different ones in this shell. Without both of them, `sepulkit` finds its own.",
                place.folder.display()
            ));
        }
        sleep(Duration::from_millis(100)).await;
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
    pub fn has_desktop(&self, versions: &Versions) -> bool {
        let folder = self.folder(versions);
        let has_one = |folder: PathBuf| program::path(&folder, program::DESKTOP).is_file();
        cfg!(windows) || folder.is_some_and(has_one)
    }

    /// A program of this version that isn't among the new ones.
    fn missing(&self, versions: &Versions, new: &[Source]) -> Option<&'static str> {
        let folder = self.folder(versions)?;
        let is_missing = |program: &&str| {
            let name = program::file_name(program);
            folder.join(&name).is_file() && !new.iter().any(|source| source.name == name)
        };
        program::ALL.into_iter().find(is_missing)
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
    let names = program::ALL.map(program::file_name).into_iter();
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
