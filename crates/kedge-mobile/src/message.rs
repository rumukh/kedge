//! What the two halves of the app tell each other, as JSON.
//!
//! `Messages.kt` has the same types. The tests of both sides read the same examples, so neither can
//! change without the other one.

use kedge_desktop::{
    key::{HostId, SessionKey},
    work::When,
};
use serde::{Deserialize, Serialize};

use crate::rows::Row;

/// What the user wants, or what Android says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Order {
    /// Somebody looks at the app now, or doesn't any more.
    Look { is_visible: bool },
    /// Somebody has touched the phone, so they're still there. Once every few seconds is enough.
    Touched,
    /// Whether the user wants to hear from their agents while the app is closed. Without this, they
    /// only do while it's open.
    Listen { always: bool },
    /// The phone has woken up to find out whether the devices can still reach it. When it can sleep
    /// again, [`Show::Checked`] comes.
    Check,
    /// The user has put this notification away.
    PutAway { session: SessionKey },
    /// The phone is in another network, or it has one again.
    NetworkChanged,
    /// Makes this phone and another device know each other.
    Pair { address: String, code: String },
    /// Nothing goes to this device any more, and it isn't in the list.
    Forget { host: HostId },
    /// What the user calls it.
    Rename { host: HostId, name: String },
    /// What the list of sessions should show.
    List {
        /// All of these words have to be in there. Without any, it's the usual list.
        search: String,
        /// How many of those that don't need the user.
        most: usize,
    },
    /// The user wants to see this conversation.
    Open { session: SessionKey },
    /// The user has left it.
    Close { session: SessionKey },
    /// What's on the screen of a conversation. `share` is how much of the first row is above it.
    See {
        session: SessionKey,
        first: u32,
        last: u32,
        share: f32,
        /// The view follows what's new.
        is_end: bool,
        /// The user has moved it. Otherwise, the rows have changed.
        is_moved: bool,
    },
    /// Opens or closes what a row stands for.
    Toggle { session: SessionKey, row: u32 },
    /// Loads once more what a row is about.
    TryAgain { session: SessionKey, row: u32 },
    /// What can be seen of a question at the moment.
    Watch {
        session: SessionKey,
        /// The row with its buttons.
        question: u32,
        /// Where the buttons are on the screen, if all of them can be seen.
        buttons: Option<(f32, f32)>,
        rows: Vec<Seen>,
        /// If something is above the app, nobody sees what's below that.
        is_watched: bool,
    },
    /// The user has decided. `ticket` is the one from [`Ready::Now`].
    Answer {
        session: SessionKey,
        question: u32,
        ticket: u32,
        allow: bool,
    },
    /// Stops the agent.
    Stop { session: SessionKey },
    /// Goes on after a failure.
    Resume { session: SessionKey, turn: String },
    /// The user is writing this.
    Write { session: SessionKey, text: String },
    /// The user has sent it, so it isn't a draft any more.
    Send {
        session: SessionKey,
        text: String,
        when: When,
    },
    /// The user doesn't want to send this any more, wherever it waits. `prompt` is the ID from
    /// [`Waiting`].
    TakeBack { session: SessionKey, prompt: String },
}

/// A row of a question that's on the screen, or a part of it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Seen {
    pub row: u32,
    pub height: f32,
    /// The space at its top. There's nothing in there that somebody has to see.
    pub space: f32,
    /// What can be seen of it, from its top.
    pub start: f32,
    pub end: f32,
}

/// What's different now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "show",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Show {
    /// All devices that are paired with this phone.
    Hosts { hosts: Vec<Host> },
    /// How pairing with another device goes.
    Pairing { state: Pairing },
    /// The whole list of sessions.
    List { list: List },
    /// Everything about a conversation, except for its rows.
    Talk { session: SessionKey, talk: Talk },
    /// Some rows of a conversation are different. Each change counts after the ones before it.
    Rows {
        session: SessionKey,
        /// These are all rows, and there were none before.
        is_new: bool,
        changes: Vec<Change>,
        /// Where the user should be then. Without it, the view stays where it is, or at the end if
        /// it's new.
        place: Option<Place>,
    },
    /// Whether the buttons of a question count.
    Ready {
        session: SessionKey,
        question: u32,
        ready: Ready,
    },
    /// What the user was writing there the last time. It only comes when a conversation is opened.
    Draft { session: SessionKey, text: String },
    /// The host didn't want this prompt. So it's a part of the draft again, before the rest of it.
    Returned { session: SessionKey, text: String },
    /// Something that the user may want to know, wherever they are. It can take the place of what was
    /// said about this session before.
    Notice { notice: Notice },
    /// That isn't so any more, or they know it.
    NoticeOver { session: SessionKey },
    /// Whether the phone has to stay awake, because something is on its way. That's for a moment.
    Awake { is_needed: bool },
    /// The phone has done what an [`Order::Check`] was for.
    Checked,
    /// Something didn't work. It's a sentence for the user.
    Problem { text: String },
    /// This half has a bug and is gone, so the app has to end. After that, it can start again.
    Crashed,
}

/// Another device with a host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Host {
    pub id: HostId,
    pub name: String,
    pub address: Option<String>,
    /// Whether the user may do more there than to watch.
    pub can_change: bool,
    pub connection: Connection,
    /// Why it isn't there, in a sentence.
    pub problem: Option<String>,
    /// When it was there for the last time, in milliseconds since 1970.
    pub seen: Option<i64>,
    /// Its version of Kedge.
    pub version: Option<String>,
    pub alerts: Alerts,
}

/// Whether this phone hears when somebody is needed there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Alerts {
    /// It isn't listening at the moment.
    Off,
    /// It's looking for the device.
    Looking,
    On,
    /// The device can't be reached. From time to time, the phone looks for it again.
    Away,
    /// The device doesn't let this phone in any more.
    LockedOut,
    /// Kedge there is too old for that.
    TooOld,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Connection {
    /// It's being looked for. That usually takes a moment.
    Connecting,
    There,
    /// Nobody answers. The search goes on.
    Away,
    /// It doesn't let this phone in any more.
    LockedOut,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Pairing {
    Trying,
    Done { host: HostId, name: String },
    Failed { problem: String },
}

/// The sessions of all devices.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct List {
    pub sessions: Vec<Session>,
    /// How many more there are that aren't in here.
    pub more: usize,
    /// Some devices haven't said yet which sessions they have.
    pub is_coming: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub key: SessionKey,
    pub title: String,
    pub section: Section,
    pub state: State,
    pub project: Option<String>,
    /// The device that it's on.
    pub place: String,
    /// Whether that's there at the moment. If it isn't, everything here is from the last time.
    pub is_there: bool,
    pub activity: Option<String>,
    /// When something has happened in it, and when the last turn has started. In milliseconds since
    /// 1970.
    pub changed: i64,
    pub started: i64,
    /// Why it can't be opened.
    pub damage: Option<String>,
}

/// The parts of the list, from top to bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Section {
    /// Nothing goes on there without the user.
    NeedsYou,
    Working,
    /// The agent is done, and the user hasn't seen it yet.
    New,
    Rest,
}

/// The same as [`kedge_desktop::sessions::State`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Asks,
    Works,
    Failed,
    New,
    Quiet,
    Damaged,
}

/// Everything about a conversation, except for its rows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Talk {
    pub title: String,
    pub project: Option<String>,
    /// The device where the agent works.
    pub place: String,
    /// Where it works there, the way in which people write it.
    pub folder: Option<String>,
    pub is_trusted: Option<bool>,
    /// In words, with how hard it thinks.
    pub model: Option<String>,
    /// The turn that the agent is working on.
    pub turn: Option<String>,
    pub is_asking: bool,
    /// The user wants it to stop, and it hasn't stopped yet.
    pub is_stopping: bool,
    /// Whether the device is there at the moment.
    pub is_there: bool,
    /// Why nothing can be changed there, if that's so for longer than for a moment.
    pub only_watched: Option<String>,
    /// Why there's nothing to see.
    pub trouble: Option<String>,
    /// The session doesn't exist any more.
    pub is_gone: bool,
    /// The host is still sending it.
    pub is_coming: bool,
    /// What the user should know before going on with it.
    pub notes: Vec<Note>,
    /// Prompts that the agent doesn't have yet, in the order in which it gets them.
    pub waiting: Vec<Waiting>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub text: String,
    /// Nothing can be sent before something is done about it.
    pub is_obstacle: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Waiting {
    pub id: String,
    /// The start of it.
    pub line: String,
    pub when: When,
    /// The host has it. If not, it's still on this phone.
    pub is_there: bool,
    /// Why it isn't there yet.
    pub problem: Option<String>,
}

/// Rows that were replaced.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub at: usize,
    /// So many rows from there on are gone.
    pub remove: usize,
    /// These are there instead.
    pub rows: Vec<Row>,
}

/// A place in a conversation: a row, and how much of it is above the view, from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub row: u32,
    pub share: f32,
}

/// Whether the user can answer a question.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Ready {
    /// There's something that they haven't seen yet.
    Unseen,
    /// In a moment, if nothing changes.
    Soon,
    /// The ticket stands for what they've seen. It's only good as long as nothing in the question
    /// changes. So it still counts after the phone has asked for a fingerprint.
    Now { ticket: u32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub session: SessionKey,
    pub kind: NoticeKind,
    /// What the session is called.
    pub title: String,
    /// The device that it's on.
    pub place: String,
    /// What it's about. It can have several lines.
    pub text: String,
    /// When that was, in milliseconds since 1970.
    pub at: i64,
    /// Whether it's worth a sound. If not, it's only there when the user looks.
    pub rings: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NoticeKind {
    Asks,
    Failed,
    Done,
}
