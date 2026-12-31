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

use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::files::retry;

/// The size of each of the two places, in bytes.
const PLACE: usize = 64 * 1024;

const MARK: &str = "sepulkit-state";

/// So many outcomes are kept.
pub const MOST_ENDED: usize = 10;

/// So many earlier versions are remembered. Fewer are kept on the disk.
const MOST_BEFORE: usize = 10;

/// The problem of a change that somebody has undone.
pub const WANTED_BACK: &str = "Somebody wanted the old version back.";

/// The same for one that never got its turn.
pub const TOO_LATE: &str = "Somebody went back to an earlier version before it was its turn.";

/// The same for one that was on its way when Sepulkit didn't work any more.
const REPLACED: &str =
    "Sepulkit didn't run any more, and then somebody brought in another version.";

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
    /// Those that counted before, the latest first. If somebody has gone back, the later ones are at the
    /// end. Sepulkit can go back to all of them.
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
    /// Wishes about a change that somebody else had wanted, the latest last.
    pub echoes: Vec<Echo>,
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
    /// Doesn't wait for anything that's running. What the next host can't take is stopped.
    #[serde(default)]
    pub at_once: bool,
    /// Somebody goes back to it. Otherwise it's something new, also if it has counted before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_way_back: bool,
}

/// A change that's going on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub request: Request,
    pub from: Version,
    #[serde(deserialize_with = "or_default")]
    pub stage: Stage,
    /// Why it goes back. Only at the last stage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// It goes back because somebody wants that.
    #[serde(default)]
    pub is_wanted: bool,
    /// How often the new version was gone without anyone seeing why. If this undoes something, also
    /// if somebody has.
    #[serde(default)]
    pub tries: u32,
    /// The new version has worked for a moment at least.
    #[serde(default)]
    pub has_worked: bool,
    /// This one undoes the change before it, for this reason. Whoever wanted that one hears it. The
    /// version to go back to has counted until then. So it needs no check and no probation: it counts
    /// again as soon as the other one is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undoes: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    #[default]
    #[serde(other)]
    Checking,
}

/// For something that a newer version may have more to say about than this one can read.
/// `#[serde(other)]` only helps if that's a single word.
pub(crate) fn or_default<'de, D, T>(from: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + DeserializeOwned,
{
    let value = Value::deserialize(from)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// Somebody has wanted what was on its way already, or has undone it. So this wish ends together
/// with that change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Echo {
    pub id: Uuid,
    /// The request of the change.
    pub of: Uuid,
    pub is_undo: bool,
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
    /// The new version has worked for a moment at least, so agents may have done something in it.
    #[serde(default)]
    pub has_worked: bool,
    /// Nothing is wrong with the new version. Somebody just didn't want it any more.
    #[serde(default)]
    pub is_wanted: bool,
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
    /// Where it takes over commands, as soon as it has said so. The next supervisor may need that
    /// before it hears it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takes_commands: Option<PathBuf>,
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

impl Request {
    /// Whether this is what somebody means who wants to go back to the version with this name, or just
    /// back.
    pub(crate) fn leads_back(&self, to: Option<&str>) -> bool {
        to.map_or(self.is_way_back, |name| self.to.name == name)
    }
}

impl Change {
    /// The new version doesn't work yet.
    pub fn is_early(&self) -> bool {
        use Stage::{Checking, Leaving, Pausing, TakingOver};
        matches!(self.stage, Checking | Pausing | Leaving | TakingOver)
    }

    /// The old host hasn't been told to end, so the new one has nothing from it yet.
    pub fn is_open(&self) -> bool {
        matches!(self.stage, Stage::Checking | Stage::Pausing)
    }
}

impl State {
    /// From now on, this version counts, and the last one is the first to go back to.
    pub fn count(&mut self, version: &Version, at: u64) {
        self.since = at;
        let last = self.current.replace(version.clone());
        self.before.retain(|it| it != version);
        self.before.splice(..0, last);
        self.before.truncate(MOST_BEFORE);
    }

    /// The same if somebody goes back to it. Then all of them are in a ring, and this only turns it: the
    /// later ones go to the end. So whoever goes back again and again gets to each of them.
    fn count_again(&mut self, version: &Version, at: u64) {
        let Some(place) = self.before.iter().position(|it| it == version) else {
            return self.count(version, at);
        };
        self.since = at;
        let last = self.current.replace(version.clone());
        let mut later: Vec<_> = self.before.drain(..=place).collect();
        later.pop();
        self.before.extend(last.into_iter().chain(later));
        self.before.truncate(MOST_BEFORE);
    }

    /// This version only counts until the last one is back, see [`Change::undoes`]. So that one stays
    /// the first to go back to.
    pub(crate) fn count_for_now(&mut self, version: &Version, at: u64) {
        self.since = at;
        let last = self.current.replace(version.clone());
        self.before.splice(..0, last);
    }

    /// From now on, the version that a change leads to counts. If this undoes the last change, all is
    /// as if the other version had never counted, except that whoever has brought it hears why it had
    /// to go. If nobody knows any more who that was, the outcome gets this ID.
    pub(crate) fn arrive(&mut self, change: &Change, at: u64, id: Uuid) {
        let to = &change.request.to;
        let Some(reason) = &change.undoes else {
            return match change.request.is_way_back {
                true => self.count_again(to, at),
                false => self.count(to, at),
            };
        };
        self.since = at;
        self.current = Some(to.clone());
        self.before.retain(|version| version != to);
        self.had_to_go(to.clone(), change.from.clone(), reason.clone(), at, id);
    }

    /// What runs, for whoever looks at it, and what comes before that. A version on probation doesn't
    /// count yet, but it's the one that everybody is working with.
    pub fn in_use(&self) -> (Option<&Version>, Vec<&Version>) {
        let new = self.change.as_ref();
        let new = new.filter(|change| change.stage == Stage::Probation);
        let current = new.map(|change| &change.request.to);
        let last = new.map(|change| &change.from);
        let current = current.or(self.current.as_ref());
        let before = self.before.iter().filter(|it| Some(*it) != last);
        let before = last.into_iter().chain(before);
        (current, before.filter(|it| Some(*it) != current).collect())
    }

    /// How this wish has ended. `Some(None)` if all is well. The error is for the user.
    pub fn end_of(&self, id: Uuid) -> Option<Option<String>> {
        let ended = |id: Uuid| {
            let mut ended = self.ended.iter().rev();
            ended.find(|outcome| outcome.id == id)
        };
        if let Some(outcome) = ended(id) {
            return Some(outcome.problem.clone());
        }
        let echo = self.echoes.iter().find(|echo| echo.id == id)?;
        let outcome = ended(echo.of)?;
        Some(match (echo.is_undo, &outcome.problem) {
            (false, problem) => problem.clone(),
            (true, Some(_)) => None,
            (true, None) => Some("The new version counted already.".into()),
        })
    }

    pub fn has_heard_of(&self, id: Uuid) -> bool {
        let change = self.change.iter().map(|change| change.request.id);
        let waiting = self.waiting.iter().map(|request| request.id);
        let ended = self.ended.iter().map(|outcome| outcome.id);
        let echoes = self.echoes.iter().map(|echo| echo.id);
        let mut all = change.chain(waiting).chain(ended).chain(echoes);
        all.any(|it| it == id)
    }

    pub(crate) fn echo(&mut self, id: Uuid, of: Uuid, is_undo: bool) {
        self.echoes.push(Echo { id, of, is_undo });
        let surplus = self.echoes.len().saturating_sub(MOST_ENDED);
        self.echoes.drain(..surplus);
    }

    /// The earlier version with this name, or the last one. The error is for the user.
    pub fn find_before(&self, name: Option<&str>) -> Result<Version, String> {
        let is_it = |version: &&Version| name.is_none_or(|name| version.name == name);
        let version = self.before.iter().find(is_it).cloned();
        version.ok_or_else(|| match name {
            Some(name) => format!("There's no earlier version with the name \"{name}\"."),
            None => "There's no version before this one.".into(),
        })
    }

    /// Goes back to an earlier version while nothing is running at all. Returns the version that
    /// counts now. The error is for the user.
    pub fn go_back(&mut self, to: Option<&str>, at: u64) -> Result<Version, String> {
        let is_it = |version: &Version| to.is_none_or(|to| version.name == to);
        let change = self.change.take();
        // It may have been on its way back already.
        let was_right = change
            .as_ref()
            .is_some_and(|change| change.request.leads_back(to));
        let from = change.as_ref().map(|change| &change.from);
        let version = match from.filter(|from| was_right || is_it(from)) {
            Some(_) => None,
            None => Some(self.find_before(to)?),
        };
        if let Some(change) = &change {
            self.remember(Outcome {
                id: change.request.id,
                from: change.from.clone(),
                to: change.request.to.clone(),
                problem: (!was_right).then(|| WANTED_BACK.into()),
                was_fine: false,
                has_worked: change.has_worked,
                is_wanted: !was_right,
                at,
            });
        }
        match (version, change) {
            (Some(version), _) => self.count_again(&version, at),
            (None, Some(change)) if was_right => self.arrive(&change, at, Uuid::new_v4()),
            _ => {}
        }
        let current = self.current.clone().ok_or("There's no version at all.")?;
        // It was about to go, and it had counted before. Now it stays.
        self.before.retain(|version| *version != current);
        for request in std::mem::take(&mut self.waiting) {
            self.remember(Outcome {
                id: request.id,
                from: current.clone(),
                to: request.to,
                problem: Some(TOO_LATE.into()),
                was_fine: false,
                has_worked: false,
                is_wanted: true,
                at,
            });
        }
        (self.active, self.candidate) = (None, None);
        Ok(current)
    }

    /// Makes any version count while nothing is running at all.
    pub fn put(&mut self, version: &Version, at: u64) {
        let from = self.current.clone().unwrap_or_else(|| version.clone());
        let change = self.change.take();
        let change = change.map(|it| (it.from, it.request, it.has_worked));
        let waiting = std::mem::take(&mut self.waiting).into_iter();
        let waiting = waiting.map(|request| (from.clone(), request, false));
        for (from, request, has_worked) in change.into_iter().chain(waiting) {
            self.remember(Outcome {
                id: request.id,
                from,
                to: request.to,
                problem: Some(REPLACED.into()),
                was_fine: false,
                has_worked,
                is_wanted: false,
                at,
            });
        }
        if self.current.as_ref() != Some(version) {
            self.count(version, at);
        }
        (self.active, self.candidate) = (None, None);
        self.supervisor = None;
    }

    /// Remembers that a version had to go which counted already. Whoever has brought it hears about it,
    /// instead of what was true until now. If nobody knows any more who that was, the outcome gets this
    /// ID.
    pub(crate) fn had_to_go(
        &mut self,
        good: Version,
        bad: Version,
        problem: String,
        at: u64,
        id: Uuid,
    ) {
        // Clients show the latest one, and this says the most.
        let last = self.ended.iter().map(|outcome| outcome.at).max();
        let is_it = |outcome: &Outcome| outcome.to == bad && outcome.problem.is_none();
        let came = self.ended.iter().rposition(is_it);
        let came = came.map(|place| self.ended.remove(place));
        self.remember(Outcome {
            id: came.map_or(id, |came| came.id),
            from: good,
            to: bad,
            is_wanted: problem == WANTED_BACK,
            problem: Some(problem),
            was_fine: true,
            has_worked: true,
            at: last.map_or(at, |last| at.max(last + 1)),
        });
    }

    pub fn remember(&mut self, outcome: Outcome) {
        self.ended.push(outcome);
        let surplus = self.ended.len().saturating_sub(MOST_ENDED);
        self.ended.drain(..surplus);
    }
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

    fn before(state: &State) -> Vec<&str> {
        state.before.iter().map(|it| &*it.name).collect()
    }

    fn outcome(problem: &str) -> Outcome {
        Outcome {
            id: Uuid::nil(),
            from: Version::named("a"),
            to: Version::named("b"),
            problem: Some(problem.into()),
            was_fine: false,
            has_worked: false,
            is_wanted: false,
            at: 1,
        }
    }

    #[test]
    fn a_newer_version_can_write_down_more() {
        let version = |name: &str| json!({ "name": name });
        let request = json!({ "id": Uuid::nil(), "to": version("b"), "color": "red" });
        for stage in [json!("dreaming"), json!({ "dreaming": { "of": "sheep" } })] {
            let change = json!({ "request": request, "from": version("a"), "stage": stage });
            let state = json!({ "current": version("a"), "change": change, "mood": "good" });
            let state: State = serde_json::from_value(state).unwrap();
            assert_eq!(state.current, Some(Version::named("a")));
            assert_eq!(state.change.unwrap().stage, Stage::Checking);
        }
    }

    #[test]
    fn a_version_on_probation_is_the_one_in_use() {
        let mut state = state("b");
        state.before = ["a", "c"].map(Version::named).into();
        let names = |state: &State| {
            let (current, before) = state.in_use();
            let before: Vec<_> = before.iter().map(|it| it.name.clone()).collect();
            (current.unwrap().name.clone(), before)
        };
        let mut change = Change {
            request: Request {
                id: Uuid::nil(),
                to: Version::named("c"),
                at_once: false,
                is_way_back: false,
            },
            from: Version::named("b"),
            stage: Stage::Pausing,
            problem: None,
            is_wanted: false,
            tries: 0,
            has_worked: false,
            undoes: None,
        };
        state.change = Some(change.clone());
        assert_eq!(names(&state), ("b".into(), vec!["a".into(), "c".into()]));
        change.stage = Stage::Probation;
        state.change = Some(change);
        assert_eq!(names(&state), ("c".into(), vec!["b".into(), "a".into()]));
    }

    #[test]
    fn going_back_again_and_again_leads_to_every_version() {
        let mut state = state("a");
        for name in ["b", "c", "d"] {
            state.count(&Version::named(name), 0);
        }
        let mut names = Vec::new();
        for _ in 0..4 {
            names.push(state.go_back(None, 0).unwrap().name);
        }
        assert_eq!(names, ["c", "b", "a", "d"]);
        assert_eq!(before(&state), ["c", "b", "a"]);
        assert!(state.go_back(Some("e"), 0).is_err());
        // A new one after going back comes first, whatever was in between.
        state.go_back(Some("b"), 0).unwrap();
        state.count(&Version::named("e"), 0);
        assert_eq!(before(&state), ["b", "a", "d", "c"]);
    }

    /// Something seems wrong, so the user goes back, tries it once more, and goes back again. It doesn't
    /// matter how the version comes in for the second time.
    #[test]
    fn a_second_try_doesnt_hide_the_last_version() {
        let mut state = state("0.6.4");
        for name in ["0.6.5", "0.7.0"] {
            state.count(&Version::named(name), 0);
        }
        assert_eq!(state.go_back(None, 0).unwrap().name, "0.6.5");
        let again = Version::named("0.7.0");
        let ways: [fn(&mut State, &Version); 3] = [
            |state, again| state.count(again, 0),
            |state, again| state.put(again, 0),
            |state, again| _ = state.go_back(Some(&again.name), 0).unwrap(),
        ];
        for way in ways {
            let mut state = state.clone();
            way(&mut state, &again);
            assert_eq!(before(&state), ["0.6.5", "0.6.4"]);
            for expected in ["0.6.5", "0.6.4", "0.7.0"] {
                assert_eq!(state.go_back(None, 0).unwrap().name, expected);
            }
        }
        // Even the version before can be something new. Then the last one was the later one.
        state.count(&again, 0);
        state.count(&Version::named("0.6.5"), 0);
        assert_eq!(before(&state), ["0.7.0", "0.6.4"]);
    }

    /// Everything has ended in the middle of a change. Whoever goes back then wants the version before
    /// the one that didn't work, wherever the change was going.
    #[test]
    fn going_back_also_works_in_the_middle_of_a_change() {
        let change = |from: &str, to: &str, undoes: Option<&str>| Change {
            request: Request {
                id: Uuid::max(),
                to: Version::named(to),
                at_once: false,
                is_way_back: undoes.is_some(),
            },
            from: Version::named(from),
            stage: Stage::Leaving,
            problem: None,
            is_wanted: false,
            tries: 0,
            has_worked: false,
            undoes: undoes.map(Into::into),
        };
        let state = |change| State {
            before: ["a", "b"].map(Version::named).into(),
            change: Some(change),
            ..state("c")
        };
        let end = |state: &State| state.end_of(Uuid::max()).unwrap();
        for to in [None, Some("c")] {
            let mut state = state(change("c", "d", None));
            assert_eq!(state.go_back(to, 5).unwrap().name, "c");
            assert_eq!(end(&state).as_deref(), Some(WANTED_BACK));
        }
        // It was on its way back already, and "c" was still on probation.
        for to in [None, Some("b")] {
            let mut state = state(change("c", "b", Some("It's all black.")));
            state.remember(Outcome {
                to: Version::named("c"),
                problem: None,
                ..outcome("")
            });
            assert_eq!(state.go_back(to, 5).unwrap().name, "b");
            assert_eq!(end(&state), None);
            let last = state.ended.iter().max_by_key(|it| it.at).unwrap();
            assert_eq!((last.id, &*last.to.name), (Uuid::nil(), "c"));
            assert_eq!(last.problem.as_deref(), Some("It's all black."));
            // It isn't one to go back to.
            assert_eq!(state.before, [Version::named("a")]);
        }
        // This one has counted before, but this time it was something new. So nobody means that who only
        // says "back".
        for (to, expected) in [(None, "c"), (Some("a"), "a"), (Some("b"), "b")] {
            let mut state = state(change("c", "b", None));
            assert_eq!(state.go_back(to, 5).unwrap().name, expected);
            let problem = (expected != "b").then_some(WANTED_BACK);
            assert_eq!(end(&state).as_deref(), problem);
        }
        // It was about to go, but the user wants to keep it. It had counted before, too.
        let mut state = state(change("c", "b", Some("It's all black.")));
        state.before.push(Version::named("c"));
        assert_eq!(state.go_back(Some("c"), 5).unwrap().name, "c");
        assert_eq!(before(&state), ["a", "b"]);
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
