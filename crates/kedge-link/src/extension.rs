//! What Kedge adds to the Agent Host Protocol.
//!
//! Everything has a name that starts with `x-kedge`, or sits under the key `kedge` in a `_meta`
//! object. Clients that don't know these can ignore them and still use everything that AHP has.
//!
//! | Addition | Why AHP isn't enough |
//! |---|---|
//! | [`Identity`] in the results of `initialize` and `reconnect` | Nothing says that a host was restarted, and that the reply it was writing is gone |
//! | [`Welcome`], in the same place | What a client on another device may do, and where the device can be reached |
//! | [`Resume`] in the parameters of `reconnect` | A restarted host doesn't know how much of a chat its client wanted. It would send thousands of turns |
//! | [`DISPATCH`] | `dispatchAction` has no answer. After a lost connection, nobody knows whether a prompt arrived |
//! | [`FIND_FILES`] | The files for `@` in a prompt. AHP's `completions` can't say that there's more to come |
//! | [`USE_MODEL`] | AHP only has a model for each message, so a running agent can't be given another one |
//! | [`HOST`], a channel | Signing in through the host, and the folders the user trusts |
//! | [`SessionExtra`] in sessions | Whether the folder is trusted, which model is next, and why a session can't be opened |
//! | [`CallExtra`] in tool calls | How long a command has been running, and whether it was cancelled or lost |
//! | [`UsageExtra`] in the usage of turns | What a turn costs |
//! | Everything in [`devices`](crate::devices) | Pairing other devices, and what they may do |

use std::collections::{BTreeMap, HashMap};

use ahp_types::{
    actions::StateAction,
    commands::PathStyle,
    common::Uri,
    state::{ContentRef, ModelSelection},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::{devices::Rights, remote::address::Address};

/// The key in `_meta` objects.
pub const META: &str = "kedge";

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
        }
    }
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

/// A notification for everyone who follows [`HOST`], with [`AddressesChanged`]. The device can be
/// reached at other addresses now. It's better to know them before the old ones stop working.
pub const ADDRESSES_CHANGED: &str = "x-kedge/addressesChanged";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressesChanged {
    /// All of them.
    pub addresses: Vec<Address>,
}

/// A notification without anything in it, for another device that's sending a long message. The
/// host has got some more of it. Until all of it is there, it can't hear the question whether it's
/// still there.
pub const LISTENING: &str = "x-kedge/listening";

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
}

/// A request with the parameters of AHP's `dispatchAction` that does the same, but has an answer:
/// [`Dispatched`] once everything is saved, or an error that says why nothing has changed.
///
/// Repeat it after a lost connection until there is an answer. The IDs in the action make sure
/// that it counts once.
pub const DISPATCH: &str = "x-kedge/dispatchAction";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dispatched {
    /// The host had done the same before, so nothing has changed.
    pub already: bool,
}

/// A request with [`UseModel`]. For the channel of a chat, it counts from the next question to the
/// model on, also if the agent is working. For [`HOST`], it's the model of new sessions.
pub const USE_MODEL: &str = "x-kedge/useModel";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UseModel {
    pub channel: Uri,
    pub model: ModelSelection,
}

/// A request to [`HOST`] with [`FindFiles`], answered with [`FoundFiles`]. It's for `@` in a prompt.
///
/// Reading a large project takes a while, so the answer has what's known after a moment. If that
/// isn't complete, ask the same again. With another question, the last one gets an empty answer at
/// once, because nobody needs it any more.
pub const FIND_FILES: &str = "x-kedge/findFiles";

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

/// The channel for everything about the host itself. Its state is [`HostState`], and the only
/// action is [`HOST_CHANGED`].
pub const HOST: &str = "x-kedge-host://";

/// An action with the whole new state as `host`.
pub const HOST_CHANGED: &str = "x-kedge/hostChanged";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostState {
    #[serde(flatten)]
    pub identity: Identity,
    pub sign_in: SignIn,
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
}

impl HostState {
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

/// Whether the host can use models.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SignIn {
    /// The host hasn't found out yet.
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
        /// The program whose sign-in Kedge shares, such as "the GitHub CLI". Missing if it's
        /// Kedge's own.
        through: Option<String>,
    },
}

/// A request to [`HOST`] with [`StartSignIn`]. It's answered at once, and [`SignIn`] shows how it
/// goes on. If the user is signing in already, that goes on.
pub const SIGN_IN: &str = "x-kedge/signIn";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartSignIn {
    pub channel: Uri,
    /// If this computer has no keyring: whether the token may be saved as plain text, in a file
    /// that only this user can read. Without an answer, the host asks with [`SignIn::NoKeyring`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plain_text: Option<bool>,
}

/// A request to [`HOST`] without other parameters. Also ends an attempt to sign in. If Kedge has
/// no sign-in of its own, it uses the one of another program again, if there is one.
pub const SIGN_OUT: &str = "x-kedge/signOut";

/// A request to [`HOST`] with [`TrustFolder`].
pub const TRUST_FOLDER: &str = "x-kedge/trustFolder";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustFolder {
    pub channel: Uri,
    pub folder: String,
    pub trusted: bool,
}

/// A request to [`HOST`] without other parameters. The host ends as soon as it has answered.
/// Commands that are running are stopped, and the agents go on when a host starts again.
pub const STOP_HOST: &str = "x-kedge/stopHost";

/// Under [`META`] in the state of a session and in lists of sessions.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionExtra {
    /// Missing in lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trusted: Option<bool>,
    /// The model of the next question. Missing in lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelSelection>,
    /// Why the session can't be opened. Its file is still there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damaged: Option<String>,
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
        /// How many old outputs and images were taken out.
        cleared: u32,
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
    /// Anything else, also what a newer host may add.
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StretchReason {
    /// Kedge has other tools now.
    NewTools,
    /// The server had rejected the conversation, or the model had kept refusing to go on. So
    /// whatever could be the reason was taken out.
    Repair,
    /// The conversation had become too long for the model.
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
    /// Billionths of one `unit`.
    pub nanos: u64,
    /// For example `copilot_ai_credit`.
    pub unit: String,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_host_state_travels_in_an_ordinary_action() {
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
            trusted_folders: vec!["/work".into()],
            model: None,
            preparing: None,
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
            ("something new", StretchReason::Full),
        ] {
            let mut note = stretch.clone();
            note["why"] = why.into();
            let expected = NoteExtra::FreshStretch {
                why: expected,
                cleared: 3,
                summarised: false,
            };
            assert_eq!(read(note), expected);
        }
        let new = json!({ "kind": "something new", "more": true });
        assert_eq!(read(new), NoteExtra::Other);
    }
}
