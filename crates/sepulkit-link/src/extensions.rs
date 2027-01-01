//! What Sepulkit adds to the Agent Host Protocol for its extensions. Those are small programs in
//! TypeScript that agents and users write, and that change Sepulkit while it runs.
//!
//! | Addition | What it's for |
//! |---|---|
//! | [`EXTENSIONS`], a channel | Which extensions there are and what they add: tools, panels, commands, themes |
//! | [`Panel`], a channel for each | What the user sees of a panel |
//! | [`PANEL_EVENT`], [`SHOW_ROWS`] | What the user does in it, and which part of a long list they see |
//! | [`RUN_COMMAND`], [`RENDER`] | Commands, and blocks of code that an extension can draw |
//! | [`PUBLISH_EXTENSION`], [`CHANGE_EXTENSION`], [`SET_SECRET`] | What users do with extensions |
//! | [`EXTENSION_VERSIONS`], [`EXTENSION_SOURCE`], [`EXTENSION_LOG`] | What there is to know about one |
//!
//! When an agent publishes an extension that wants new privileges, that's a tool call like any other,
//! and [`CallExtra::question`](crate::extension::CallExtra::question) says what it wants.
//!
//! The code of extensions only runs in the host. Clients draw [`Part`](parts::Part)s by themselves
//! and send back what the user has done.

use std::collections::BTreeMap;

use ahp_types::{actions::StateAction, common::Uri};
pub use sepulkit_extension_messages::{
    Author, Changed, CommandSpec, Confirmation, Event, HookName, Listed, ListedStatus,
    ListedVersion, Manifest, PanelSpec, PanelState, Place, Privilege, PrivilegeKind, Question,
    Setback, Theme, ToolSpec, is_name, keys, other_reasons, parts, quoted,
};

/// What the host asks the app for, see [`DRAW`](pictures::DRAW).
pub mod pictures {
    pub use sepulkit_extension_messages::{DRAW, Draw, Drawn, read, write};
}

use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use uuid::Uuid;

use crate::client::Failure;

/// The channel with all extensions. Its state is [`ExtensionsState`], and its actions are
/// [`EXTENSIONS_CHANGED`] and [`EXTENSION_SUGGESTED`].
pub const EXTENSIONS: &str = "x-sepulkit-extensions://";

/// An action with everything that's in the [`ExtensionsState`].
pub const EXTENSIONS_CHANGED: &str = "x-sepulkit/extensionsChanged";

/// An action with a [`Suggested`] as `suggested`. It changes nothing in the state, so a client that
/// comes later doesn't get to know about it.
pub const EXTENSION_SUGGESTED: &str = "x-sepulkit/extensionSuggested";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionsState {
    /// By name.
    pub extensions: Vec<Listed>,
    /// Why there are none, although there were some. In words for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// Their secrets are plain text there, in a file that only the user can read. Otherwise, they're
    /// encrypted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_plain_secrets: bool,
}

/// What the user reads before they enter a secret where [`ExtensionsState::has_plain_secrets`] is true.
pub const PLAIN_SECRETS: &str =
    "Sepulkit keeps it in a file that only you can read, but not encrypted.";

/// An agent has something for the user to look at. An app can switch to the theme at once if it
/// offers to undo that, and show the panel if the session is the one that the user is looking at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggested {
    /// The agent's session.
    pub session: Uri,
    pub extension: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<String>,
}

impl ExtensionsState {
    pub fn changed(&self) -> StateAction {
        let mut action = json!(self);
        action["type"] = EXTENSIONS_CHANGED.into();
        StateAction::Unknown(action)
    }

    pub fn from_action(action: &StateAction) -> Option<Self> {
        match action {
            StateAction::Unknown(action) if action["type"] == EXTENSIONS_CHANGED => {
                Self::deserialize(action).ok()
            }
            _ => None,
        }
    }

    pub fn get(&self, name: &str) -> Option<&Listed> {
        self.extensions.iter().find(|it| it.manifest.name == name)
    }
}

impl Suggested {
    pub fn action(&self) -> StateAction {
        StateAction::Unknown(json!({ "type": EXTENSION_SUGGESTED, "suggested": self }))
    }

    pub fn from_action(action: &StateAction) -> Option<Self> {
        match action {
            StateAction::Unknown(action) if action["type"] == EXTENSION_SUGGESTED => {
                Self::deserialize(&action["suggested"]).ok()
            }
            _ => None,
        }
    }
}

/// A panel of an extension in a session. It has a channel of its own. As long as somebody has
/// subscribed to that, the extension keeps the panel up to date.
///
/// The state is a [`PanelState`], and the only action is [`PANEL_CHANGED`]. Whoever comes back after
/// a lost connection gets the whole state, and has to ask for the rows of long lists again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Panel<'a> {
    pub extension: &'a str,
    pub panel: &'a str,
    /// The name of the session: what comes after `ahp-session:/` in its URI.
    pub session: &'a str,
}

/// What the channels of all panels start with.
pub const PANEL: &str = "x-sepulkit-panel:/";

/// An action with the whole new state as `panel`.
pub const PANEL_CHANGED: &str = "x-sepulkit/panelChanged";

impl<'a> Panel<'a> {
    pub fn uri(&self) -> Uri {
        let Self {
            extension,
            panel,
            session,
        } = self;
        format!("{PANEL}{extension}/{panel}/{session}")
    }

    pub fn parse(uri: &'a str) -> Option<Self> {
        let mut parts = uri.strip_prefix(PANEL)?.splitn(3, '/');
        let (extension, panel, session) = (parts.next()?, parts.next()?, parts.next()?);
        let is_fine = is_name(extension) && !panel.is_empty() && !session.is_empty();
        is_fine.then_some(Self {
            extension,
            panel,
            session,
        })
    }
}

pub fn panel_changed(state: &PanelState) -> StateAction {
    StateAction::Unknown(json!({ "type": PANEL_CHANGED, "panel": state }))
}

pub fn panel_from_action(action: &StateAction) -> Option<PanelState> {
    match action {
        StateAction::Unknown(action) if action["type"] == PANEL_CHANGED => {
            read_panel(&action["panel"])
        }
        _ => None,
    }
}

/// From the snapshot of a panel's channel.
pub fn read_panel(state: &Value) -> Option<PanelState> {
    // The tree stays text until somebody draws it, and text can't come from a value.
    serde_json::from_str(&state.to_string()).ok()
}

/// A request with [`ShowRows`] to the channel of a panel. Lists only have the rows that somebody
/// has asked for, and in the beginning that's the first hundred. There's no result. The rows come
/// with the next [`PANEL_CHANGED`].
pub const SHOW_ROWS: &str = "x-sepulkit/showRows";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowRows {
    pub channel: Uri,
    /// The numbers of the rows that the user can see, from 0, by the ID of the list. Better ask for
    /// some more, so that they can scroll.
    pub rows: BTreeMap<String, Vec<u32>>,
}

/// These have an [ID](PanelEvent::id), so that they happen only once.
pub const ONLY_ONCE: [&str; 5] = [
    PANEL_EVENT,
    RUN_COMMAND,
    PUBLISH_EXTENSION,
    CHANGE_EXTENSION,
    SET_SECRET,
];

/// A request with [`PanelEvent`] to the channel of a panel. It's answered when the extension is done
/// with it. Whatever has changed in the panel arrives before the answer. The error is for the user.
pub const PANEL_EVENT: &str = "x-sepulkit/panelEvent";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelEvent {
    /// The host does everything with the same ID once. So a client can repeat a request after a lost
    /// connection. That ends when the host does: another one doesn't know what this one has done.
    pub id: Uuid,
    pub channel: Uri,
    pub event: Event,
    /// What the user has said yes to. If something has to be asked first, the answer is an error that
    /// says [what](confirmation). Then the client sends the same again with this and another ID. If
    /// the panel or the extension has changed in the meantime, the user is asked once more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<Confirmation>,
}

/// What the user has to be asked before they get what they want.
pub fn confirmation(failure: &Failure) -> Option<Confirmation> {
    match failure {
        Failure::Refused(error) => serde_json::from_value(error.data.clone()?).ok(),
        _ => None,
    }
}

/// A request with [`RunCommand`] to the channel of a session. The result is a [`CommandDone`].
pub const RUN_COMMAND: &str = "x-sepulkit/runCommand";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCommand {
    /// See [`PanelEvent::id`].
    pub id: Uuid,
    pub channel: Uri,
    pub extension: String,
    pub command: String,
    /// What the user has written after the name.
    #[serde(default)]
    pub text: String,
    /// See [`PanelEvent::confirmed`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<Confirmation>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CommandDone {
    /// What the user sees of it, if there's anything.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// A request with [`Render`] to the channel of a session, for a block of code in a language that is
/// in the `renderers` of an extension. The result is [`Rendered`].
pub const RENDER: &str = "x-sepulkit/render";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Render {
    pub channel: Uri,
    pub language: String,
    pub code: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Rendered {
    /// A [`Part`](parts::Part). Without one, show the code as it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree: Option<Box<RawValue>>,
}

/// A request with [`PublishExtension`] to [`EXTENSIONS`]. The result is a [`PublishResult`].
pub const PUBLISH_EXTENSION: &str = "x-sepulkit/publishExtension";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishExtension {
    /// See [`PanelEvent::id`].
    pub id: Uuid,
    pub channel: Uri,
    /// TypeScript.
    pub source: String,
    /// The name of its file, for messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// What's new, in a few words.
    #[serde(default)]
    pub change: String,
    /// The newest version of this extension that the user knows. If there's another one, the answer
    /// is [`PublishResult::Conflict`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<u32>,
    /// The [fingerprint](Question::fingerprint) of the question that the user has said yes to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "result",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PublishResult {
    /// It's live.
    Published { extension: String, version: u32 },
    /// Everything that's wrong with it. Nothing has changed.
    Problems { problems: Vec<String> },
    /// The user has to allow this first. Then send the same again, with `approved`.
    Question(Question),
    /// There's a version that the user may not know. If they want to replace it, send the same again,
    /// with this number in `replaces`.
    Conflict { extension: String, newest: u32 },
}

/// A request with [`ChangeExtension`] to [`EXTENSIONS`]. The result is [`ChangedTo`].
pub const CHANGE_EXTENSION: &str = "x-sepulkit/changeExtension";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeExtension {
    /// See [`PanelEvent::id`].
    pub id: Uuid,
    pub channel: Uri,
    pub extension: String,
    pub change: ExtensionChange,
    /// The version that counted when the user decided this. If it's another one by now, nothing
    /// changes, and they can look at that one first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExtensionChange {
    /// Back to the version that this one has replaced.
    Undo,
    /// To this version, whether it's older or newer. The user has allowed all of them once.
    Version(u32),
    TurnOff,
    TurnOn,
    /// Deletes all versions with their data and secrets.
    Remove,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangedTo {
    /// The version that counts now, unless it's gone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
}

/// A request with [`SetSecret`] to [`EXTENSIONS`]. There's no result, and nobody gets to see the
/// secret again.
pub const SET_SECRET: &str = "x-sepulkit/setSecret";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetSecret {
    /// See [`PanelEvent::id`].
    pub id: Uuid,
    pub channel: Uri,
    pub extension: String,
    pub secret: String,
    /// The server or the program that the user wants to give it to, in the words of the extension. If it uses
    /// it for another one by now, the host doesn't take it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// Without one, the host forgets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

/// A request with [`AboutExtension`] to [`EXTENSIONS`]. The result is [`ExtensionVersions`].
pub const EXTENSION_VERSIONS: &str = "x-sepulkit/extensionVersions";
/// The same, and the result is [`ExtensionSource`].
pub const EXTENSION_SOURCE: &str = "x-sepulkit/extensionSource";
/// The same, and the result is [`ExtensionLog`].
pub const EXTENSION_LOG: &str = "x-sepulkit/extensionLog";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AboutExtension {
    pub channel: Uri,
    pub extension: String,
    /// Only for [`EXTENSION_SOURCE`]. Without one, it's about the version that counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionVersions {
    /// The newest one first.
    pub versions: Vec<ListedVersion>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionSource {
    pub source: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionLog {
    /// The last ones, and the newest one is at the end.
    pub lines: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_session_can_have_panels() {
        let session = "a/b x-sepulkit-panel:/c";
        let panel = Panel {
            extension: "todo",
            panel: "todos",
            session,
        };
        assert_eq!(Panel::parse(&panel.uri()), Some(panel));
        for uri in [
            "x-sepulkit-panel:/todo/todos",
            "x-sepulkit-panel:/todo/todos/",
            "x-sepulkit-panel:/todo//s",
            "x-sepulkit-panel:/../todos/s",
            "ahp-session:/todo/todos/s",
        ] {
            assert_eq!(Panel::parse(uri), None, "{uri}");
        }
    }

    /// AHP's envelopes know nothing about these, so they have to get through as they are.
    #[test]
    fn states_travel_in_ordinary_actions() {
        let travel = |action: StateAction| -> StateAction {
            serde_json::from_str(&serde_json::to_string(&action).unwrap()).unwrap()
        };
        let state = ExtensionsState {
            extensions: vec![Listed {
                version: 3,
                ..Listed::default()
            }],
            problem: Some("There's one.".into()),
            has_plain_secrets: true,
        };
        let received = ExtensionsState::from_action(&travel(state.changed()));
        assert_eq!(received, Some(state));

        let tree = r#"{"kind":"text","value":"é \"1\"","size":1.0}"#;
        let panel = PanelState {
            extension: "todo".into(),
            tree: Some(RawValue::from_string(tree.into()).unwrap()),
            ..PanelState::default()
        };
        let received = panel_from_action(&travel(panel_changed(&panel))).unwrap();
        assert_eq!(received.extension, "todo");
        let text = parts::Part::read(received.tree.unwrap().get()).unwrap();
        assert_eq!(parts::as_text(&text), "é \"1\"");

        let suggested = Suggested {
            session: "ahp-session:/1".into(),
            extension: "night".into(),
            theme: Some("Night".into()),
            panel: None,
        };
        let received = Suggested::from_action(&travel(suggested.action()));
        assert_eq!(received, Some(suggested));
    }

    #[test]
    fn a_change_is_easy_to_write_by_hand() {
        for (change, json) in [
            (ExtensionChange::Undo, json!("undo")),
            (ExtensionChange::Version(3), json!({ "version": 3 })),
            (ExtensionChange::TurnOff, json!("turnOff")),
        ] {
            assert_eq!(serde_json::to_value(change).unwrap(), json);
        }
    }
}
