//! What clients get to know about extensions. These types may only grow.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, value::RawValue};

use crate::{is_false, manifest::Manifest};

/// An extension, with the version that counts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Listed {
    #[serde(deserialize_with = "read_manifest")]
    pub manifest: Manifest,
    pub version: u32,
    /// The highest number that a version of it has.
    pub newest: u32,
    pub status: ListedStatus,
    /// When this version was published, in milliseconds since 1970.
    pub created: u64,
    pub author: Author,
    /// What Sepulkit had to do about it, until somebody publishes another version or chooses one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setback: Option<Setback>,
    /// The secrets that it needs and the user hasn't entered yet.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_secrets: Vec<String>,
}

/// The host can be newer than the client.
fn read_manifest<'de, D: Deserializer<'de>>(manifest: D) -> Result<Manifest, D::Error> {
    Ok(Manifest::read(Value::deserialize(manifest)?))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ListedStatus {
    #[default]
    On,
    /// The user has switched it off.
    Off,
    /// None of its versions works.
    Broken,
    /// Something that a newer version of Sepulkit has.
    #[serde(other)]
    Other,
}

/// Who has published a version.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Author {
    /// The session of an agent. Without one, it was the user.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The title that the session had then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// A version didn't work, so Sepulkit has gone back to another one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Setback {
    /// The version that didn't work.
    pub version: u32,
    pub why: String,
    /// The one that counts now. Without one, the extension is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub now: Option<u32>,
    /// In milliseconds since 1970.
    pub at: u64,
    /// The states are those from before this version, too. What it had changed is in this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lost: Option<String>,
    /// The Sepulkit that it doesn't work with, if it was fine with another one. Every other one tries it
    /// again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ListedVersion {
    pub number: u32,
    pub created: u64,
    pub author: Author,
    /// The version that it has replaced, if that's still there. It isn't always the number before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follows: Option<u32>,
    /// What it changes, in the words of its author.
    pub change: String,
    /// What Sepulkit has found out about that, such as `Adds the tool sort`.
    pub changes: Vec<String>,
    /// Why it can't be used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub broken: Option<String>,
}

/// What the user has to say yes to before something happens. It's only about this version: another one
/// can mean something else with the same words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Confirmation {
    pub version: u32,
    pub question: String,
}

/// What the user sees of a panel.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PanelState {
    /// The name of the extension.
    pub extension: String,
    pub panel: String,
    pub title: String,
    /// The version that has drawn this.
    pub version: u32,
    /// It wants to know which keys the user presses in it, see [Event::Key](crate::Event::Key).
    #[serde(skip_serializing_if = "is_false")]
    pub keys: bool,
    /// A [`Part`](crate::parts::Part). Missing until it's drawn for the first time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree: Option<Box<RawValue>>,
    /// Why there's nothing new to see. What's in `tree` is from before that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}
