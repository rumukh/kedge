//! Where Copilot keeps its sessions.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use memchr::memmem;
use sepulkit_core::{id::SessionId, time::Timestamp};
use sepulkit_store::SessionInfo;
use serde::{Deserialize, Serialize};

use crate::{
    Project, Source,
    database::{self, App, Details},
    event::parse_time,
    files::read_small,
    names::first_id,
    starters::Said,
    workspace,
};

pub(crate) const SESSIONS: &str = "session-state";
/// Sessions that don't belong to a project have their folders in here.
const CHATS: &str = "chats";
const LOG: &str = "events.jsonl";

/// Whoever has only just started a session may not have said anything yet. Logs up to this size
/// are searched for a prompt before they're listed.
const SMALL: u64 = 256 * 1024;

/// Sessions of these programs aren't conversations of the user.
const NOT_LISTED: [&str; 1] = ["sepulkit"];

/// The program with which the user has started a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Client {
    /// The GitHub Copilot desktop app.
    Desktop,
    /// The Copilot CLI.
    Cli,
    #[serde(other)]
    Other,
}

impl Client {
    /// By what's in `workspace.yaml`.
    pub(crate) fn of(name: &str) -> Self {
        match name {
            "github/autopilot" => Self::Desktop,
            "github/cli" => Self::Cli,
            _ => Self::Other,
        }
    }
}

/// A session, as far as one can know it without reading its log.
#[derive(Clone, Debug)]
pub(crate) struct Listed {
    /// Its name in Copilot. Usually a UUID, but programs can choose any other.
    pub name: String,
    pub place: PathBuf,
    /// Empty if nobody has given it one.
    pub title: String,
    pub folder: PathBuf,
    pub created: Timestamp,
    pub changed: Timestamp,
    pub is_archived: bool,
    pub client: Client,
    pub stamp: Stamp,
    /// The session that this one started as a copy of.
    pub copy_of: Option<String>,
    pub project: Option<Project>,
    pub is_chat: bool,
    pub started_by: Said,
    /// Something couldn't be read this time, so the title and the folder may be wrong.
    pub is_uncertain: bool,
}

impl Listed {
    /// What's known about an imported session without looking at it. Only the stamp is missing.
    pub fn known(place: PathBuf, source: Source, info: &SessionInfo) -> Self {
        Self {
            name: source.name,
            place,
            title: source.title,
            folder: info.folder.clone(),
            created: info.created,
            changed: info.changed,
            is_archived: source.is_archived,
            client: source.client,
            stamp: Stamp::default(),
            copy_of: source.copy_of,
            project: source.project,
            is_chat: source.is_chat,
            started_by: Said::Nothing,
            is_uncertain: source.is_uncertain,
        }
    }
}

/// Tells whether a log has changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    /// In bytes.
    pub(crate) size: u64,
    pub(crate) modified: Timestamp,
}

impl Stamp {
    pub(crate) fn of(place: &Path) -> io::Result<Self> {
        let log = fs::metadata(place.join(LOG))?;
        Ok(Self {
            size: log.len(),
            modified: log.modified().map(Into::into).unwrap_or_default(),
        })
    }
}

/// The folder of the user's Copilot programs, if there is one.
pub fn home() -> Option<PathBuf> {
    let moved = std::env::var_os("COPILOT_HOME").filter(|home| !home.is_empty());
    let home = moved.map_or_else(
        || Some(std::env::home_dir()?.join(".copilot")),
        |it| Some(it.into()),
    );
    home.filter(|home| home.join(SESSIONS).is_dir())
}

/// A path the way most programs write it, so that the same folder always has the same name.
///
/// On Windows, the desktop app puts `\\?\` in front of many paths. That's only needed for very long
/// ones, and not every program can work in such a folder. Others write the drive with a small letter.
pub(crate) fn plain(path: &str) -> String {
    const LONGEST: usize = 259;
    let has_drive = |path: &str| {
        let [letter, b':', b'\\' | b'/', ..] = path.as_bytes() else {
            return false;
        };
        letter.is_ascii_alphabetic()
    };
    let short = path.strip_prefix(r"\\?\");
    let short = short.filter(|short| has_drive(short) && short.len() <= LONGEST);
    let mut plain = short.unwrap_or(path).to_owned();
    if has_drive(&plain) {
        plain[..1].make_ascii_uppercase();
    }
    plain
}

/// Where everything about this session is.
pub(crate) fn place(home: &Path, name: &str) -> PathBuf {
    home.join(SESSIONS).join(name)
}

/// What Copilot keeps next to a log, as far as it could help an agent to go on. It isn't imported.
pub(crate) fn files_next_to(place: &Path) -> Vec<&'static str> {
    let has_entries = |name: &str, count: usize| {
        let entries = fs::read_dir(place.join(name));
        entries.is_ok_and(|entries| entries.take(count).count() == count)
    };
    let is_there = |name: &&str| match *name {
        "plan.md" => fs::metadata(place.join(name)).is_ok_and(|plan| plan.len() > 0),
        // Its table of contents is always there.
        "checkpoints" => has_entries(name, 2),
        _ => has_entries(name, 1),
    };
    let names = ["plan.md", "checkpoints", "files", "research"].into_iter();
    names.filter(is_there).collect()
}

/// Programs write titles with several lines, too.
pub(crate) fn first_line(title: &str) -> &str {
    let mut lines = title.lines().map(str::trim);
    lines.find(|line| !line.is_empty()).unwrap_or_default()
}

/// What's there at one moment.
pub(crate) struct Look {
    /// All sessions with a history, in no particular order.
    pub sessions: Vec<Listed>,
    /// All that the desktop app knows, also if they have no history. Empty if nobody can read that.
    pub in_app: HashSet<SessionId>,
    /// What couldn't be read, in words for the user.
    pub problems: Vec<String>,
}

/// `scratch` is a folder for short-lived files.
pub(crate) fn look(home: &Path, scratch: &Path) -> io::Result<Look> {
    let mut problems = Vec::new();
    let app = database::read(home, scratch);
    let is_uncertain = app.is_err();
    let App {
        sessions: known,
        projects,
        says_who,
    } = app.unwrap_or_else(|error| {
        tracing::warn!(%error, "couldn't read the titles of the Copilot app");
        problems.push(format!(
            "The titles from the Copilot app couldn't be read ({error}). Other names are shown \
             instead."
        ));
        App::default()
    });
    let folder = home.join(SESSIONS);
    let chats = PathBuf::from(plain(&home.join(CHATS).to_string_lossy()));
    let mut sessions = Vec::new();
    for entry in fs::read_dir(&folder)? {
        // A session can disappear at any moment.
        let Ok(entry) = entry else { continue };
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let details = known.get(&name);
        let started_by = details.and_then(|it| it.started_by.as_deref());
        let started_by = started_by.map(|by| {
            let title = known.get(by).and_then(|it| it.title.as_deref());
            Said::by(by, title)
        });
        let is_known = says_who && details.is_some();
        let details = details.cloned().unwrap_or_default();
        let found = look_at(name, entry.path(), details, &projects, is_uncertain);
        sessions.extend(found.map(|found| Listed {
            is_chat: found.project.is_none() && found.folder.starts_with(&chats),
            started_by: started_by.unwrap_or(match found.client {
                Client::Desktop if is_known => Said::Nobody,
                // The app can also know a session of the CLI, but not who has started that.
                _ => Said::Nothing,
            }),
            ..found
        }));
    }
    if !is_uncertain {
        let count = sessions
            .iter()
            .filter(|session| session.is_uncertain)
            .count();
        if count > 0 {
            problems.push(format!(
                "Copilot's notes about {count} of the sessions couldn't be read, so their folder \
                 may be missing."
            ));
        }
    }
    Ok(Look {
        sessions,
        in_app: known.keys().map(|name| first_id(name)).collect(),
        problems,
    })
}

/// `None` if there's nothing to import.
fn look_at(
    name: String,
    place: PathBuf,
    details: Details,
    projects: &HashMap<String, Project>,
    is_uncertain: bool,
) -> Option<Listed> {
    let stamp = Stamp::of(&place).ok()?;
    let about = about(&place);
    let is_uncertain = is_uncertain || about.is_err();
    let about = about.unwrap_or_default();
    let about = |name: &str| about.get(name).filter(|text| !text.is_empty());
    let client = about("client_name").map_or("", String::as_str);
    if NOT_LISTED.contains(&client) || !has_prompt(&place, stamp) {
        return None;
    }
    let time = |name| parse_time(about(name)?);
    let started = || fs::metadata(&place).ok()?.created().ok();
    let title = details.title.as_ref().or_else(|| about("name"));
    let repository = about("repository");
    let of_app = || projects.get(&repository?.to_lowercase()).cloned();
    // Without the app, nobody says where the main checkout is.
    let of_folder = || {
        let folder = PathBuf::from(plain(about("git_root")?));
        let name = repository.and_then(|name| name.rsplit('/').next().map(str::to_owned));
        let name = name.or_else(|| Some(folder.file_name()?.to_string_lossy().into_owned()))?;
        Some(Project { folder, name })
    };
    let project = details.project.clone();
    Some(Listed {
        project: project.or_else(of_app).or_else(of_folder),
        title: title.map_or("", |title| first_line(title)).to_owned(),
        folder: about("cwd").map(|it| plain(it).into()).unwrap_or_default(),
        created: details
            .created
            .or_else(|| time("created_at"))
            .unwrap_or_else(|| started().unwrap_or_else(SystemTime::now).into()),
        changed: details
            .changed
            .map_or(stamp.modified, |changed| changed.min(stamp.modified)),
        is_archived: details.is_archived,
        client: Client::of(client),
        stamp,
        copy_of: details.copy_of,
        is_chat: false,
        started_by: Said::Nothing,
        is_uncertain,
        name,
        place,
    })
}

/// What's in `workspace.yaml`. Empty if that isn't there.
pub(crate) fn about(place: &Path) -> io::Result<BTreeMap<String, String>> {
    match read_small(&place.join("workspace.yaml"), 1024 * 1024) {
        Ok(file) => Ok(workspace::parse(&String::from_utf8_lossy(&file))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => {
            tracing::warn!(%error, "couldn't read what Copilot says about a session");
            Err(error)
        }
    }
}

fn has_prompt(place: &Path, stamp: Stamp) -> bool {
    if stamp.size > SMALL {
        return true;
    }
    // If it has grown in the meantime, there's certainly something in it.
    let log = read_small(&place.join(LOG), SMALL);
    log.is_ok_and(|log| {
        ["\"user.message\"", "\"session.journal_link\""]
            .iter()
            .any(|kind| memmem::find(&log, kind.as_bytes()).is_some())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_always_has_the_same_name() {
        let long = format!(r"\\?\C:\{}", "x".repeat(300));
        for (path, expected) in [
            (r"\\?\C:\work\app", r"C:\work\app"),
            (r"c:\work", r"C:\work"),
            (r"\\?\d:\work", r"D:\work"),
            // This one doesn't work without it.
            (&long, &long),
            (r"\\?\UNC\server\share", r"\\?\UNC\server\share"),
            (r"\\server\share", r"\\server\share"),
            ("/home/me/c:", "/home/me/c:"),
            ("c:", "c:"),
            ("", ""),
        ] {
            assert_eq!(plain(path), expected);
        }
    }
}
