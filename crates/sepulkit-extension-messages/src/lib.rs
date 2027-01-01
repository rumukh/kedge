//! What the host says to the processes that build and run extensions, and what they answer.
//!
//! Each message is JSON with its length in front. A process gets one message at a time and answers
//! it before it gets the next one. So the host always knows whether a process is busy, and with
//! what.
//!
//! The builder answers one [`Build`] with one [`Built`] and ends. The engine answers every
//! [`Order`] with a [`Reply`], until the host hangs up.

use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    time::Duration,
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, value::RawValue};

pub mod command_line;
pub mod keys;
mod listed;
mod manifest;
pub mod parts;
mod question;
mod words;

pub use listed::{Author, Confirmation, Listed, ListedStatus, ListedVersion, PanelState, Setback};
pub use manifest::{
    CommandSpec, FolderAccess, FolderNeed, HookName, Manifest, Need, Needs, PanelSpec, Parameter,
    ParameterType, SecretNeed, Theme, ToolSpec, is_name,
};
pub use question::{Privilege, PrivilegeKind, Question, other_reasons};
pub use words::{in_one_line, marked, quoted};

/// How long an extension may compute without a break, for everything that follows from one order. Only
/// its own panel has to wait for that. The engine is an interpreter, so it's enough for something
/// that takes a real browser 50 ms, such as making a puzzle.
pub const TURN_TIME: Duration = Duration::from_secs(2);

/// No message is longer than this. That's checked before it's read, so an extension can't make the
/// host allocate more.
pub const LONGEST: usize = 32 << 20;

/// Sepulkit's app with this argument reads one [`Draw`], answers with one [`Drawn`] and ends. It never
/// shows a window then.
pub const DRAW: &str = "--draw-panels";

/// Panels that somebody wants a picture of.
#[derive(Debug, Serialize, Deserialize)]
pub struct Draw {
    /// Each is a [`Part`](parts::Part).
    pub trees: Vec<Box<RawValue>>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Drawn {
    /// Each is a PNG in Base64, in the order of the trees.
    pub pictures: Vec<String>,
}

/// To the builder: one TypeScript file.
#[derive(Debug, Serialize, Deserialize)]
pub struct Build {
    pub source: String,
}

/// From the builder.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Built {
    /// Missing if the source can't even be read. With other problems, it's still good enough to find
    /// more of them.
    pub javascript: Option<String>,
    /// The source map of the JavaScript.
    pub map: Option<String>,
    pub problems: Vec<Problem>,
}

/// Something that the author has to fix in a source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    /// From 1, like the column.
    pub line: usize,
    pub column: usize,
    /// TypeScript's number for it. Zero if it isn't from TypeScript.
    #[serde(default)]
    pub code: i32,
    pub message: String,
    /// What to do about it, if that isn't obvious.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// Names a piece of work, such as one call of a tool. The host chooses them.
pub type WorkId = u64;
/// Names something that an extension wants from the host. The engine chooses them.
pub type WishId = u64;
/// Names a program that keeps running. The host chooses them.
pub type ProgramId = u64;

/// To the engine. It has its own way to read them.
#[derive(Debug, Serialize)]
#[serde(
    tag = "order",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Order {
    /// Runs the module. This has to come first. The answer has its [`Manifest`].
    Load {
        javascript: String,
    },
    /// Runs the tests, each in an engine of its own, and draws every panel with the states that are
    /// there. Nothing of it reaches the user or the host.
    Test {
        javascript: String,
        saved: Vec<Saved>,
        /// For whom the panels are drawn. All of their states are in `saved`.
        sessions: Vec<Session>,
    },
    /// Gives it a state. It needs those that a [`Task`] is about before the task.
    Open(Saved),
    /// Another version was still busy when this one took over, and has changed states since. This
    /// one takes over whatever is different, unless the reply says that it has [refused](Reply::refused)
    /// that.
    Merge {
        late: Vec<Late>,
        is_foreign: bool,
    },
    /// It can forget this state.
    Close {
        owner: String,
    },
    /// The host has stopped these, so their wishes won't get an answer.
    Forget {
        works: Vec<WorkId>,
    },
    Start {
        work: WorkId,
        session: Session,
        task: Box<Task>,
    },
    /// What came of a wish.
    Answer {
        wish: WishId,
        answer: Answer,
    },
    /// The user sees this panel from now on, or other rows of it. Whenever something in it changes,
    /// the reply has it.
    Show {
        session: Session,
        panel: String,
        /// The numbers of the rows that the user can see, by list. Without, it's the first ones.
        rows: BTreeMap<String, Vec<u32>>,
    },
    Hide {
        session: String,
        panel: String,
    },
}

/// A session as an extension sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub folder: String,
    /// Whose state it shares with the other sessions of its project, see [`Saved::owner`].
    pub project: String,
}

/// A state as it was saved.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    /// Whose it is: a session by its ID, or a project, which starts with `project:`. Empty for the
    /// one that all sessions share.
    pub owner: String,
    /// `None` if there's none yet.
    pub state: Option<Box<RawValue>>,
    /// An older version has saved it, so it may have to be changed.
    pub is_foreign: bool,
}

/// What a version has changed after another one had taken over.
#[derive(Debug, Serialize)]
pub struct Late {
    /// As in [`Saved`].
    pub owner: String,
    pub before: Option<Box<RawValue>>,
    pub after: Box<RawValue>,
}

/// Something to do.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "task",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Task {
    /// The result is an [`Outcome`].
    Tool {
        name: String,
        input: Value,
    },
    /// What the user should be asked before this call. The result is a text or null.
    Confirm {
        name: String,
        input: Value,
    },
    /// The result is a text for the user, or null.
    Command {
        name: String,
        text: String,
    },
    /// The result is what the hook returns, or null.
    Hook {
        name: HookName,
        event: Value,
    },
    /// Something that the user did in a panel.
    Event {
        panel: String,
        event: Event,
    },
    Refresh {
        panel: String,
    },
    /// The result is a tree to draw, or null.
    Render {
        language: String,
        code: String,
    },
}

/// What a tool has returned.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Outcome {
    pub text: String,
    /// A tree to draw.
    #[serde(default)]
    pub view: Option<Box<RawValue>>,
    /// For the agent, each in Base64.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

/// Something that the user did in a panel. It names a part of the panel by its ID. If that's gone
/// by the time it arrives, nothing happens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Event {
    Click {
        id: String,
    },
    /// The same for a cell of a board.
    Cell {
        id: String,
        cell: Place,
        /// With the right button.
        #[serde(default, skip_serializing_if = "is_false")]
        right: bool,
    },
    Change {
        id: String,
        value: Changed,
    },
    Submit {
        id: String,
        value: String,
    },
    Select {
        id: String,
        key: String,
    },
    /// Not about a part of it: the user has pressed a key, and nothing in the panel needs that itself.
    Key {
        /// As in a browser, such as `5`, `Enter` or `ArrowLeft`.
        key: String,
        /// What it writes with the user's keyboard, if that's something else.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        typed: Option<String>,
        /// The board and the cell where the cursor is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<(String, Place)>,
    },
    /// Not about a part of it either: the user wants to see what's new. If the panel can't load
    /// anything, nothing happens.
    Refresh,
}

/// A cell of a board: its row and its column, from 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Place(pub u32, pub u32);

pub(crate) fn is_false(value: &bool) -> bool {
    !value
}

/// The new value of a field or a checkbox, or where the cursor of a board is now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Changed {
    Checked(bool),
    Text(String),
    Cell(Place),
}

/// What came of a [`Want`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Answer {
    Done(Value),
    /// The code gets this as an error.
    Failed(String),
}

/// From the engine: everything that has followed from one order.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Reply {
    /// Only after [`Order::Load`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest: Option<Manifest>,
    /// Only after [`Order::Test`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tested: Option<Tested>,
    /// The states that have changed. Save them before you use the rest.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<NewState>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ended: Vec<Ended>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub wishes: Vec<Wish>,
    /// The panels that have changed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub panels: Vec<NewPanel>,
    /// What the extension has written into its log.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub log: Vec<String>,
    /// Only after [`Order::Merge`]: what both versions have changed, such as `sessionState.count`. So
    /// nothing was taken over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// The version can't go on. The process is about to end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<Failure>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct NewState {
    /// As in [`Saved`].
    pub owner: String,
    pub state: Box<RawValue>,
}

/// A piece of work has come to its end.
#[derive(Debug, Serialize, Deserialize)]
pub struct Ended {
    pub work: WorkId,
    pub result: Finish,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Finish {
    Done(Box<RawValue>),
    /// The code has thrown an error. The version is still fine.
    Threw(Thrown),
}

/// An error in the code of an extension. Its positions are those in the JavaScript.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Thrown {
    /// Such as `TypeError: not a function`.
    pub message: String,
    pub stack: String,
}

/// Something that only the host can do.
#[derive(Debug, Serialize, Deserialize)]
pub struct Wish {
    pub id: WishId,
    /// The work that it's for. That may have ended in the meantime.
    pub work: WorkId,
    pub want: Want,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "want",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Want {
    Sleep {
        ms: u64,
    },
    /// The answer has `status`, `headers` with names in lower case, and the body: `text`, or `base64`
    /// if it isn't text.
    Fetch {
        url: String,
        method: String,
        headers: BTreeMap<String, String>,
        body: Option<String>,
        seconds: Option<f64>,
    },
    ReadFile {
        path: String,
    },
    WriteFile {
        path: String,
        text: String,
    },
    FindFiles {
        pattern: String,
    },
    /// The answer has `exitCode`, `stdout` and `stderr`.
    Run {
        program: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        input: Option<String>,
        seconds: Option<f64>,
    },
    /// A program that keeps running. If it does already for this session, it's that one. The answer has
    /// its `id`, whether it `isNew`, and its `folder`.
    Start {
        program: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        /// It starts in the folder that the extension has for that, and not in the one of the session.
        own_folder: bool,
        /// It ends when nobody has used it for so long.
        minutes: Option<f64>,
    },
    /// Gives it something to read.
    Write {
        id: ProgramId,
        text: String,
    },
    /// The next line that it writes, or all that it has written since. The answer is [`Heard`].
    Read {
        id: ProgramId,
        line: bool,
        seconds: Option<f64>,
    },
    Stop {
        id: ProgramId,
    },
    /// What agents have cost in the last days. The answer is a list with `time`, `model`, `credits`,
    /// `project` and `session`, the newest first.
    Costs {
        days: f64,
    },
    /// Nobody waits for an answer to this one and the next.
    Progress {
        text: String,
    },
    Prompt {
        text: String,
    },
}

/// What comes of [`Want::Read`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Heard {
    pub text: String,
    /// Only once it has ended and everything was read. -1 if it was stopped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// The end of its errors.
    pub stderr: String,
    /// Somebody wants a line, and there won't be one any more. This says why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

impl Want {
    pub fn needs_answer(&self) -> bool {
        !matches!(self, Self::Progress { .. } | Self::Prompt { .. })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct NewPanel {
    pub session: String,
    pub panel: String,
    pub tree: Finish,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Tested {
    pub passed: usize,
    pub failed: Vec<FailedTest>,
    /// What the panels look like with a fresh state.
    pub panels: BTreeMap<String, Box<RawValue>>,
    /// What they looked like in tests: the last time, and when there was most to see.
    pub views: Vec<TestedView>,
    pub times: Vec<TestTime>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestedView {
    pub test: String,
    pub panel: String,
    pub tree: Box<RawValue>,
    /// It's how the test has left it.
    pub is_last: bool,
}

/// How long a test has computed, in milliseconds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestTime {
    pub test: String,
    /// Without a break.
    pub longest: u64,
    pub all: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct FailedTest {
    /// What failed, such as the name of a test.
    pub name: String,
    pub thrown: Thrown,
}

/// Why a version can't go on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub kind: FailureKind,
    pub message: String,
    #[serde(default)]
    pub stack: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FailureKind {
    /// It can't even be loaded, or it can't say what it shows.
    Threw,
    /// It ran for longer than it may without a break.
    TooSlow,
    TooMuchMemory,
    /// It asked for something to be drawn that isn't valid or too much.
    BadPanel,
    /// It ran on without a reply, so the host has ended it.
    NoReply,
    /// It hardly got to run at all, because the computer was busy or asleep. That says nothing about
    /// the extension.
    Stalled,
    /// The process ended by itself, or somebody has ended it.
    Died,
}

impl Failure {
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            stack: String::new(),
        }
    }
}

pub fn write(output: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let mut bytes = vec![0; 4];
    serde_json::to_writer(&mut bytes, message)?;
    send(output, bytes)
}

/// The same for something that's JSON already.
pub fn write_json(output: &mut impl Write, json: &str) -> io::Result<()> {
    let mut bytes = Vec::with_capacity(json.len() + 4);
    bytes.extend([0; 4]);
    bytes.extend_from_slice(json.as_bytes());
    send(output, bytes)
}

fn send(output: &mut impl Write, mut bytes: Vec<u8>) -> io::Result<()> {
    let length = bytes.len() - 4;
    if length > LONGEST {
        return Err(too_long(length));
    }
    bytes[..4].copy_from_slice(&(length as u32).to_le_bytes());
    output.write_all(&bytes)?;
    output.flush()
}

/// The next message, or `None` if the other side is gone.
pub fn read<T: DeserializeOwned>(input: &mut impl Read) -> io::Result<Option<T>> {
    let Some(text) = read_json(input)? else {
        return Ok(None);
    };
    Ok(Some(serde_json::from_str(&text)?))
}

/// The same, but only the text.
pub fn read_json(input: &mut impl Read) -> io::Result<Option<String>> {
    let mut length = [0; 4];
    match input.read_exact(&mut length) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = u32::from_le_bytes(length) as usize;
    if length > LONGEST {
        return Err(too_long(length));
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    let text = String::from_utf8(body);
    text.map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn too_long(length: usize) -> io::Error {
    let problem = format!("a message of {length} bytes is too long");
    io::Error::new(io::ErrorKind::InvalidData, problem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_survive_the_trip() {
        let mut bytes = Vec::new();
        let source = String::from("let x = \"é\n\"");
        write(
            &mut bytes,
            &Build {
                source: source.clone(),
            },
        )
        .unwrap();
        let answer = Order::Answer {
            wish: 3,
            answer: Answer::Failed("no".into()),
        };
        write(&mut bytes, &answer).unwrap();

        let mut input = bytes.as_slice();
        let first: Build = read(&mut input).unwrap().unwrap();
        assert_eq!(first.source, source);
        let text = read_json(&mut input).unwrap().unwrap();
        assert_eq!(
            text,
            r#"{"order":"answer","wish":3,"answer":{"failed":"no"}}"#
        );
        assert!(read::<Build>(&mut input).unwrap().is_none());
    }

    #[test]
    fn a_huge_length_is_refused_before_anything_is_allocated() {
        let error = read::<Reply>(&mut [0xff, 0xff, 0xff, 0xff, 0].as_slice()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
