//! What Sepulkit adds to the Agent Host Protocol.
//!
//! Everything has a name that starts with `x-sepulkit`, or sits under the key `sepulkit` in a `_meta`
//! object. Clients that don't know these can ignore them and still use everything that AHP has.
//!
//! | Addition | Why AHP isn't enough |
//! |---|---|
//! | [`Identity`] in the results of `initialize` and `reconnect` | Nothing says that a host was restarted, and that the reply it was writing is gone |
//! | [`Welcome`], in the same place | What a client on another device may do, and where the device can be reached |
//! | [`ADDRESSES_CHANGED`] and [`LISTENING`], for other devices | Where the host can be reached from now on, and that it's still receiving a long message |
//! | [`Introduction`] in the parameters of `initialize` | A phone in a pocket doesn't say anything for long, and it isn't gone. And 9:00 is somewhere else at another time |
//! | [`Resume`] in the parameters of `reconnect` | A restarted host doesn't know how much of a chat its client wanted. It would send thousands of turns |
//! | [`DISPATCH`] | `dispatchAction` has no answer. After a lost connection, nobody knows whether a prompt arrived |
//! | [`FIND_FILES`] | The files for `@` in a prompt. AHP's `completions` can't say that there's more to come |
//! | [`FIND_TEXT`] | What was said in all conversations. AHP only has the list of sessions, and a client would have to load all of them |
//! | [`ADD_FILE`] | A file from the client's device for the agent. With AHP's `resourceWrite`, a client would have to know a good place for it |
//! | [`FIND_CALLS`] | A chat only has the calls of the turns that a client has loaded. This finds each one in a session, also by the end of its ID |
//! | [`FIND_PROMPTS`] | A chat only has the turns that a client has loaded, and prompts as people see them. This has them word for word, also by the ends of their IDs |
//! | [`READ_IMAGE`] | An image in the size that a client needs. `resourceRead` always has all of it, and a screenshot can take seconds on a slow line |
//! | [`USE_MODEL`] | AHP only has a model for each message, so a running agent can't be given another one |
//! | [`ALLOW_ALL`] | AHP only knows an answer to each single question, not that a session needn't ask any |
//! | [`MOVE_SESSION`] | AHP has an action for this, but only for agents that can work in several folders at once |
//! | [`GOES_ALONG`], and [`DeleteSession`] in the parameters of `disposeSession` | Chats have folders that are deleted together with them. The user should know before that what's in there, and the host that they know it |
//! | [`STOP_BACKGROUND`] and [`READ_BACKGROUND`] | In AHP, a chat says what goes on in the background. But nobody can stop it, or look at it without a terminal |
//! | [`BUILD_SERVERS`] | Servers of build tools stay after the commands that have started them. AHP doesn't know anything like that |
//! | [`GIVE_WORK`], and [`NewSession`] in the parameters of `createSession` | An agent can start another one or send it a prompt, and that one can do the same. Nothing says where that ends |
//! | [`HOST`], a channel | Signing in through the host, and the folders the user trusts |
//! | [`IMPORT`] | Sessions of other programs are looked for now and then. This looks now |
//! | [`CHOOSE`](crate::choices::CHOOSE) | Whether the host does something by itself that costs disk space or credits |
//! | [`SessionExtra`] in sessions | Whether the folder is trusted, which model is next, how full its context is, what everything has cost, what goes on in the background, where an imported session comes from, which agent has started one, whether only other agents have asked for what's new, and what's wrong with one |
//! | [`MessageExtra`] in messages | Which other agent has written one |
//! | [`ModelExtra`] in the models of an agent | AHP only says whether a model can see images, not whether it can hear recordings |
//! | [`Timing`] in the messages of new prompts | AHP has prompts that steer and prompts that wait. But mostly, people just send one, and what fits then depends on what the agent does by the time that it arrives |
//! | [`ImageExtra`] in the attachments of messages | How large an image is, so that a client can keep the right place for it |
//! | [`CallExtra`] in tool calls | How long a command has been running, whether it was cancelled or lost, which privileges an extension wants, and images that are for the user and not for the model |
//! | [`ImageInText`] in the `contentRef`s of answers | Where in the text an image or a recording belongs, and how large or long it is |
//! | [`recording`] in the addresses of recordings | How long one is, so that nobody has to load it for that |
//! | [`UsageExtra`] in the usage of turns | What a turn costs |
//! | [`ASK`](crate::ask::ASK) | One question to a model. AHP only has chats, and those stay in the user's list |
//! | Everything in [`attention`](crate::attention) | What needs the user, without everything else that happens |
//! | Everything in [`automations`](crate::automations) | What AHP doesn't have for prompts that start by themselves |
//! | Everything in [`changes`](crate::changes) | What a turn has changed, what was checked since then, and taking something back. AHP's changesets only know files |
//! | Everything in [`devices`](crate::devices) | Pairing other devices, and what they may do |
//! | Everything in [`extensions`](crate::extensions) | Programs that add tools, panels, commands and themes while Sepulkit runs |
//! | Everything in [`sources`](crate::sources) | Models from somebody else, for whoever has a key there |
//! | Everything in [`versions`](crate::versions) | Changing Sepulkit itself while it runs |
//! | Everything in [`web`](crate::web) | Looking something up on the web. Only the host has the sign-in for the search |

use std::collections::{BTreeMap, HashMap};

use ahp_types::{
    actions::StateAction,
    commands::PathStyle,
    common::Uri,
    state::{ContentRef, ModelSelection, SessionModelInfo},
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::{
    automations::RunResult,
    changes::Summary,
    choices::Choices,
    devices::Rights,
    extensions::Question,
    files,
    remote::address::Address,
    sources::{KeyPage, SourceOffer},
    versions::{ChangeEnd, RunningVersion, VersionChange},
};

/// The key in `_meta` objects.
pub const META: &str = "sepulkit";

/// Takes this out of a `_meta` object.
pub fn from_meta<T: DeserializeOwned>(meta: Option<&Map<String, Value>>) -> Option<T> {
    T::deserialize(meta?.get(META)?).ok()
}

pub fn to_meta(value: &impl Serialize) -> Option<Map<String, Value>> {
    let value = serde_json::to_value(value).ok()?;
    Some(Map::from_iter([(META.to_owned(), value)]))
}

/// Says which host answered. A restarted one has another `instance`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub instance: Uuid,
    pub version: String,
    /// The number of its process.
    pub process: u32,
}

/// What a client should know before everything else. It's in the same place as [`Identity`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Welcome {
    #[serde(flatten)]
    pub identity: Identity,
    /// What this client may do. The host refuses everything else.
    #[serde(default = "all_rights")]
    pub rights: Rights,
    /// The home folder of the user there. It's a good place to start when somebody chooses a folder,
    /// and `~` means this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<Uri>,
    /// How paths look there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_style: Option<PathStyle>,
    /// Only for clients on other devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<AboutDevice>,
    /// Only for clients that [rest](Introduction::rests): for so many seconds, they don't have to say
    /// anything. If it's missing, the host doesn't know that some do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silence: Option<u32>,
}

/// Hosts that don't say anything about rights don't know any devices either.
fn all_rights() -> Rights {
    Rights::Full
}

impl From<Identity> for Welcome {
    fn from(identity: Identity) -> Self {
        Self {
            identity,
            rights: all_rights(),
            home: None,
            path_style: None,
            device: None,
            silence: None,
        }
    }
}

/// What a client can say about itself when it says hello for the first time.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Introduction {
    /// The time zone of its user, such as `Europe/Berlin`. The host may be somewhere else, and have
    /// another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
    /// Whether it sleeps most of the time and still wants to hear of something. Then the host waits
    /// much longer until it takes the connection for dead, see [`Welcome::silence`]. Each device has
    /// one of these connections at most: a new one ends the last one.
    #[serde(default, skip_serializing_if = "is_false")]
    pub rests: bool,
}

/// The device that a host is on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AboutDevice {
    /// What it calls itself.
    pub name: String,
    /// Where it can be reached at the moment.
    pub addresses: Vec<Address>,
}

/// A notification for everyone who follows [`HOST`] or [`ATTENTION`](crate::attention::ATTENTION),
/// with [`AddressesChanged`]. The device can be reached at other addresses now. It's better to know
/// them before the old ones stop working.
pub const ADDRESSES_CHANGED: &str = "x-sepulkit/addressesChanged";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressesChanged {
    /// All of them.
    pub addresses: Vec<Address>,
}

/// A notification without anything in it. While a long message arrives from another device, whoever
/// gets it says this every now and then, on both sides. Otherwise, the other one would hear nothing
/// for so long that it would take the connection for dead.
pub const LISTENING: &str = "x-sepulkit/listening";

/// A notification from a client with [`ZoneChanged`]. Its user has come to another time zone since it has
/// said hello, and a connection can last for weeks. It counts for everything that they write after this.
pub const ZONE_CHANGED: &str = "x-sepulkit/timeZoneChanged";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneChanged {
    /// See [`Introduction::time_zone`].
    pub time_zone: String,
}

/// What the host should know about a client that comes back.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resume {
    /// How many of its newest turns the client wants of each chat, like `view.turns` in
    /// `subscribe`.
    #[serde(default)]
    pub turns: BTreeMap<Uri, u32>,
    /// The [instance](Identity::instance) that it was connected to. Another one can't know what it
    /// has missed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<Uuid>,
    /// See [`Introduction::time_zone`]. By now, it can be another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
}

/// A request with the parameters of AHP's `dispatchAction` that does the same, but has an answer:
/// [`Dispatched`] once everything is saved, or an error that says why nothing has changed.
///
/// Repeat it after a lost connection until there is an answer. The IDs in the action make sure
/// that it counts once.
pub const DISPATCH: &str = "x-sepulkit/dispatchAction";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dispatched {
    /// The host had done the same before, so nothing has changed.
    pub already: bool,
}

/// A request with [`UseModel`]. For the channel of a chat, it counts from the next question to the
/// model on, also if the agent is working. For [`HOST`], it's the model of new sessions.
pub const USE_MODEL: &str = "x-sepulkit/useModel";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UseModel {
    pub channel: Uri,
    pub model: ModelSelection,
    /// An agent wants this. New sessions also get what the user has chosen last for a chat, but not what an agent
    /// has.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_agent: bool,
}

/// A request to [`HOST`] with [`FindFiles`], answered with [`FoundFiles`]. It's for `@` in a prompt.
///
/// Reading a large project takes a while, so the answer has what's known after a moment. If that
/// isn't complete, ask the same again. With another question, the last one gets an empty answer at
/// once, because nobody needs it any more.
pub const FIND_FILES: &str = "x-sepulkit/findFiles";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindFiles {
    pub channel: Uri,
    pub folder: Uri,
    /// A part of a name or of a path, or some of its letters. Without it, it's what's at the top.
    pub text: String,
    /// How many to return.
    pub most: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundFiles {
    /// The best ones first.
    pub files: Vec<FoundFile>,
    /// If not, they may be old, or there may be better ones.
    pub is_complete: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundFile {
    /// From the folder on, with `/`.
    pub path: String,
    pub is_folder: bool,
}

/// A request with [`FindText`], answered with [`FoundText`]. It's for what was said in all conversations, also
/// in those of other programs that nobody has imported: prompts, answers, and what the user has said to a
/// call. What an agent thinks and what its calls return isn't there.
///
/// The host looks for what's new each time, and the first time, it has to read everything. So the answer has
/// what's known after a moment. If that isn't complete, ask the same again. With another question, the last
/// one gets an empty answer at once, because nobody needs it any more.
pub const FIND_TEXT: &str = "x-sepulkit/findText";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindText {
    /// A session, or [`HOST`] for all of them.
    pub channel: Uri,
    /// Some words. All of them have to be in the same prompt or answer, in any order, and each can be a part
    /// of a longer one. Those `"in quotes"` have to follow each other.
    pub text: String,
    /// How many sessions to return at most.
    pub most: u32,
    /// The same for the places in each of them.
    pub places: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundText {
    /// Those where the user has said it come first, and those where only a sub-agent has said it last. Among
    /// those that are alike, it's the one where somebody has said it last.
    pub sessions: Vec<FoundSession>,
    /// How many others there are.
    pub more: u32,
    /// If not, something may be missing.
    pub is_complete: bool,
    /// How many sessions the host still has to read, as far as it knows that.
    pub left: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundSession {
    pub session: Uri,
    /// The newest ones first, and those of sub-agents last. But if the user has said it and this was about all
    /// sessions, their newest place comes before all others.
    pub places: Vec<FoundPlace>,
    /// How many places there are, also those that aren't among these.
    pub count: u32,
}

/// Decides about the order of [`FoundText::sessions`]. The greatest one comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rank {
    is_from_user: bool,
    is_in_main_chat: bool,
    at: Timestamp,
}

impl FoundSession {
    /// For whoever puts the sessions of several hosts into one order.
    pub fn rank(&self) -> Option<Rank> {
        let place = self.places.first()?;
        let name = |channel: &str| Some(channel.split_once(":/")?.1.to_owned());
        Some(Rank {
            is_from_user: place.by == SaidBy::User,
            is_in_main_chat: name(&place.chat) == name(&self.session),
            at: place.at.parse().unwrap_or(Timestamp::UNIX_EPOCH),
        })
    }
}

/// A prompt or a text of an answer that has all of the words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundPlace {
    pub chat: Uri,
    /// The ID of the turn.
    pub turn: String,
    /// The ID of the part of the answer, or of the call to which the user has said it. Missing if it's the
    /// prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    pub at: String,
    pub by: SaidBy,
    /// The words and what's around them, in one line.
    pub text: String,
    /// Where the words start and end in there, in bytes of UTF-8.
    pub hits: Vec<(u32, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SaidBy {
    User,
    /// Whoever else has written a prompt, such as another agent or an automation.
    Other,
    /// The agent of the chat.
    // Also stands for anything a newer version may add, so it has to come last.
    #[serde(other)]
    Agent,
}

/// A request with [`FindCalls`], answered with [`FoundCalls`]. It's for calls that have ended, also those
/// from long before the turns that a client has.
///
/// Where an old output was cleared from a conversation, its agent only sees how the ID ends.
pub const FIND_CALLS: &str = "x-sepulkit/findCalls";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindCalls {
    /// The chat.
    pub channel: Uri,
    /// How the ID of the call ends. Without it, all calls are meant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_ends_with: Option<String>,
    /// The ID of a call. Then it's only about those that have ended before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// How many to return.
    pub most: u32,
}

/// There may be fewer than the client wants. For more, it asks again with the last one of these in
/// `before`, until there are none.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundCalls {
    /// The newest ones first.
    pub calls: Vec<FoundCall>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundCall {
    pub id: String,
    pub title: String,
    pub ended_at: String,
    /// `resourceRead` has everything that the agent got to see of it.
    pub output: Uri,
    /// The same for what the agent has called, as JSON. Hosts up to 0.9.0 don't say it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Uri>,
}

/// A request with [`FindPrompts`], answered with [`FoundPrompts`]. It's for everything that somebody has told
/// the agent of a chat, word for word as it got that: prompts, and what the user has said to a call.
///
/// If there's no room for all of it in a conversation, its agent only sees how the IDs of these turns end.
pub const FIND_PROMPTS: &str = "x-sepulkit/findPrompts";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindPrompts {
    /// The chat.
    pub channel: Uri,
    /// How the ID of a turn ends. What was said before that isn't meant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<String>,
    /// The same for a turn after which nothing is meant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundPrompts {
    /// The oldest ones first. If there's no such turn, there are none.
    pub prompts: Vec<FoundPrompt>,
    /// If these aren't all, the ID of the turn with which it goes on. For the rest, ask again with it in
    /// `first`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundPrompt {
    /// The ID of its turn, as the agent knows it. Clients may have another one for it.
    pub turn: String,
    pub at: String,
    /// It's from the agent if it's a question to the user. Their answer follows.
    pub by: SaidBy,
    /// The ID of the call, if it was said to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<String>,
    /// Images and recordings only have their names in there.
    pub text: String,
}

/// A request with [`ReadImage`], answered with [`SmallerImage`]. It's for images of conversations, and
/// for clients on other devices above all. Here, `resourceRead` is quicker.
pub const READ_IMAGE: &str = "x-sepulkit/readImage";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadImage {
    pub channel: Uri,
    pub uri: Uri,
    /// How many pixels the client can use at most. The image keeps its proportions.
    pub width: u32,
    pub height: u32,
}

/// If the original is a PNG, a JPEG or a WebP and small enough, it's that. Otherwise, it's a smaller
/// one, and always one of these three.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmallerImage {
    /// In Base64.
    pub data: String,
    pub content_type: String,
    /// How large the original is.
    #[serde(flatten)]
    pub size: ImageExtra,
}

/// A request with [`AddFile`], answered with [`AddedFile`]. It gives the agent of a session a file
/// that's only on the client's device, for example because the user has dropped it on the prompt.
/// The host keeps it until the session is deleted. [`Client::add_file`](crate::client::Client::add_file)
/// does all of this.
pub const ADD_FILE: &str = "x-sepulkit/addFile";

/// A piece of the file. They come one after the other, so that nothing else has to wait for a large
/// one. Each can be repeated.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddFile {
    /// The session.
    pub channel: Uri,
    /// The client makes it up, and it's the same for all pieces.
    pub id: Uuid,
    /// The name of the file, without its folder.
    pub name: String,
    /// How long the whole file is, in bytes.
    pub size: u64,
    /// Where in the file this piece begins. If something before it is missing, the answer is AHP's
    /// error for a conflict, and the client has to start again.
    pub position: u64,
    /// In Base64.
    pub data: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddedFile {
    /// Where the agent finds it, once it's complete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Uri>,
}

/// A request with [`MoveSession`]. From then on, the agent works in another folder. Only while it
/// isn't working. Everyone who follows the session gets AHP's `session/workingDirectoryReplaced`.
///
/// Old sessions often need this, because their folder doesn't exist any more. And a chat can become work on a project.
pub const MOVE_SESSION: &str = "x-sepulkit/moveSession";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveSession {
    /// The session.
    pub channel: Uri,
    /// Without one, it's a chat from then on, if the host [has them](HostState::has_chats).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<Uri>,
}

/// A request with [`GoesAlong`], answered with [`Along`]: what would be deleted together with these sessions, if the
/// user [agrees](DeleteSession) to that. That's what is in their [folders](SessionExtra::chat_folder), if nobody else
/// needs those. Changes nothing.
pub const GOES_ALONG: &str = "x-sepulkit/goesAlong";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoesAlong {
    /// AHP's root channel.
    pub channel: Uri,
    pub sessions: Vec<Uri>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Along {
    /// The folders that have anything in them.
    pub folders: Vec<Uri>,
    /// What's in there, the latest first. Only the first ones, if there are many.
    pub names: Vec<String>,
    /// How many there are.
    pub count: usize,
}

/// Under [`META`] in the parameters of `disposeSession`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSession {
    /// The folders that may go together with the session, with everything in them, because the user has heard that.
    /// Others stay, unless they're empty. So nobody loses anything because of a client that doesn't know chats, or
    /// because of what has happened since the question.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub with_folders: Vec<Uri>,
}

/// A request with [`StopBackground`], answered with [`Dispatched`] at once. When it has ended,
/// [`SessionExtra::background`] says so.
pub const STOP_BACKGROUND: &str = "x-sepulkit/stopBackground";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopBackground {
    /// The chat.
    pub channel: Uri,
    /// See [`InBackground::id`]. Without it, everything ends that goes on there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The agent of this session does it, so it knows that already.
    #[serde(default, skip_serializing_if = "is_false")]
    pub by_agent: bool,
}

/// A request with [`ReadBackground`], answered with [`BackgroundOutput`], as long as it's in
/// [`SessionExtra::background`].
pub const READ_BACKGROUND: &str = "x-sepulkit/readBackground";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadBackground {
    /// The chat.
    pub channel: Uri,
    /// See [`InBackground::id`].
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundOutput {
    /// The latest lines. All of it is in [`InBackground::file`].
    pub text: String,
    /// What its agent is about to hear of it, word for word: how it has ended, or that it does nothing. If
    /// the agent reads this in the result of a call before that, it doesn't hear it once more. Missing if
    /// there's no such news. Hosts before 0.8 never say it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A request with [`AskBuildServers`], answered with [`BuildServers`].
///
/// These are the servers of compilers and build tools that have stayed after the commands of agents, because the
/// next build is faster with them. Nobody has to look after them: most of them end by themselves when there's been
/// nothing to do for a while, and all of them end with their session. So no list of what goes on has them.
pub const BUILD_SERVERS: &str = "x-sepulkit/buildServers";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskBuildServers {
    /// A session, or the host for those of all sessions.
    pub channel: Uri,
    /// Ends them. Whoever is just using one has to start again. The answer says which ones that were.
    #[serde(default, skip_serializing_if = "is_false")]
    pub end: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildServers {
    pub servers: Vec<BuildServer>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildServer {
    /// What it belongs to, such as `Gradle` or `MSBuild`. Some build tools have several.
    pub name: String,
    /// The number of its process.
    pub process: u32,
    pub started_at: String,
}

/// A request with [`GiveWork`], answered with [`FromAgent`]. An agent asks this about its own session
/// before it gives work to another agent, a new one or one that's there already.
///
/// It's refused if that has gone too far since the user has last said something, and then the error
/// says what the agent should do instead. A prompt from an agent has the origin `agent`, because all
/// others count as a word from the user.
pub const GIVE_WORK: &str = "x-sepulkit/giveWork";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GiveWork {
    /// The session of the agent that asks.
    pub channel: Uri,
    /// It's about to create a session. Only prompts are counted, so it asks once more before the first
    /// one.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_new: bool,
    /// See [`MessageExtra::work`]. If that one has reached its limit, the answer says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<Uuid>,
    /// The call of the agent that this comes from, see [`CALL_MARK`](crate::CALL_MARK). Whatever becomes of
    /// this has the right of whoever has set that going.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<Uuid>,
    /// Whoever gets it is on another device, so nobody here knows what it costs there.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_elsewhere: bool,
}

/// Under [`META`] in the parameters of `createSession`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSession {
    /// The agent that creates it. What the user has said about [`ALLOW_ALL`] in its session counts in the
    /// new one, too. If it has chosen a folder outside of the user's project, the instructions there don't
    /// count as their words. Missing if it's the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<FromAgent>,
}

/// An agent that gives work to another one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FromAgent {
    #[serde(flatten)]
    pub starter: Starter,
    pub chain: Chain,
    /// The ID of the [source](ModelSource) that its model is from. Missing if that's Copilot. If nobody says which
    /// model a new session gets, it stays with that one: another source is another company, and only the user
    /// goes there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// The agent that has started a session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Starter {
    /// Its own session. Missing if that's on another device. It doesn't have to be there: it may have been
    /// deleted, or another program has had it once and it was never imported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Uri>,
    /// What that was called, as far as the host knows. It can be empty.
    pub title: String,
}

/// How a session goes back to the user. The default stands for one where they've had the last word.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chain {
    /// The session where they've had it. That one counts how often agents have given each other work
    /// since then. Missing if it's this one, or if it's on another device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<Uuid>,
    /// How many agents have started each other on the way from there.
    pub level: u32,
    /// See [`asked_in`](Self::asked_in). Missing if that's `root`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_in: Option<Uuid>,
}

impl Chain {
    /// The session where the user has asked for what these agents do. It's not always `root`: an agent can also
    /// give work to a session in which the user has said something before. `None` if it's on another device.
    pub fn asked_in(&self) -> Option<Uuid> {
        self.asked_in.or(self.root)
    }
}

/// How hard a model thinks. It's an ordinary setting of AHP: `configSchema` of the model has the
/// possible values.
pub const THINKING_LEVEL: &str = "thinkingLevel";

/// A model, and maybe how hard it thinks.
pub fn select_model(id: &str, level: Option<&str>) -> ModelSelection {
    let setting = |level: &str| (THINKING_LEVEL.to_owned(), level.into());
    ModelSelection {
        id: id.to_owned(),
        config: level.map(|level| HashMap::from([setting(level)])),
        extra: Map::new(),
    }
}

/// How long a conversation may get. An ordinary setting, too, with the name and the values that the
/// Copilot SDK has for it. Only models have it for which every token costs more in a long request.
///
/// If a choice says nothing about it, a session keeps what it has.
pub const CONTEXT_TIER: &str = "contextTier";

/// A value of [`CONTEXT_TIER`]: the conversation stays so short that everything costs the normal
/// price.
pub const DEFAULT_CONTEXT: &str = "default";

/// A value of [`CONTEXT_TIER`]: the conversation can get as long as the model allows.
pub const LONG_CONTEXT: &str = "long_context";

/// The same choice with this value for [`CONTEXT_TIER`].
pub fn with_context(mut selection: ModelSelection, tier: &str) -> ModelSelection {
    let config = selection.config.get_or_insert_default();
    config.insert(CONTEXT_TIER.to_owned(), tier.into());
    selection
}

/// What a choice says about [`CONTEXT_TIER`]. For models that have it, the host always says so.
pub fn context_of(selection: &ModelSelection) -> Option<&str> {
    selection.config.as_ref()?.get(CONTEXT_TIER)?.as_str()
}

/// The channel for everything about the host itself. Its state is [`HostState`], and the only
/// action is [`HOST_CHANGED`].
pub const HOST: &str = "x-sepulkit-host://";

/// An action with the whole new state as `host`.
pub const HOST_CHANGED: &str = "x-sepulkit/hostChanged";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostState {
    #[serde(flatten)]
    pub identity: Identity,
    pub sign_in: SignIn,
    /// Where models come from beside GitHub Copilot. If there's anything, people can work without having
    /// signed in. Missing if there isn't, or if the host is from before that.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ModelSource>,
    /// Who else has models for whoever has a key there, without those that are among the sources. See
    /// [`ADD_SOURCE`](crate::sources::ADD_SOURCE).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offers: Vec<SourceOffer>,
    /// The agent works in these and everything below them without asking, except for commands
    /// that can't be undone.
    pub trusted_folders: Vec<String>,
    /// The model that new sessions get, which is the one that was chosen last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelSelection>,
    /// What keeps the host from being ready, for the user. For example, it downloads something
    /// before it's used for the first time. New sessions wait for this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preparing: Option<String>,
    /// How many sessions of other programs are still to be imported. Missing if nothing is being
    /// imported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub importing: Option<u32>,
    /// More about the version. Missing if Sepulkit can't change it by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<RunningVersion>,
    /// Sepulkit is about to change to another version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<VersionChange>,
    /// Whether the host does what costs something. Missing if it can't be asked, because it's from
    /// before that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Choices>,
    /// Whether [`ALLOW_ALL`] is on in all sessions where the user hasn't said anything else. Missing if
    /// the host is from before that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allows_all: Option<bool>,
    /// Whether commands are mostly locked in where the user doesn't trust the folder. Each session says itself whether
    /// that's so [there](SessionExtra::locked).
    #[serde(default, skip_serializing_if = "is_false")]
    pub locks_strangers: bool,
    /// If a session has no folder when it's created, this host makes an empty one for it. Then it's a chat, so it
    /// belongs to no project, and its agent may do everything there without a question. Earlier hosts take the home
    /// folder of the user instead.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_chats: bool,
    /// How the last change has ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_change: Option<ChangeEnd>,
}

impl HostState {
    /// Whether nothing asks the user in this session.
    pub fn allows_all_in(&self, session: &SessionExtra) -> bool {
        session.allows_all.or(self.allows_all).unwrap_or_default()
    }

    /// What a device gets that may only watch. With the code, it could sign the host in to an
    /// account of its choice.
    pub fn for_viewers(&self) -> Self {
        let mut state = self.clone();
        if let SignIn::Waiting { .. } = state.sign_in {
            state.sign_in = SignIn::SignedOut { problem: None };
        }
        state
    }

    pub fn changed(&self) -> StateAction {
        StateAction::Unknown(serde_json::json!({ "type": HOST_CHANGED, "host": self }))
    }

    pub fn from_action(action: &StateAction) -> Option<HostState> {
        match action {
            StateAction::Unknown(action) if action["type"] == HOST_CHANGED => {
                HostState::deserialize(&action["host"]).ok()
            }
            _ => None,
        }
    }
}

/// A company or a server with models of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSource {
    /// What the IDs of its models start with, before a slash.
    pub id: String,
    /// For people.
    pub name: String,
    /// Why it couldn't say which models it has, the last time that the host has asked. Those from before
    /// are still in the list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// Whether the key is the problem, so it stays until the user enters another one.
    #[serde(default, skip_serializing_if = "is_false")]
    pub needs_key: bool,
    /// How many models it has. The list that every client gets may have fewer, see
    /// [`FIND_MODELS`](crate::sources::FIND_MODELS).
    #[serde(default)]
    pub models: u32,
    /// Where the user gets another key. Missing if it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<KeyPage>,
}

/// Whether the host can use the models of GitHub Copilot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SignIn {
    /// The host hasn't found out yet. If there are [other sources](HostState::sources), it only does that
    /// once the user wants Copilot.
    Unknown,
    SignedOut {
        /// Why the last attempt didn't work, or why the sign-in ended.
        problem: Option<String>,
    },
    /// The user has to enter the code at this address, on any device.
    Waiting { address: String, code: String },
    /// This computer has no keyring, and the host waits for another [`SIGN_IN`] that says whether
    /// plain text is fine.
    NoKeyring,
    SignedIn {
        account: Option<String>,
        /// The program whose sign-in Sepulkit shares, such as "the GitHub CLI". Missing if it's
        /// Sepulkit's own.
        through: Option<String>,
    },
}

/// A request to [`HOST`] with [`StartSignIn`]. It's answered at once, and [`SignIn`] shows how it
/// goes on. If the user is signing in already, that goes on.
pub const SIGN_IN: &str = "x-sepulkit/signIn";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartSignIn {
    pub channel: Uri,
    /// If this computer has no keyring: whether the token may be saved as plain text, in a file
    /// that only this user can read. Without an answer, the host asks with [`SignIn::NoKeyring`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plain_text: Option<bool>,
}

/// A request to [`HOST`] without other parameters. Also ends an attempt to sign in. If Sepulkit has
/// no sign-in of its own, it uses the one of another program again, if there is one.
pub const SIGN_OUT: &str = "x-sepulkit/signOut";

/// A request to [`HOST`] with [`TrustFolder`]. The answer is `null`, or [`StillTrusted`].
pub const TRUST_FOLDER: &str = "x-sepulkit/trustFolder";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustFolder {
    pub channel: Uri,
    pub folder: String,
    pub trusted: bool,
}

/// The user has taken back that they trust exactly this folder. That counts, but they also trust one above it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StillTrusted {
    pub folder: String,
    pub because_of: String,
}

impl StillTrusted {
    pub fn words(&self) -> String {
        format!(
            "You don't trust {} itself any more, but you still trust it because you trust {}.",
            self.folder, self.because_of
        )
    }
}

/// A request with [`AllowAll`]. There's an answer when it's saved.
///
/// While it's on, nothing in a session asks the user before a call, also in a folder that they don't
/// trust, and the question that's open is answered with yes. Only the user can switch it on, never an
/// agent. If a device has done that and loses its rights, it's off again.
///
/// An automation can have a new session for each of its runs. There's one choice for all of them then, whether
/// somebody says it in one of these or about the automation, see [`SessionExtra::for_all_runs`].
pub const ALLOW_ALL: &str = "x-sepulkit/allowAll";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllowAll {
    /// A session, an automation, or [`HOST`] for all sessions.
    pub channel: Uri,
    /// `None` takes back what was said before, so that a session goes by [`HostState::allows_all`] again. The
    /// runs of an automation go by the session whose agent has set it up before that. For [`HOST`], it's
    /// either on or off.
    #[serde(default)]
    pub on: Option<bool>,
    /// The ID of the tool call whose question the user answers with this. If that isn't open any more,
    /// the host refuses it and changes nothing: somebody may have said no in the meantime, and that was
    /// the user's last word. Missing if it isn't an answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<String>,
    /// The client has told the user that this is for all runs of an automation, as
    /// [`SessionExtra::for_all_runs`] says. An older one doesn't know that, and a yes only counts for what the
    /// user has read. So without this, it's only about the run of this session, and `None` means the same as
    /// everywhere else: what counts for all sessions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub for_all_runs: bool,
}

/// A request to [`HOST`] with [`ImportSessions`]. The host looks at once whether other programs have
/// recorded anything new. It answers with an [`ImportReport`] when everything of it is imported,
/// which can take minutes the first time. In the meantime, [`HostState::importing`] says how it goes.
pub const IMPORT: &str = "x-sepulkit/import";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportSessions {
    pub channel: Uri,
    /// Import everything. Otherwise it depends on the user's settings: some only want those
    /// sessions that they open. All of them are in the list in any case.
    #[serde(default)]
    pub all: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    /// How many sessions the other programs have, except for those that the user has deleted in
    /// Sepulkit.
    pub sessions: u32,
    /// How many of them were imported now for the first time, and how many have got something new.
    pub new: u32,
    pub updated: u32,
    pub problems: Vec<ImportProblem>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportProblem {
    /// Missing if it isn't about a single one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Uri>,
    /// In words for the user.
    pub problem: String,
}

/// A request to [`HOST`] with [`StopHost`]. The host ends as soon as it has answered. Commands that
/// are running are stopped, and the agents go on when a host starts again.
pub const STOP_HOST: &str = "x-sepulkit/stopHost";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopHost {
    pub channel: Uri,
    /// The [instance](Identity::instance) that should end. If the answer gets lost, the client asks
    /// again, and by then it may be the next host that hears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<Uuid>,
}

/// Under [`META`] in the answer to AHP's `listSessions`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListExtra {
    /// The host is still looking for the sessions of other programs, so some are missing. They come
    /// with `root/sessionAdded`, and are in later answers.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_looking: bool,
}

/// Under [`META`] in the state of a session and in lists of sessions.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionExtra {
    /// Missing in lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trusted: Option<bool>,
    /// Whether its commands are locked in, because the user doesn't trust the folder. If not, each of them asks there. If
    /// everything is allowed, it's how it would be otherwise. Never set in lists.
    #[serde(default, skip_serializing_if = "is_false")]
    pub locked: bool,
    /// The model of the next question. Missing in lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelSelection>,
    /// Why the session can't be opened. Its file is still there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damaged: Option<String>,
    /// Its model doesn't exist any more, so the user has to choose another one before the agent can
    /// go on. Never set in lists.
    #[serde(default, skip_serializing_if = "is_false")]
    pub model_missing: bool,
    /// Its folder doesn't exist any more. [`MOVE_SESSION`] gives it another one. Never set in
    /// lists.
    #[serde(default, skip_serializing_if = "is_false")]
    pub folder_missing: bool,
    /// It belongs to no project, so it has no `project` either. But when it gives one up, only this says so, because in
    /// AHP's `root/sessionSummaryChanged`, a project can't go.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_chat: bool,
    /// The folder that the host has made for a chat. It's this one, or the one whose agent has started this, and it
    /// may have moved to a project since then. The folder can go with the last session that has it, see
    /// [`GOES_ALONG`], unless an automation works there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_folder: Option<Uri>,
    /// Missing if it's from Sepulkit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import: Option<ImportExtra>,
    /// Missing if the user has started it, or if nobody knows. For an [imported](Self::import) session, this can
    /// come, change or go at any time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_by: Option<Starter>,
    /// The names of the prompts that only go on once the user wants that, because they've stopped the agent,
    /// or it has failed. Others don't care about that, so a turn may be running all the same. Missing in
    /// lists.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<String>,
    /// Only other agents have asked for what's new here, and they wait for it themselves. So no device
    /// rings when it's done, only if something has failed or if the agent asks something.
    #[serde(default, skip_serializing_if = "is_false")]
    pub for_agents: bool,
    /// What the user has said about [`ALLOW_ALL`] in this session. Missing if it goes by
    /// [`HostState::allows_all`], see [`HostState::allows_all_in`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allows_all: Option<bool>,
    /// An automation has made this session for one of its runs, and what the user says here about
    /// [`ALLOW_ALL`] is for all of its runs, also for those that are still to come. Not if it only runs once, and
    /// not after they've said something in here that's [only about this one](AllowAll::for_all_runs).
    #[serde(default, skip_serializing_if = "is_false")]
    pub for_all_runs: bool,
    /// An automation has made this session for a run, and the user hasn't done anything here themselves. So
    /// there's nothing in it but what has come of that run.
    #[serde(default, skip_serializing_if = "is_false")]
    pub only_run: bool,
    /// What has come of that run. The automation says it, too, but only as long as it's there, and what runs a
    /// single time is gone right after that. Missing as long as the run isn't over, and after an outage, because
    /// mostly, it goes on by itself then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_result: Option<RunResult>,
    /// How full the model's memory is. Missing in lists, and before the first question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    /// What it has cost until now. Missing in lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
    /// The part of `cost` that only kept the conversation in the cache of the model's server, while
    /// nobody asked anything. Missing if that's nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_of_keeping: Option<Cost>,
    /// What has come of that. Missing as long as nobody knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_of_keeping: Option<UseOfKeeping>,
    /// What everybody has used for what the user has last said here. Missing as long as that's only this
    /// session itself, and in lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub together: Option<Together>,
    /// What it costs to change the thinking level now, because the model then has to read the whole
    /// conversation again. Missing if it doesn't have to, or if the next question makes it do so
    /// anyway: before the first one, after a long break, or if another level was just chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_of_new_level: Option<Cost>,
    /// The time zone of whoever has written the last prompt, such as `Europe/Berlin`. When the agent
    /// sets up something for 9:00, it's 9:00 there. Missing in lists, and if nobody knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
    /// What goes on in the background, and what has ended there by itself without the agent knowing it
    /// yet. The latest comes last.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub background: Vec<InBackground>,
}

impl SessionExtra {
    /// Whether the agent will go on by itself, although no turn is running.
    pub fn will_go_on(&self) -> bool {
        self.background.iter().any(|it| it.awaited)
    }
}

/// Whether it has helped to keep a conversation in the cache of the model's server while nobody asked anything.
/// Only what the server has said about the next request counts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UseOfKeeping {
    /// How often that request still found it there, and wouldn't have without this.
    pub helped: usize,
    /// What that has saved. Otherwise, the server would have had to read all of it again. Missing if nobody knows
    /// the price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved: Option<Cost>,
    /// How often it was for nothing. Mostly, the user has come back too late.
    pub in_vain: usize,
    /// What that has cost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_in_vain: Option<Cost>,
    /// What it has cost since the last request. Nobody knows yet whether that helps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_for_next: Option<Cost>,
}

/// A command that goes on although its call has returned, or a program that an [extension](Self::extension)
/// keeps running.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InBackground {
    /// The one of its call, if it's from one.
    pub id: String,
    pub kind: BackgroundKind,
    /// Its first line, or as much of it as fits.
    pub command: String,
    pub started_at: String,
    /// The ID of the turn that has started it, if its prompt has a UUID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<String>,
    /// Gets everything that it writes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Uri>,
    /// The agent waits for its end and then goes on by itself, even if its turn is over by now. So
    /// what somebody wanted from it isn't done yet.
    #[serde(default, skip_serializing_if = "is_false")]
    pub awaited: bool,
    /// The agent doesn't wait for it any more, because it has done hardly anything for a long time, or
    /// because it goes on for an hour longer than it should. Maybe it hangs, or it's a server after all. If
    /// it ends one day, the agent goes on all the same.
    #[serde(default, skip_serializing_if = "is_false")]
    pub silent: bool,
    /// Missing as long as it's running. After that, it's only here until the agent knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<BackgroundEnd>,
    /// The one that has started it. It goes on with it when somebody uses it the next time, and then it starts
    /// it again if somebody has stopped it. The agent doesn't hear of its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackgroundKind {
    /// It should stay until somebody stops it.
    Server,
    /// It comes to an end, and the agent waits for that.
    #[serde(other)]
    Task,
}

/// How a command in the background has ended, unless somebody has stopped it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "how", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum BackgroundEnd {
    /// By itself.
    Exited {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<i32>,
    },
    /// It has reached the limit that the agent had given it, and did nothing any more.
    TimedOut,
    /// It had done hardly anything for a long time, and nothing had happened in the session either. So
    /// the host has stopped it.
    Forgotten,
    /// Together with the host. If that has died, nobody knows how far the command got.
    #[serde(other)]
    WithHost,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// About a session that another program has recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportExtra {
    /// So far only `copilot`, which stands for everything from GitHub Copilot.
    pub from: String,
    pub client: ImportClient,
    /// The user has gone on with it in Sepulkit.
    #[serde(default, skip_serializing_if = "is_false")]
    pub continued: bool,
    /// Sepulkit doesn't have all of it yet. The rest comes when somebody opens it, or in the
    /// background. In the state of a session, the chat only shows its end until then.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_coming: bool,
    /// What's missing in it, or why it can't be imported, in words for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// The program that was used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImportClient {
    /// The GitHub Copilot app for the desktop.
    Desktop,
    /// The Copilot CLI.
    Cli,
    #[serde(other)]
    Other,
}

/// Under [`META`] in a message that the user hasn't written. Its `origin` says what has: `agent`,
/// `automation`, or `tool` for an extension.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageExtra {
    /// The name of the agent, the automation or the extension.
    pub sender: String,
    /// If it's from an agent that works for an automation: the ID of the prompt with which that has begun.
    /// So this belongs to the same run, and it counts for its limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<Uuid>,
    /// If it's from an agent: the session where the user has asked for this, see [`Chain::asked_in`]. That one
    /// says what all of it costs [together](SessionExtra::together).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_in: Option<Uuid>,
}

impl MessageExtra {
    /// Under these, the fields are in there. Only the host and agents can say that.
    pub const FIELDS: [&str; 3] = ["sender", "work", "askedIn"];
}

/// Under [`META`] in a model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelExtra {
    /// Whether it can hear recordings.
    #[serde(default, skip_serializing_if = "is_false")]
    pub supports_audio: bool,
    /// Missing if nobody knows that, or if the user doesn't get a bill for each token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prices: Option<ModelPrices>,
}

impl ModelExtra {
    pub fn of(model: &SessionModelInfo) -> Self {
        from_meta(model.meta.as_ref()).unwrap_or_default()
    }
}

/// What a million tokens cost, in dollars. What the model finds in its cache costs less, and it's most of what it reads.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPrices {
    /// Those that it reads.
    pub input: f64,
    /// Those that it writes.
    pub output: f64,
}

impl ModelPrices {
    /// `A million tokens cost $3 in and $15 out.`
    pub fn words(&self) -> String {
        match self.is_free() {
            true => "This model costs nothing.".into(),
            false => {
                let (input, output) = (price(self.input), price(self.output));
                format!("A million tokens cost {input} in and {output} out.")
            }
        }
    }

    /// `$3 in, $15 out`, for a place that says how many tokens that is.
    pub fn short(&self) -> String {
        match self.is_free() {
            true => "free".into(),
            false => format!("{} in, {} out", price(self.input), price(self.output)),
        }
    }

    fn is_free(&self) -> bool {
        self.input <= 0.0 && self.output <= 0.0
    }
}

/// `$3`, `$2.50` or `$0.075`. With small models, a fraction of a cent makes a difference.
fn price(dollars: f64) -> String {
    let exact = format!("{dollars:.4}");
    let short = exact.trim_end_matches('0');
    match short.split_once('.') {
        Some((whole, "")) => format!("${whole}"),
        Some((_, part)) if part.len() == 1 => format!("${short}0"),
        _ => format!("${short}"),
    }
}

/// Under [`META`] in the message of a `chat/pendingMessageSet`: what the client knows about when the agent
/// should get it.
///
/// Mostly, people just send a prompt. What that means depends on what the agent does by the time that it
/// arrives, and the client can't know that. It may have been without a connection for an hour. So it only says
/// what it knows, and the host decides.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Timing {
    /// The user hasn't said when, so the agent gets it before its next step. But if it works for an
    /// automation, that would end the run, and mostly, the user means something else. So then, it comes after
    /// this turn.
    ///
    /// The `kind` is only what the client takes for likely. Older hosts go by it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub undecided: bool,
    /// The ID of the call that waited for the user's permission when they wrote this, if they could see that.
    /// As long as it still waits, the prompt takes the place of the answer, also in a run. Whatever the
    /// agent has asked since then, this isn't the answer to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
}

impl Timing {
    /// Under these, the fields are in there. They're only for the way to the host, so nobody gets them back.
    pub const FIELDS: [&str; 2] = ["undecided", "asked"];
}

/// Under [`META`] in an attachment that's an image: its size in pixels, if the host knows it. Then a
/// client can keep a place for it before it's loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageExtra {
    pub width: u32,
    pub height: u32,
}

/// What a model sees of a session, in tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    pub used: u64,
    pub limit: u64,
}

/// Under [`META`] in a tool call.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallExtra {
    /// When it started. Only while it's running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// How long it ran, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<i64>,
    /// Missing if the call came to its end by itself, with or without an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<CallEnding>,
    /// Where the `structuredContent` of the result is, if it's too large to be in there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<ContentRef>,
    /// The call publishes an extension, and the user is asked about its privileges, or was. `confirmationTitle` says the same in one text, for clients that don't know this. It can
    /// have [other reasons](crate::extensions::other_reasons), too, and those have to be shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<Box<Question>>,
    /// The images that the call shows to the user. Those in its `content` are for the model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<ShownPicture>,
}

/// What a call has thrown away. That's in the `structuredContent` of its result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThrownAway {
    /// How many files `sepulkit saved` can bring back.
    pub saved: usize,
    /// What it can't, and why.
    pub not_saved: Option<String>,
}

impl ThrownAway {
    pub fn of(details: Option<&Map<String, Value>>) -> Self {
        let get = |name| details?.get(name);
        let files = get("saved").and_then(|it| it.get("files")?.as_u64());
        Self {
            saved: usize::try_from(files.unwrap_or_default()).unwrap_or(usize::MAX),
            not_saved: get("not_saved").and_then(|it| Some(it.as_str()?.into())),
        }
    }

    /// For the user, a sentence for each.
    pub fn describe(&self) -> Vec<String> {
        let files = match self.saved {
            1 => "1 file".into(),
            files => format!("{} files", grouped(files)),
        };
        let saved = (self.saved > 0).then(|| format!("Saved {files} that this throws away"));
        let not_saved = self.not_saved.as_ref();
        let not_saved = not_saved.map(|what| format!("Not saved: {}", what.replace('`', "")));
        saved.into_iter().chain(not_saved).collect()
    }
}

/// An image or a recording that an answer shows, as in `![A chart](out/chart.png)`. The host keeps a copy of
/// that file, and a `contentRef` after the text says where. AHP has no place there for anything else that a
/// client has to know. So the address of the content says it, too, and reading it works all the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageInText {
    /// The address of the content without all that.
    pub content: Uri,
    /// What the text calls it. In the example, that's `out/chart.png`.
    pub address: String,
    pub size: Option<ImageExtra>,
    /// The same as in [`recording`].
    pub millis: Option<u64>,
}

impl ImageInText {
    pub fn uri(&self) -> Uri {
        let mut uri = format!("{}?address=", self.content);
        files::encode(self.address.as_bytes(), &mut uri);
        if let Some(ImageExtra { width, height }) = self.size {
            uri.push_str(&format!("&width={width}&height={height}"));
        }
        if let Some(millis) = self.millis {
            uri.push_str(&format!("&millis={millis}"));
        }
        uri
    }

    /// The name of its file, for whoever has nothing better to call it.
    pub fn name(&self) -> String {
        let name = self.address.rsplit(['/', '\\']).next().unwrap_or_default();
        let decoded = files::decode(name).and_then(|name| String::from_utf8(name).ok());
        decoded.unwrap_or_else(|| name.to_owned())
    }

    /// `None` if it's another content.
    pub fn from_uri(uri: &str) -> Option<Self> {
        let (content, _) = uri.split_once('?')?;
        let side = |name| field(uri, name)?.parse().ok();
        let size = side("width").zip(side("height"));
        Some(Self {
            content: content.to_owned(),
            address: String::from_utf8(files::decode(field(uri, "address")?)?).ok()?,
            size: size.map(|(width, height)| ImageExtra { width, height }),
            millis: millis(uri),
        })
    }
}

/// The address of a recording that the host has at `content`, if it takes so many milliseconds to hear all of
/// it. A client can say that before it loads any of it. Reading it works all the same.
pub fn recording(content: Uri, millis: Option<u64>) -> Uri {
    match millis {
        Some(millis) => format!("{content}?millis={millis}"),
        None => content,
    }
}

/// How long the recording at this address is, in milliseconds. `None` if the host doesn't know it.
pub fn millis(uri: &str) -> Option<u64> {
    field(uri, "millis")?.parse().ok()
}

/// What an address says about its content.
fn field<'a>(uri: &'a str, name: &str) -> Option<&'a str> {
    let (_, fields) = uri.split_once('?')?;
    let mut fields = fields.split('&').filter_map(|field| field.split_once('='));
    fields.find(|(it, _)| *it == name).map(|(_, value)| value)
}

/// What the address of an image or a recording starts with. The hash of its content follows, and then maybe more
/// about it, behind a `?`.
pub const BLOB: &str = "x-sepulkit-content:/blob/";

/// In bytes, for each file in a message. Model servers don't take more either.
pub const LARGEST_ATTACHMENT: usize = 20 * 1024 * 1024;

/// The address of an image that nobody could find any more when a session of another program was
/// copied. Reading it says so.
pub const MISSING: &str = "x-sepulkit-content:/missing";

/// The same for one that an answer names.
pub const NOT_FOUND: &str = "x-sepulkit-content:/not-found";

/// Whether there will never be anything at this address. So a client needs less space for it.
pub fn is_missing(uri: &str) -> bool {
    matches!(uri, MISSING | NOT_FOUND)
}

/// An image that's for the user. If nobody could find it when it was copied, it's [`MISSING`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShownPicture {
    pub uri: Uri,
    pub name: String,
    /// So that a client can keep the right place for it.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub size: Option<ImageExtra>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CallEnding {
    /// It was cancelled while it ran.
    Cancelled,
    /// The host died while it ran, or it couldn't be cancelled. Nobody knows what it has done.
    Unknown,
    /// It couldn't run, for example because its arguments were broken.
    NotRun,
    /// Another program was still running it when Sepulkit looked there.
    Unfinished,
}

/// Under [`META`] in a system notification: what it's about. Its text says the same in words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum NoteExtra {
    /// From here on, the model doesn't see everything any more that came before.
    FreshStretch {
        why: StretchReason,
        /// How many old outputs were taken out.
        cleared: u32,
        /// How many images went out, with them or alone. Missing if there were none, or if nobody has counted
        /// them.
        #[serde(default, skip_serializing_if = "is_zero")]
        images: u32,
        /// The same for recordings.
        #[serde(default, skip_serializing_if = "is_zero")]
        recordings: u32,
        /// Whether a summary has replaced the oldest part.
        summarised: bool,
    },
    /// The user has steered the agent, so this turn has ended here, and the next one goes on with
    /// its work. AHP calls it complete.
    Steered,
    /// The model declined to go on, so the turn has ended here.
    Refused,
    /// The agent repeated itself, and was told so.
    Repeating,
    /// A reply ended too early, so the model was asked to go on.
    CutOff,
    /// An extension had something to say to the agent. The text says which one.
    Extension,
    /// The agent got to know what extensions can do for it. Users don't need to read that.
    News,
    /// Something that went on in the background has ended. The first line says what it was and how it
    /// has ended, and the rest is the end of its output.
    Background,
    /// Another program was still at work on this turn when Sepulkit looked there, or it was closed in
    /// the middle of it. AHP can only call the turn cancelled, but nobody has stopped it.
    Unfinished,
    /// What the turn has changed, and what was checked since then.
    Changes(Summary),
    /// Anything else, also what a newer host may add.
    #[serde(other)]
    Other,
}

fn is_zero<T: Default + PartialEq>(count: &T) -> bool {
    *count == T::default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StretchReason {
    /// Sepulkit has other tools now.
    NewTools,
    /// The user has changed their mind about which folders they trust, so other instructions count.
    NewTrust,
    /// The server had rejected the conversation, or the model had kept refusing to go on. So
    /// whatever could be the reason was taken out.
    Repair,
    /// The model couldn't have taken the conversation any more.
    TooLong,
    /// After a long break, the server doesn't have the conversation in its cache any more, so all of
    /// it has to be paid for again. That was a good moment to make it smaller.
    Break,
    /// The conversation had reached its limit. That's normal upkeep, and nothing that the user has
    /// to care about.
    // Also stands for anything a newer version may add, so it has to come last.
    #[serde(other)]
    Full,
}

/// Under [`META`] in the usage of a turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageExtra {
    pub cost: Cost,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cost {
    /// Billionths of one `unit`, everything together.
    pub nanos: u64,
    /// That's always `copilot_ai_credit`.
    pub unit: String,
    /// So much of `nanos` was paid in dollars, to somebody else than GitHub. Each of them counts as a hundred
    /// credits. Whoever doesn't know this shows all of it in credits.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub in_dollars: u64,
    /// Nobody has said what all of it, or a part of it, really was. That's so if a reply had to end
    /// early for a new message.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_estimate: bool,
}

/// Billionths of a credit.
const DOLLAR: f64 = 100e9;

impl Cost {
    pub fn credits(nanos: u64) -> Self {
        Self {
            nanos,
            unit: "copilot_ai_credit".into(),
            in_dollars: 0,
            is_estimate: false,
        }
    }

    /// `1.3 credits`, `$0.42` or `1.3 credits and $0.42`, and with an `about` before that if it's an
    /// estimate.
    pub fn words(&self) -> String {
        self.about(self.amount())
    }

    /// What's less than something is vague enough.
    fn about(&self, amount: String) -> String {
        match self.is_estimate && !amount.starts_with("less than") {
            true => format!("about {amount}"),
            false => amount,
        }
    }

    /// Compared with a limit in credits: `6 of 200 credits`, `$0.42 of $2.00`, or `44 of 200 credits, with
    /// $0.42` if it's both.
    pub fn words_of(&self, limit: u32) -> String {
        let most = self.as_limit(limit);
        self.about(
            match (self.nanos.saturating_sub(self.in_dollars), self.in_dollars) {
                (_, 0) => format!("{} of {most}", self.number(self.nanos)),
                (0, in_dollars) => format!("{} of {most}", dollars(in_dollars)),
                (_, in_dollars) => {
                    let (number, in_dollars) = (self.number(self.nanos), dollars(in_dollars));
                    format!("{number} of {most}, with {in_dollars}")
                }
            },
        )
    }

    /// A limit in credits for something that has cost this: `200 credits`, or `$2.00` if all of it was paid in
    /// dollars.
    pub fn as_limit(&self, credits: u32) -> String {
        Self::limit(credits, self.is_in_dollars())
    }

    /// Whether all of it was paid in dollars.
    pub fn is_in_dollars(&self) -> bool {
        self.in_dollars > 0 && self.in_dollars >= self.nanos
    }

    /// What [`words_of`](Self::words_of) would say about something that hasn't cost anything yet.
    pub fn nothing_of(limit: u32, in_dollars: bool) -> String {
        let nothing = if in_dollars { "$0" } else { "0" };
        format!("{nothing} of {}", Self::limit(limit, in_dollars))
    }

    /// The same as [`as_limit`](Self::as_limit) for something like that.
    pub fn limit(credits: u32, in_dollars: bool) -> String {
        match in_dollars {
            true => dollars(u64::from(credits) * 1_000_000_000),
            false => counted(credits as usize, "credit", "credits"),
        }
    }

    fn amount(&self) -> String {
        let in_credits = self.nanos.saturating_sub(self.in_dollars);
        match (in_credits, self.in_dollars) {
            (_, 0) => self.in_credits(in_credits),
            (0, in_dollars) => dollars(in_dollars),
            (_, in_dollars) => {
                format!(
                    "{} and {}",
                    self.in_credits(in_credits),
                    dollars(in_dollars)
                )
            }
        }
    }

    fn in_credits(&self, nanos: u64) -> String {
        let (one, many) = match &*self.unit {
            "copilot_ai_credit" => ("credit", "credits"),
            other => (other, other),
        };
        let number = self.number(nanos);
        let unit = if number == "1" { one } else { many };
        format!("{number} {unit}")
    }

    fn number(&self, nanos: u64) -> String {
        let amount = nanos as f64 / 1e9;
        let number = match amount {
            0.0 => "0".to_owned(),
            ..0.01 => return "less than 0.01".into(),
            ..10.0 => format!("{amount:.2}"),
            _ => grouped(amount.round() as usize),
        };
        match number.contains('.') {
            true => number.trim_end_matches('0').trim_end_matches('.').into(),
            false => number,
        }
    }
}

/// `$0.42`, for billionths of a credit.
pub(crate) fn dollars(nanos: u64) -> String {
    match nanos as f64 / DOLLAR {
        ..0.01 => "less than $0.01".into(),
        amount @ ..100.0 => format!("${amount:.2}"),
        amount => format!("${}", grouped(amount.round() as usize)),
    }
}

/// What everybody has used for what the user has said in a session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Together {
    /// By this session and by all others that work for it, since the user has last said something here. What
    /// this one does for somebody else isn't in there.
    pub cost: Cost,
    /// How many others that are.
    pub others: usize,
    /// There's at least one more on another device. What that uses isn't known here, so it isn't in `cost`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_more: bool,
}

impl Together {
    /// `3,400 credits with 4 other agents since your last word`. What matters most comes first, because there
    /// may not be room for all of it.
    pub fn words(&self) -> String {
        let cost = match self.is_more {
            true => format!("at least {}", self.cost.amount()),
            false => self.cost.words(),
        };
        let others = match self.others {
            0 => String::new(),
            1 => " with another agent".into(),
            others => format!(" with {} other agents", grouped(others)),
        };
        format!("{cost}{others} since your last word")
    }
}

/// `1 credit` or `15,400 credits`
fn counted(number: usize, one: &str, many: &str) -> String {
    let unit = if number == 1 { one } else { many };
    format!("{} {unit}", grouped(number))
}

/// `15,400`
pub fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.char_indices() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// In hundredths of a credit, and of a dollar.
    fn cost(credits: u64, dollars: u64) -> Cost {
        let in_dollars = dollars * 1_000_000_000;
        Cost {
            in_dollars,
            ..Cost::credits(credits * 10_000_000 + in_dollars)
        }
    }

    /// Cheap models differ by fractions of a cent.
    #[test]
    fn a_price_is_as_exact_as_it_has_to_be() {
        for (input, output, words, short) in [
            (
                3.0,
                15.0,
                "A million tokens cost $3 in and $15 out.",
                "$3 in, $15 out",
            ),
            (
                0.075,
                0.3,
                "A million tokens cost $0.075 in and $0.30 out.",
                "$0.075 in, $0.30 out",
            ),
            (
                0.0,
                1.25,
                "A million tokens cost $0 in and $1.25 out.",
                "$0 in, $1.25 out",
            ),
            (0.0, 0.0, "This model costs nothing.", "free"),
        ] {
            let prices = ModelPrices { input, output };
            assert_eq!(
                (prices.words(), prices.short()),
                (words.into(), short.into())
            );
        }
        assert_eq!(Cost::nothing_of(200, true), "$0 of $2.00");
        assert_eq!(Cost::nothing_of(1, false), "0 of 1 credit");
    }

    #[test]
    fn people_see_whom_they_pay() {
        for (cost, words, of_200) in [
            (cost(0, 0), "0 credits", "0 of 200 credits"),
            (cost(130, 0), "1.3 credits", "1.3 of 200 credits"),
            (cost(0, 42), "$0.42", "$0.42 of $2.00"),
            (cost(0, 123_450), "$1,235", "$1,235 of $2.00"),
            (
                cost(130, 1_250),
                "1.3 credits and $12.50",
                "1,251 of 200 credits, with $12.50",
            ),
            (
                Cost {
                    is_estimate: true,
                    ..cost(0, 210)
                },
                "about $2.10",
                "about $2.10 of $2.00",
            ),
            (
                Cost {
                    nanos: 500_000_000,
                    in_dollars: 500_000_000,
                    is_estimate: true,
                    ..cost(0, 0)
                },
                "less than $0.01",
                "less than $0.01 of $2.00",
            ),
        ] {
            assert_eq!((&*cost.words(), &*cost.words_of(200)), (words, of_200));
        }
        assert_eq!(cost(100, 0).words_of(1), "1 of 1 credit");
        // Earlier versions of Sepulkit only know these two.
        let shown = serde_json::to_value(cost(130, 0)).unwrap();
        assert_eq!(
            shown,
            json!({ "nanos": 1_300_000_000_u64, "unit": "copilot_ai_credit" })
        );
    }

    #[test]
    fn what_all_have_used_says_if_that_is_not_everything() {
        let words = |credits: u64, is_estimate, others, is_more| {
            let cost = Cost {
                is_estimate,
                ..cost(credits * 100, 0)
            };
            let together = Together {
                cost,
                others,
                is_more,
            };
            together.words()
        };
        for (words, expected) in [
            (
                words(3_400, false, 4, false),
                "3,400 credits with 4 other agents",
            ),
            (
                words(12, true, 1, false),
                "about 12 credits with another agent",
            ),
            (words(1, true, 0, true), "at least 1 credit"),
        ] {
            assert_eq!(words, format!("{expected} since your last word"));
        }
    }

    #[test]
    fn the_address_of_an_image_says_where_it_belongs() {
        let image = |address: &str, size| ImageInText {
            content: "x-sepulkit-content:/blob/ab12".into(),
            address: address.into(),
            size,
            millis: None,
        };
        let size = ImageExtra {
            width: 640,
            height: 480,
        };
        let chart = image("out/a chart&width=1.png?", Some(size));
        let expected = "x-sepulkit-content:/blob/ab12?address=\
                        out/a%20chart%26width%3D1.png%3F&width=640&height=480";
        assert_eq!(chart.uri(), expected);
        for (image, name) in [
            (chart, "a chart&width=1.png?"),
            (image("C:\\é\\my%20cat.png", None), "my cat.png"),
            (image("100%.png", None), "100%.png"),
            (image("", None), ""),
            (
                ImageInText {
                    millis: Some(61_500),
                    ..image("out/end.ogg", None)
                },
                "end.ogg",
            ),
        ] {
            assert_eq!(image.name(), name);
            assert_eq!(ImageInText::from_uri(&image.uri()), Some(image));
        }
        for other in [
            "x-sepulkit-content:/blob/ab12",
            "x:/a?width=1&height=2",
            "x:/a?address=%",
        ] {
            assert_eq!(ImageInText::from_uri(other), None, "{other}");
        }
    }

    #[test]
    fn the_address_of_a_recording_says_how_long_it_is() {
        let content = || "x-sepulkit-content:/blob/ab12".to_owned();
        let address = recording(content(), Some(61_500));
        assert_eq!(address, "x-sepulkit-content:/blob/ab12?millis=61500");
        assert_eq!(millis(&address), Some(61_500));
        assert_eq!(recording(content(), None), content());
        for other in [&*content(), "x:/a?millis=long", "x:/a?width=5"] {
            assert_eq!(millis(other), None, "{other}");
        }
    }

    #[test]
    fn the_host_state_travels_in_an_ordinary_action() {
        let page = |address: &str| KeyPage {
            address: address.into(),
            advice: "Set a limit.".into(),
        };
        let state = HostState {
            identity: Identity {
                instance: Uuid::now_v7(),
                version: "1.2.3".into(),
                process: 42,
            },
            sign_in: SignIn::Waiting {
                address: "https://example.com/device".into(),
                code: "ABCD-1234".into(),
            },
            sources: vec![ModelSource {
                id: "anthropic".into(),
                name: "Anthropic".into(),
                problem: Some("It's closed.".into()),
                needs_key: true,
                models: 9,
                keys: Some(page("https://example.com/keys")),
            }],
            offers: vec![SourceOffer {
                id: "openrouter".into(),
                name: "OpenRouter".into(),
                about: "Nearly all models".into(),
                keys: page("https://example.com/more-keys"),
                is_plain: true,
            }],
            trusted_folders: vec!["/work".into()],
            model: None,
            preparing: None,
            importing: Some(3),
            running: None,
            change: None,
            choices: None,
            allows_all: Some(true),
            last_change: None,
            locks_strangers: false,
            has_chats: true,
        };

        let sent = serde_json::to_string(&state.changed()).unwrap();
        let received: StateAction = serde_json::from_str(&sent).unwrap();

        assert_eq!(HostState::from_action(&received), Some(state));
    }

    #[test]
    fn a_newer_host_can_have_other_notes() {
        let read = |note: Value| serde_json::from_value::<NoteExtra>(note).unwrap();
        let stretch = json!({ "kind": "freshStretch", "cleared": 3, "summarised": false });
        for (why, expected) in [
            ("newTools", StretchReason::NewTools),
            ("newTrust", StretchReason::NewTrust),
            ("something new", StretchReason::Full),
        ] {
            let mut note = stretch.clone();
            note["why"] = why.into();
            let expected = NoteExtra::FreshStretch {
                why: expected,
                cleared: 3,
                images: 0,
                recordings: 0,
                summarised: false,
            };
            assert_eq!(read(note), expected);
        }
        let new = json!({ "kind": "something new", "more": true });
        assert_eq!(read(new), NoteExtra::Other);
    }
}
