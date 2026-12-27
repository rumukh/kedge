//! What the supervisor remembers: which version counts, and how far a change is.
//!
//! It's saved before each step, so whoever is killed when, the next supervisor knows how to go on.
//!
//! The file has two places of the same size, and each new state goes into the older one. So the
//! last state is always there, also if the power fails while the next one is written. Nothing has
//! to be renamed, which a virus scanner could keep us from, and no new room is needed, so it even
//! works when the disk is full. Anybody can read it at any time.

use std::{
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::files::retry;

/// The size of each of the two places, in bytes.
const PLACE: usize = 64 * 1024;

const MARK: &str = "kedge-state";

/// So many outcomes are kept.
pub const MOST_ENDED: usize = 10;

/// Everything that's remembered. It's stored, so it may only grow. An older version keeps what it
/// doesn't know.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct State {
    /// The version that counts. A new one only gets here when its probation is over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<Version>,
    /// Since when it counts, in milliseconds since 1970.
    pub since: u64,
    /// Those that counted before, the latest first. Kedge can go back to all of them.
    pub before: Vec<Version>,
    /// The version of the supervisor that runs. It's the current one, or will be soon, unless that
    /// one's supervisor doesn't work.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supervisor: Option<Version>,
    /// Changes that somebody wants after the one that's going on.
    pub waiting: Vec<Request>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<Change>,
    /// How the last changes have ended, the latest last.
    pub ended: Vec<Outcome>,
    /// The host that has the sessions, or gets them next.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<Known>,
    /// The host of the new version during a change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<Known>,
    /// The supervisor that has written this. `None` if everything has ended in an orderly way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process: Option<Process>,
    /// What only a newer version knows.
    #[serde(flatten)]
    pub more: Map<String, Value>,
}

/// One that's in the folder for versions only has a name. One that runs somewhere else, such as in
/// `target/release`, has a folder, too.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
}

/// Somebody wants another version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub id: Uuid,
    pub to: Version,
    /// Stops commands that are running, instead of waiting for them.
    #[serde(default)]
    pub at_once: bool,
}

/// A change that's going on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub request: Request,
    pub from: Version,
    pub stage: Stage,
    /// Why it goes back. Only at the last stage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// How often the new version was started to take over.
    #[serde(default)]
    pub tries: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    /// The old host starts nothing new and waits for what's running.
    Pausing,
    /// The old host closes everything and ends.
    Leaving,
    /// The new host opens the sessions.
    TakingOver,
    /// The new host works, and is watched.
    Probation,
    /// The new version is out. As soon as its host is gone, the old one goes on.
    GoingBack,
    /// Comes first. The new version shows that it can start, and the old one works on.
    // Also stands for anything that only a newer version knows. Then the check starts over, which
    // never does any harm.
    #[serde(other)]
    Checking,
}

/// How a change has ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    /// The one of the request.
    pub id: Uuid,
    pub from: Version,
    pub to: Version,
    /// Why the old version is back, or why the new one never got its turn. `None` if the new one
    /// counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// The new version was fine at first. Its trouble only came later.
    #[serde(default)]
    pub was_fine: bool,
    /// In milliseconds since 1970.
    pub at: u64,
}

/// A host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Known {
    /// Saved before it's started. So a host that nobody has written down can't exist.
    pub instance: Uuid,
    pub version: Version,
    /// `None` while it's just being started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<Process>,
}

/// A process. The system gives a number to others when it's free again, so there's the time of the
/// start, too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Process {
    pub number: u32,
    /// In whatever unit the system has for it.
    pub started: u64,
}

impl Version {
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            folder: None,
        }
    }
}

/// In milliseconds since 1970.
pub fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as u64)
}

/// The file, for the one supervisor that may change it.
pub struct StateFile {
    file: File,
    number: u64,
}

impl StateFile {
    /// Creates the file if it's new. One that nobody can read any more is put aside.
    pub fn open(path: &Path) -> io::Result<(Self, Option<State>)> {
        let content = match retry(|| fs::read(path)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            content => Some(content?),
        };
        let newest = content.as_deref().and_then(newest);
        if newest.is_none() {
            if content.is_some_and(|content| !content.trim_ascii().is_empty()) {
                tracing::error!("{} is damaged, so it's put aside", path.display());
                retry(|| fs::rename(path, path.with_extension("damaged")))?;
            }
            create(path)?;
        }
        let file = retry(|| OpenOptions::new().read(true).write(true).open(path))?;
        let (number, state) = newest.unzip();
        let number = number.unwrap_or(0);
        Ok((Self { file, number }, state))
    }

    /// It's on the disk when this returns. If it fails, the state from before still counts.
    pub fn save(&mut self, state: &State) -> io::Result<()> {
        let number = self.number + 1;
        let content = write(number, state)?;
        let place = (number % 2) * PLACE as u64;
        self.file.seek(SeekFrom::Start(place))?;
        self.file.write_all(&content)?;
        self.file.sync_data()?;
        self.number = number;
        Ok(())
    }
}

/// The last state. `None` if there's none yet, or if nobody can read it.
pub fn read(path: &Path) -> io::Result<Option<State>> {
    let mut content = Vec::new();
    match retry(|| File::open(path)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        file => file?.read_to_end(&mut content)?,
    };
    Ok(newest(&content).map(|(_, state)| state))
}

fn create(path: &Path) -> io::Result<()> {
    let new = path.with_extension("new");
    let mut file = retry(|| File::create(&new))?;
    file.write_all(&[b' '; 2 * PLACE])?;
    file.sync_all()?;
    drop(file);
    retry(|| fs::rename(&new, path))
}

fn write(number: u64, state: &State) -> io::Result<Vec<u8>> {
    let mut state = state.clone();
    loop {
        let json = serde_json::to_string(&state)?;
        let sum = sum(number, json.as_bytes());
        let mut content = format!("{MARK} {number} {} {sum}\n{json}", json.len()).into_bytes();
        if content.len() < PLACE {
            content.resize(PLACE - 1, b' ');
            content.push(b'\n');
            return Ok(content);
        }
        // Old outcomes are the least important part, and the only one that can get long.
        if state.ended.is_empty() {
            return Err(io::Error::other("there's too much to remember"));
        }
        state.ended.remove(0);
    }
}

fn newest(content: &[u8]) -> Option<(u64, State)> {
    let states = content.chunks(PLACE).filter_map(parse);
    states.max_by_key(|(number, _)| *number)
}

fn parse(place: &[u8]) -> Option<(u64, State)> {
    let end = place.iter().position(|byte| *byte == b'\n')?;
    let (head, rest) = (str::from_utf8(&place[..end]).ok()?, &place[end + 1..]);
    let mut head = head.split(' ');
    if head.next()? != MARK {
        return None;
    }
    let number = head.next()?.parse().ok()?;
    let json = rest.get(..head.next()?.parse().ok()?)?;
    if head.next()? != sum(number, json) {
        return None;
    }
    Some((number, serde_json::from_slice(json).ok()?))
}

fn sum(number: u64, json: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(number.to_le_bytes());
    hash.update(json);
    let hash = hash.finalize();
    hash[..16].iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn state(name: &str) -> State {
        State {
            current: Some(Version::named(name)),
            ..State::default()
        }
    }

    fn outcome(problem: &str) -> Outcome {
        Outcome {
            id: Uuid::nil(),
            from: Version::named("a"),
            to: Version::named("b"),
            problem: Some(problem.into()),
            was_fine: false,
            at: 1,
        }
    }

    #[test]
    fn the_last_state_counts_whatever_happens_to_the_next_one() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("state");
        assert_eq!(read(&path).unwrap(), None);
        let (mut file, found) = StateFile::open(&path).unwrap();
        assert_eq!((found, read(&path).unwrap()), (None, None));
        for name in ["one", "two", "three"] {
            file.save(&state(name)).unwrap();
            assert_eq!(read(&path).unwrap(), Some(state(name)));
        }
        drop(file);
        let whole = fs::read(&path).unwrap();
        assert_eq!(whole.len(), 2 * PLACE);

        // The power fails while "three" is written, at any point.
        let (before, last) = (&whole[..PLACE], &whole[PLACE..]);
        assert_eq!(parse(before).unwrap().1, state("two"));
        let old = write(1, &state("one")).unwrap();
        let end = last.iter().rposition(|byte| *byte == b'}').unwrap() + 1;
        for written in (0..end).step_by(7).chain([end - 1]) {
            let torn = [&last[..written], &old[written..]].concat();
            fs::write(&path, [before, &torn].concat()).unwrap();
            let found = read(&path).unwrap();
            assert_eq!(found, Some(state("two")), "after {written} bytes");
        }

        // And it goes on from there.
        let (mut file, found) = StateFile::open(&path).unwrap();
        assert_eq!(found, Some(state("two")));
        file.save(&state("four")).unwrap();
        assert_eq!(read(&path).unwrap(), Some(state("four")));
    }

    #[test]
    fn a_damaged_file_is_put_aside() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("state");
        fs::write(&path, "nothing that anybody knows").unwrap();
        let (mut file, found) = StateFile::open(&path).unwrap();
        assert_eq!(found, None);
        assert!(folder.path().join("state.damaged").exists());
        file.save(&state("one")).unwrap();
        assert_eq!(read(&path).unwrap(), Some(state("one")));
    }

    #[test]
    fn an_older_version_keeps_what_a_newer_one_has_written() {
        let newer = json!({
            "current": { "name": "a", "mood": "fine" },
            "change": {
                "request": { "id": Uuid::nil(), "to": { "name": "b" }, "why": "fun" },
                "from": { "name": "a" },
                "stage": "dreaming",
            },
            "dreams": [1, 2],
        });
        let read: State = serde_json::from_value(newer).unwrap();
        let change = read.change.as_ref().unwrap();
        assert_eq!((change.stage, change.tries), (Stage::Checking, 0));
        let written = serde_json::to_value(&read).unwrap();
        assert_eq!(written["dreams"], json!([1, 2]));
    }

    #[test]
    fn there_is_always_room_for_what_matters() {
        let mut full = state("one");
        full.ended = (0..MOST_ENDED)
            .map(|_| outcome(&"x".repeat(10_000)))
            .collect();
        let (_, kept) = parse(&write(1, &full).unwrap()).unwrap();
        assert_eq!(kept.current, full.current);
        assert!(!kept.ended.is_empty() && kept.ended.len() < MOST_ENDED);
    }
}
