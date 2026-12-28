//! What Kedge adds to AHP for changing to another version of itself while it runs.
//!
//! The change is made by a supervisor outside of the host, and a new version lies in Kedge's folder
//! before anyone asks for it. Clients ask the host all the same, because it knows which agent wants
//! the new version. That one goes on in it, and hears how the change has ended.
//!
//! The host itself is gone for a moment in between. Clients connect again as they always do.

use ahp_types::common::Uri;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A request to [`HOST`](crate::extension::HOST) with [`ChangeVersion`]. It's answered as soon as
/// that's saved. [`VersionChange`] shows how it goes on, and [`ChangeEnd`] how it has ended.
pub const CHANGE_VERSION: &str = "x-kedge/changeVersion";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeVersion {
    pub channel: Uri,
    /// Made up by the client. It makes sure that a request that's sent again counts once.
    pub id: Uuid,
    /// The name of the version.
    pub version: String,
    /// The session whose agent wants this. It starts nothing new until the change has ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Uri>,
    /// Stops commands that are running, instead of waiting for them.
    #[serde(default)]
    pub at_once: bool,
    /// The version that the new one was compared with, so that nothing of it gets lost. If another
    /// one runs by the time of the change, nothing happens, see [`ChangeWanted::overtaken_by`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// The answer to [`ChangeVersion`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeWanted {
    /// Somebody else was faster, and this is their version. So there's no change, and whoever
    /// wants one has to look at that version first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overtaken_by: Option<String>,
}

/// A request to [`HOST`](crate::extension::HOST) with [`DecideChange`]: the answer to
/// [`Waiting::asks`]. It also counts if nobody has asked.
pub const DECIDE_CHANGE: &str = "x-kedge/decideChange";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecideChange {
    pub channel: Uri,
    /// The one of the [change](VersionChange::id).
    pub id: Uuid,
    pub decision: Decision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Decision {
    /// Until the commands have ended, however long it takes. No agent starts a new one.
    Wait,
    /// Stops the commands. Their agents hear that, and go on in the new version.
    Interrupt,
    /// The old version stays.
    CallOff,
}

/// A request to [`HOST`](crate::extension::HOST) with [`WindowWorks`]. Kedge's app says this when
/// its window shows a chat. A new version needs it to prove itself if the last one had a window.
pub const WINDOW_WORKS: &str = "x-kedge/windowWorks";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowWorks {
    pub channel: Uri,
    /// The name of the version of the app. It can be another one than that of the host.
    pub version: String,
}

/// The version that's running.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RunningVersion {
    pub name: String,
    /// What's new in it, in the words of whoever has made it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    pub is_release: bool,
    /// Where its code is, if it was built on this computer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// There were changes that aren't in the commit.
    pub has_changes: bool,
    /// When it was built, in milliseconds since 1970. Missing if nobody has written that down.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub built: Option<u64>,
    /// Since when it has been running, in milliseconds since 1970.
    pub since: u64,
    /// It hasn't proven itself yet. If it fails now, the last one comes back.
    pub is_on_probation: bool,
}

/// A change that the host knows about. While the next host takes over, nobody shows it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionChange {
    pub id: Uuid,
    /// The name of the new version.
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// Missing while the new version is being checked. That disturbs nobody.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<Waiting>,
}

/// Agents start nothing new, and what's running comes to its end.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Waiting {
    /// What's still running.
    pub commands: Vec<RunningCommand>,
    /// It takes long, so the user should [decide](DECIDE_CHANGE) how it goes on. Without an answer,
    /// the other agents go on after a while, and Kedge tries again later.
    #[serde(default)]
    pub asks: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningCommand {
    pub session: Uri,
    pub title: String,
}

/// How a change has ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeEnd {
    /// The one of the request.
    pub id: Uuid,
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// Why the old version is back, or why the new one never got its turn. Missing if the new one
    /// counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// The new version was fine at first. Its trouble only came later.
    #[serde(default)]
    pub was_fine: bool,
    /// Nothing is wrong with the new version. Somebody just didn't want it any more.
    #[serde(default)]
    pub is_wanted: bool,
    /// In milliseconds since 1970.
    pub at: u64,
}
