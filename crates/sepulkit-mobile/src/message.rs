//! What the two halves of the app tell each other, as JSON.
//!
//! `Messages.kt` has the same types. The tests of both sides read the same examples, so neither can
//! change without the other one.

use std::{collections::BTreeMap, path::PathBuf};

use ahp_types::common::Uri;
use sepulkit_desktop::{
    key::{HostId, SessionKey},
    notice,
    several::Fate,
    work::When,
};
use serde::{Deserialize, Serialize};

use crate::rows::{Row, Text};

/// What the user wants, or what Android says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Order {
    /// The app is on the screen now, or isn't any more. This is about its connections.
    Look { is_visible: bool },
    /// Somebody has the app in front of them now, or doesn't any more. This is about what they've seen.
    /// [`Order::Look`] can't say that: it comes late when they leave, and if something else ends while the phone
    /// sleeps, Android starts the app for a moment.
    Front { is_in_front: bool },
    /// What's on the screen of the app, or will be there in a moment: `rows` of the list which say that these
    /// sessions need somebody, or what's new in a conversation. In the settings or in a panel, it's neither.
    At {
        rows: Vec<SessionKey>,
        session: Option<SessionKey>,
    },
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
    /// Makes this phone and another device know each other. The user has typed what's on the screen of
    /// the other one.
    Pair { address: String, code: String },
    /// The same, if the camera has read it there.
    PairWith { invitation: String },
    /// Nothing goes to this device any more, and it isn't in the list.
    Forget { host: HostId },
    /// What the user calls it.
    Rename { host: HostId, name: String },
    /// What the user has chosen of a [`Need`] of this device.
    Settle { host: HostId, way: notice::Way },
    /// Gives a session another title.
    Retitle { session: SessionKey, title: String },
    /// Puts a session away, or takes it back. Then the list doesn't have it, but it can be found.
    Archive {
        session: SessionKey,
        is_archived: bool,
    },
    /// The same for several sessions of a device. Where something still goes on, nothing changes, because the
    /// archive would end it.
    ArchiveAll {
        host: HostId,
        sessions: Vec<Uri>,
        is_archived: bool,
    },
    /// Whether the user has seen what's new in a session.
    MarkRead { session: SessionKey, is_read: bool },
    /// They've seen what's new in all of these.
    ReadAll { host: HostId, sessions: Vec<Uri> },
    /// The user wants this to happen to these sessions. If it's only one, it's also about everything below it. What
    /// they should know before that comes as [`Show::Before`].
    Ask {
        fate: Fate,
        sessions: Vec<SessionKey>,
    },
    /// They know it, and it happens now.
    Decide {
        fate: Fate,
        sessions: Vec<SessionKey>,
    },
    /// The session is gone for good after this, with everything that the user has written for it. If they've
    /// only heard that this `is_unsent`, nothing else goes.
    Delete {
        session: SessionKey,
        is_unsent: bool,
    },
    /// What the list of sessions should show.
    List {
        /// All of these words have to be in there. Without any, it's the usual list.
        search: String,
        /// How many of those that don't need the user.
        most: usize,
        /// What the user has put away, instead of everything else.
        is_archive: bool,
        /// The [`Runs`] of which the user wants to see each one, by their keys.
        open_runs: Vec<String>,
        /// The sessions of which they want to see what's below them.
        open: Vec<SessionKey>,
        /// If they look for something, it's also about what was said in the conversations.
        has_mentions: bool,
        /// The parts of a search of which they want to see everything: `titles`, and [`Mentions::key`].
        full: Vec<String>,
    },
    /// The user looks for a folder on this device. Without one, it's about those where somebody has
    /// worked before. [`Show::Folders`] has the answer.
    LookInto {
        host: HostId,
        folder: Option<String>,
    },
    /// The agent should work in this folder: in a new session, or in this one from now on. For a new
    /// one, [`Show::Begun`] says what it's called. Here and everywhere else, an empty one means that it's a
    /// chat, which has none that anybody has chosen.
    WorkIn {
        host: HostId,
        folder: String,
        session: Option<SessionKey>,
    },
    /// The user wants to see this conversation. If it's a new one that has no prompt yet, only
    /// Kotlin may still know its folder. With a `chat`, it's another one of the same session, see
    /// [`Talk::branch`].
    Open {
        session: SessionKey,
        folder: Option<String>,
        chat: Option<Uri>,
    },
    /// The user wants to see this place of a conversation, so [`Self::Open`] comes right after this.
    GoTo { session: SessionKey, spot: Spot },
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
    /// The user has pressed the button of a [row](crate::rows::Content::Undo) that takes something back, or puts it back
    /// again. If the host has asked whether they want it all the same, `answer` is what they say.
    Undo {
        session: SessionKey,
        row: u32,
        answer: Option<bool>,
    },
    /// The user wants to have all of the code that starts with this row. If the row is the last one of a
    /// turn, it's what the agent has said there. [`Show::Copied`] follows.
    Copy { session: SessionKey, row: u32 },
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
        answer: Answer,
    },
    /// The agent should ask them again, although [everything is allowed](Talk::allows_all) here.
    AskAgain { session: SessionKey },
    /// Stops the agent.
    Stop { session: SessionKey },
    /// Goes on after a failure.
    Resume { session: SessionKey, turn: String },
    /// Whether the user trusts what's in the folder of a session.
    Trust {
        session: SessionKey,
        is_trusted: bool,
    },
    /// The model that a session uses from the next question on. What's missing is left to the model.
    UseModel { session: SessionKey, choice: Choice },
    /// The user has read this note.
    HideNote { session: SessionKey, text: String },
    /// Stops this [`Command`] in the background, or all of them.
    StopBackground {
        session: SessionKey,
        command: Option<String>,
    },
    /// The user looks at what this one prints. Without one, they don't any more.
    ShowOutput {
        session: SessionKey,
        command: Option<String>,
    },
    /// The user has read that this one has ended.
    HideEnd {
        session: SessionKey,
        command: String,
    },
    /// Asks the host once more for a conversation that it couldn't show.
    Again { session: SessionKey },
    /// An image of this conversation is about to be seen. `most` is how many pixels its longer side
    /// needs at most. Without it, it's all of them. There's always a [`Show::Image`] for it.
    LoadImage {
        session: SessionKey,
        image: String,
        most: Option<u32>,
    },
    /// The user adds a picture to what they're writing. Kotlin has made it ready for a model. This
    /// takes the file away. [`Show::Attached`] says when it's there.
    Attach {
        session: SessionKey,
        file: PathBuf,
        name: Option<String>,
        media_type: String,
        width: u32,
        height: u32,
    },
    /// The same for any other file, such as a recording. The agent sees what it's called.
    AttachFile {
        session: SessionKey,
        file: PathBuf,
        name: String,
    },
    /// The user doesn't want to send this one. It's the ID from [`Attached`].
    Detach { session: SessionKey, id: String },
    /// The user is writing this.
    Write { session: SessionKey, text: String },
    /// They've written something for a session that doesn't exist any more, and it goes to this one.
    MoveDraft { from: SessionKey, to: SessionKey },
    /// The user has sent it, so it isn't a draft any more. If they haven't said `when`, it's up to the host,
    /// see [`Talk::usual`].
    Send {
        session: SessionKey,
        text: String,
        when: Option<When>,
    },
    /// The user doesn't want to send this any more, wherever it waits. `prompt` is the ID from
    /// [`Waiting`].
    TakeBack { session: SessionKey, prompt: String },
    /// The user looks at this panel now, and [`Show::Panel`] has what's in it.
    OpenPanel { panel: PanelKey },
    /// They have left it.
    ClosePanel { panel: PanelKey },
    /// They do something in it.
    InPanel { panel: PanelKey, what: Did },
    /// Whether they say yes to [`Show::Asks`].
    Confirm { number: u64, is_yes: bool },
}

/// A panel of an extension, in one session.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelKey {
    pub session: SessionKey,
    pub extension: String,
    pub panel: String,
}

/// What the user does in a panel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Did {
    /// On a button.
    Tap {
        id: String,
    },
    Check {
        id: String,
        is_checked: bool,
    },
    Choose {
        id: String,
        value: String,
    },
    /// A row of a list.
    Select {
        list: String,
        key: String,
    },
    /// On a cell of a board, or they've held it.
    Cell {
        board: String,
        row: u32,
        column: u32,
        is_long: bool,
    },
    /// They have pressed a key while no field was there to take it. It's called as in a browser, such
    /// as `5`, `Enter` or `Backspace`.
    Key {
        key: String,
    },
    /// This is in a field now. The `number` is another one each time.
    Write {
        id: String,
        text: String,
        number: u32,
    },
    /// They have finished it.
    Submit {
        id: String,
        text: String,
        number: u32,
    },
    /// They want to see what's new.
    Refresh,
    /// Whether they say yes to [`Panel::question`]. The number says to which one.
    Answer {
        number: u64,
        is_yes: bool,
    },
    /// They have read [`Panel::failed`].
    HideProblem,
    /// These rows are on the screen, counted from the first one of the panel.
    See {
        first: usize,
        last: usize,
        /// They have moved it. Otherwise, the rows have changed.
        is_moved: bool,
    },
}

/// What the user says to a question.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Answer {
    Deny,
    Allow,
    /// And everything else in this session from now on.
    AllowAll,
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
    /// Nothing that's from this device stays on the phone, also not on the screen. The user has forgotten
    /// it, or the phone may be lost.
    Forgotten { host: HostId },
    /// How pairing with another device goes.
    Pairing { state: Pairing },
    /// The whole list of sessions.
    List { list: List },
    /// After an [`Order::Ask`].
    Before { before: Before },
    /// The models that a device has.
    Models { host: HostId, models: Vec<Model> },
    /// Folders on a device to choose from.
    Folders { host: HostId, folders: Folders },
    /// There's a new session, and the user can write its first prompt now. Nobody else knows it
    /// before that is sent.
    Begun { session: SessionKey, folder: String },
    /// Everything about a conversation, except for its rows.
    Talk {
        session: SessionKey,
        talk: Box<Talk>,
    },
    /// Some rows of a conversation are different. Each change counts after the ones before it.
    Rows {
        session: SessionKey,
        /// These are all rows, and there were none before.
        is_new: bool,
        changes: Vec<Change>,
        /// Where the user should be then. Without it, the view stays where it is, or at the end if
        /// it's new.
        place: Option<Place>,
        /// What the user has opened, or what has just been loaded for that. It should be on the screen.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opened: Option<Opened>,
    },
    /// Whether the buttons of a question count.
    Ready {
        session: SessionKey,
        question: u32,
        ready: Ready,
    },
    /// What the user was writing there the last time. It only comes when a conversation is opened.
    Draft { session: SessionKey, text: String },
    /// The pictures that belong to it, and then the other files.
    Attached {
        session: SessionKey,
        all: Vec<Attached>,
        /// The file of the [`Order::Attach`] or [`Order::AttachFile`] that this answers. It may not have
        /// worked.
        done: Option<PathBuf>,
    },
    /// The host didn't want this prompt. So it's a part of the draft again, before the rest of it.
    /// If there were pictures or files in it, [`Self::Attached`] follows.
    Returned { session: SessionKey, text: String },
    /// An image that was [asked for](Order::LoadImage), whichever conversation it's in. It may have
    /// more pixels than that.
    Image {
        image: String,
        most: Option<u32>,
        picture: Picture,
    },
    /// Something that the user may want to know, wherever they are. It can take the place of what was
    /// said about this session before.
    Notice { notice: Notice },
    /// That isn't so any more, or they know it.
    NoticeOver { session: SessionKey },
    /// Whether the phone has to stay awake, because something is on its way. That's for a moment.
    Awake { is_needed: bool },
    /// The phone has done what an [`Order::Check`] was for.
    Checked,
    /// What extensions of this device have for each of its sessions.
    Extensions {
        host: HostId,
        panels: Vec<PanelName>,
        commands: Vec<CommandName>,
    },
    /// An extension says this after a command of the user.
    Said {
        host: HostId,
        extension: String,
        text: String,
    },
    /// It wants to know something before it does what the user wants.
    Asks {
        host: HostId,
        number: u64,
        extension: String,
        question: String,
    },
    /// Everything about a panel that's open.
    Panel { panel: PanelKey, state: Box<Panel> },
    /// This is for the clipboard.
    Copied { text: String },
    /// An agent has something for the user to look at.
    Suggested { panel: PanelKey, title: String },
    /// Something didn't work. It's a sentence for the user.
    Problem { text: String },
    /// Why nothing that the user writes gets to the disk at the moment, or that it does again.
    NotSaved { problem: Option<String> },
    /// This half has a bug and is gone, so the app has to end. After that, it can start again.
    Crashed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelName {
    pub extension: String,
    pub panel: String,
    pub title: String,
    /// The user can have it load what's new.
    pub can_refresh: bool,
}

/// The user writes these into a prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandName {
    /// Such as `todo.add`.
    pub name: String,
    pub title: String,
}

/// What the user sees of a panel.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Panel {
    pub title: String,
    /// Missing until the extension has drawn it for the first time.
    pub rows: Option<Vec<Piece>>,
    /// That takes a while now.
    pub is_late: bool,
    /// Why there's nothing new to see.
    pub problem: Option<String>,
    /// So what's in it is from before that.
    pub is_old: bool,
    /// Why the last thing that the user wanted didn't work.
    pub failed: Option<String>,
    /// The extension wants to know something before it does what the user wants.
    pub question: Option<Question>,
    pub is_refreshing: bool,
    /// The extension wants to know which keys the user presses.
    pub hears_keys: bool,
    /// What's in the fields, by their IDs.
    pub fields: BTreeMap<String, Field>,
}

/// What an extension asks in a panel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    /// Another one for each question.
    pub number: u64,
    pub text: String,
}

/// Some rows of a panel. Those of long lists only come when somebody is about to see them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "are", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Piece {
    Rows { rows: Vec<Row> },
    Missing { count: usize },
}

/// What a field shows. If the `version` is the same as before, whatever the user has written there
/// stays. It also does if they've written more than what's `seen`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    pub text: String,
    pub version: u32,
    /// The number of the last [`Did::Write`] or [`Did::Submit`] that this knows about.
    pub seen: u32,
    /// All of it is selected, so that whoever writes on starts with an empty field.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_selected: bool,
}

/// A picture or another file that the user is about to send.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attached {
    pub id: String,
    pub name: Option<String>,
    /// Where it is. `None` if it isn't a picture, because then there's nothing to see.
    pub picture: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Picture {
    /// In this file, as long as Android doesn't delete it.
    There { file: PathBuf },
    /// It couldn't be loaded, for this reason. Maybe it can the next time.
    Failed { problem: String },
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
    /// Whether a session can go without a folder there, as far as the phone knows.
    pub has_chats: bool,
    pub connection: Connection,
    /// Why it isn't there, in a sentence.
    pub problem: Option<String>,
    /// When it was there for the last time, in milliseconds since 1970.
    pub seen: Option<i64>,
    /// That's so long ago that nothing from there is kept here any more.
    pub is_forgotten: bool,
    /// Its version of Sepulkit.
    pub version: Option<String>,
    pub alerts: Alerts,
    pub need: Option<Need>,
}

/// What a device needs before agents can work there, or what it's busy with. If it isn't there at all,
/// [`Connection`] says that.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Need {
    pub title: String,
    pub text: String,
    /// It doesn't get better by itself.
    pub is_urgent: bool,
    /// The user has to enter this somewhere. If it's a page for the browser, the phone can open it.
    pub code: Option<String>,
    pub page: Option<Page>,
    pub ways: Vec<WayOut>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub address: String,
    /// Whose it is.
    pub name: String,
}

/// Something that the user can do about it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WayOut {
    pub label: String,
    pub way: notice::Way,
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
    /// Sepulkit there is too old for that.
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
    /// How many the user has put away.
    pub archived: usize,
    /// Some devices haven't said yet which sessions they have.
    pub is_coming: bool,
    /// If the user looks for something: where somebody has said it. That comes below the sessions that have it
    /// in their title.
    pub mentions: Vec<Mentions>,
    /// Some devices can still find more.
    pub is_looking: bool,
    /// What's missing there, in sentences for the user.
    pub gaps: Vec<String>,
}

/// A part of what was said about what the user looks for.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mentions {
    pub title: String,
    pub all: Vec<Mention>,
    /// How many more there are that aren't in here.
    pub more: usize,
    /// If there are any: what it's called in [`Order::List`].
    pub key: String,
}

/// A prompt or a part of an answer that has the words, and the session that it's in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mention {
    pub session: SessionKey,
    pub title: String,
    pub project: Option<String>,
    /// The device that it's on.
    pub place: String,
    /// Whether that's there at the moment.
    pub is_there: bool,
    pub is_archived: bool,
    /// When somebody has said it, in milliseconds since 1970.
    pub at: i64,
    /// That was the user.
    pub is_own: bool,
    /// The words, and as much around them as fits into two or three lines.
    pub text: Text,
    pub spot: Spot,
}

/// A place that a search has found. It's only for [`Order::GoTo`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spot {
    /// For [`Order::Open`]. `None` if it's in the conversation with the agent.
    pub chat: Option<Uri>,
    pub turn: String,
    /// `None` if it's the prompt.
    pub part: Option<String>,
    /// What the user has looked for.
    pub words: String,
}

/// What the user should know before something happens to sessions. The same as
/// [`sepulkit_desktop::several::Question`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Before {
    pub fate: Fate,
    /// For [`Order::Decide`]. If the user has chosen only one, that's the first, and the others are below it.
    pub sessions: Vec<SessionKey>,
    pub title: String,
    pub text: String,
    /// The sessions, unless the title says it already.
    pub all: Vec<About>,
    /// What the button says for all of them.
    pub yes: String,
    /// The user can also choose only the first one.
    pub can_spare: bool,
    /// Nobody has to ask this, because the user can take all of it back.
    pub is_harmless: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct About {
    pub state: State,
    pub title: String,
    /// How many of the others are above it.
    pub level: usize,
    /// What still goes on there.
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub key: SessionKey,
    pub title: String,
    /// What the row says instead, because the titles next to it begin with the same words.
    #[serde(default)]
    pub short: Option<String>,
    /// What the session is called whose agent has started this one, unless a row above says it.
    #[serde(default)]
    pub from: Option<String>,
    /// How many rows it's below: the one of the session whose agent has started it, and so on.
    #[serde(default)]
    pub level: usize,
    #[serde(default)]
    pub below: Option<Below>,
    pub section: Section,
    pub state: State,
    pub project: Option<String>,
    /// The device that it's on.
    pub place: String,
    /// Whether that's there at the moment. If it isn't, everything here is from the last time.
    pub is_there: bool,
    pub activity: Option<String>,
    /// So many prompts for it are still on this phone, because the device isn't there.
    #[serde(default)]
    pub unsent: usize,
    /// Whether the user has seen everything in it.
    pub is_read: bool,
    pub is_archived: bool,
    #[serde(default)]
    pub background: InBackground,
    /// When something has happened in it, and when the last turn has started. In milliseconds since
    /// 1970.
    pub changed: i64,
    pub started: i64,
    /// Why it can't be opened.
    pub damage: Option<String>,
    /// An automation has made it for one of its runs, and the user hasn't done anything in it.
    #[serde(default)]
    pub is_run: bool,
    /// What has come of that run, in one line. Without it, only its time says which one it is.
    #[serde(default)]
    pub result: Option<String>,
    /// This row stands for all of these.
    #[serde(default)]
    pub runs: Option<Runs>,
    /// It's one of those that the row above stands for.
    #[serde(default)]
    pub in_runs: Option<InRuns>,
}

/// What's below a session: what its agent has started, what their agents have started, and so on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Below {
    /// From top to bottom.
    pub all: Vec<Uri>,
    /// The one of those without a row that the user needs most, if they need any.
    pub state: Option<State>,
    /// Their rows come next.
    pub is_open: bool,
}

/// Runs of an automation that are over. They'd all look the same, so several of them share a row. It looks
/// like the one that the user needs most, and leads there. What agents have started whose own sessions are gone
/// shares one in the same way.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Runs {
    /// For [`Order::List`].
    pub key: String,
    /// These aren't runs, but what's left over.
    #[serde(default)]
    pub are_left_over: bool,
    /// Their sessions, the latest first.
    pub all: Vec<Uri>,
    /// What's below them.
    #[serde(default)]
    pub below: Vec<Uri>,
    /// In how many of them something is new.
    pub new: usize,
    /// In how many of them something still goes on in the background. Those don't go into the archive.
    pub going_on: usize,
    /// All of them come next.
    pub is_open: bool,
}

/// What the row of a single run says, as the one above has the name of the automation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InRuns {
    /// What has come of it.
    Result,
    /// Its title, too, because somebody has given it another one.
    Title,
}

/// The parts of the list, from top to bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Section {
    /// New sessions that are only on this phone so far.
    Unsent,
    /// Nothing goes on there without the user.
    NeedsYou,
    Working,
    /// The agent is done, and the user hasn't seen it yet.
    New,
    Rest,
}

/// The same as [`sepulkit_desktop::sessions::State`], and two more for [`Section::Unsent`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    /// The user has written something and hasn't sent it.
    Draft,
    /// The first prompt hasn't got to the device yet.
    Waits,
    Asks,
    Works,
    Failed,
    New,
    Quiet,
    Damaged,
}

/// The same as [`sepulkit_desktop::sessions::Background`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InBackground {
    #[default]
    Nothing,
    /// Something goes on next to the agent.
    Runs,
    /// Something has ended that should have stayed.
    HasEnded,
}

/// Everything about a conversation, except for its rows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Talk {
    pub title: String,
    pub project: Option<String>,
    /// It isn't about a project.
    pub is_chat: bool,
    /// The folder isn't there any more.
    pub lacks_folder: bool,
    /// The device where the agent works.
    pub place: String,
    /// Where it works there, the way in which people write it.
    pub folder: Option<String>,
    pub is_trusted: Option<bool>,
    /// Whether commands are locked in there as long as the user doesn't trust the folder.
    pub is_locked: bool,
    pub allows_all: AllowsAll,
    /// For what it counts if the user changes that here.
    pub scope: Scope,
    /// The device doesn't know it yet: the first prompt brings it into being.
    pub is_new: bool,
    /// It isn't the conversation with the agent, but what a sub-agent has done for it, or what the user has left
    /// behind by going back to an earlier prompt. This says so. Nobody can write there.
    pub branch: Option<String>,
    pub is_archived: bool,
    /// Its agent has started others.
    pub has_below: bool,
    /// In words, with how hard it thinks.
    pub model: Option<String>,
    pub choice: Option<Choice>,
    /// What it costs if it thinks harder or less hard from now on, in a sentence.
    pub price: Option<String>,
    /// What's different with another model.
    pub moves: Vec<Move>,
    /// The turn that the agent is working on.
    pub turn: Option<String>,
    pub is_asking: bool,
    /// The user wants it to stop, and it hasn't stopped yet.
    pub is_stopping: bool,
    /// When the agent gets a prompt that the user just sends.
    pub usual: When,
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
    /// What's here is from then, in milliseconds since 1970, because the device isn't there.
    pub since: Option<i64>,
    /// What the user should know before going on with it.
    pub notes: Vec<Note>,
    /// What goes on next to the agent.
    pub background: Option<Strip>,
    /// Prompts that the agent doesn't have yet, in the order in which it gets them.
    pub waiting: Vec<Waiting>,
}

/// Whether nothing asks the user before it happens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AllowsAll {
    #[default]
    No,
    /// Only in this session, or wherever its [`Scope`] says.
    Here,
    /// In all sessions of the device, unless the user has said something else about one of them.
    Everywhere,
}

/// For what it counts if the user allows everything in a session, or takes that back. Nobody should think
/// that the next run of an automation asks them if it doesn't.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    #[default]
    Session,
    /// An automation has made this session. It has no other runs, or the next one asks again.
    Run,
    /// The same, but it's for all runs of that automation, now and later.
    AllRuns,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub text: String,
    /// Nothing can be sent before something is done about it.
    pub is_obstacle: bool,
    pub way: Way,
}

/// What the user can do about a [`Note`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Way {
    /// Only wait.
    None,
    /// Say whether they [trust](Order::Trust) the folder.
    Trust,
    /// Choose another [model](Order::UseModel).
    Model,
    /// Choose [where the agent works](Order::WorkIn).
    Folder,
    /// [Try it again](Order::Again).
    Again,
    /// [Hide it](Order::HideNote).
    Hide,
}

/// The same as [`sepulkit_desktop::background::Strip`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Strip {
    /// What there's to say about all of them.
    pub head: Option<String>,
    /// As long as the user doesn't want to see more, the head stands for those that are running.
    pub can_fold: bool,
    pub can_stop_all: bool,
    pub commands: Vec<Command>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Command {
    pub id: String,
    pub line: String,
    /// What it's for, or how it has ended. It can be empty.
    pub about: String,
    /// In milliseconds since 1970.
    pub since: Option<i64>,
    pub is_running: bool,
    /// The user wants it to stop.
    pub is_stopping: bool,
    /// What it has printed lately, while the user [looks at it](Order::ShowOutput).
    pub output: Option<String>,
}

/// A model, and what the user can choose about it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    pub name: String,
    /// How much fits into it, in words.
    pub size: String,
    /// How hard it can think, from least to most.
    pub levels: Vec<String>,
    /// How long a conversation can get, if that makes a difference for its price.
    pub contexts: Vec<Context>,
    /// What its tokens cost, if the user gets a bill for that.
    pub price: Option<String>,
    /// Whose it is. `None` if that's GitHub Copilot.
    pub source: Option<String>,
}

/// What the user should know before a conversation goes on with another model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Move {
    /// That of the other model, see [`Model::source`].
    pub source: Option<String>,
    pub about: String,
}

/// The same as [`sepulkit_desktop::host::Context`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    pub tier: String,
    pub label: String,
    /// The size, and what it costs.
    pub about: String,
    pub is_default: bool,
}

/// A model with one of its levels and one of its contexts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub model: String,
    /// Without one, it's up to the model.
    pub level: Option<String>,
    /// Without one, it's the usual one.
    pub context: Option<String>,
}

/// Folders to choose from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "are", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Folders {
    /// Somebody has worked in these, the latest one first.
    Recent { folders: Vec<Folder> },
    /// The ones in another folder.
    Inside {
        /// This one. On Windows, there's a place above all drives, where nobody can work.
        folder: Folder,
        can_work: bool,
        /// The one above it.
        above: Option<String>,
        folders: Vec<Folder>,
        is_coming: bool,
        /// Why nobody knows what's in there.
        problem: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    /// The way in which its device writes it. Kotlin only sends it back.
    pub path: String,
    /// What people call it.
    pub name: String,
    /// The path, as people write it.
    pub shown: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Waiting {
    pub id: String,
    /// The start of it.
    pub line: String,
    /// So many pictures belong to it.
    #[serde(default)]
    pub pictures: usize,
    /// What it waits for, or why it's still on this phone.
    pub note: String,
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
    /// The user has looked for something, and it's there. So they should see it, and what's around it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_found: bool,
}

/// A row that's open, and the last one of those that are only there because of that.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    pub row: u32,
    pub last: u32,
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
