//! What Sepulkit adds to AHP for changing to another version of itself while it runs.
//!
//! The change is made by a supervisor outside of the host, and a new version lies in Sepulkit's folder
//! before anyone asks for it. Clients ask the host all the same, because it knows which agent wants
//! the new version. That one goes on in it, and hears how the change has ended.
//!
//! The host itself is gone for a moment in between. Clients connect again as they always do.

use std::env;

use ahp_types::{common::Uri, errors::json_rpc_error_codes::METHOD_NOT_FOUND};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{UPDATE_MARK, client::Failure};

/// A request to [`HOST`](crate::extension::HOST) with [`ChangeVersion`]. It's answered as soon as
/// that's saved. [`VersionChange`] shows how it goes on, and [`ChangeEnd`] how it has ended.
pub const CHANGE_VERSION: &str = "x-sepulkit/changeVersion";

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
    /// Doesn't wait for anything that's running. What can't go on in the other version is stopped.
    #[serde(default)]
    pub at_once: bool,
    /// It goes back to this version. Otherwise it's something new, also if it has run before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_way_back: bool,
    /// The version that the new one was compared with, so that nothing of it gets lost. If another
    /// one runs by the time of the change, nothing happens, see [`ChangeWanted::overtaken_by`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// The right of the other device that wants this, if a program on this computer asks for it, see
    /// [`Asked`]. The change is called off when the device loses that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<Uuid>,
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
pub const DECIDE_CHANGE: &str = "x-sepulkit/decideChange";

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
    /// Until what's [still running](Waiting::commands) has ended, however long it takes. No agent
    /// starts anything new.
    Wait,
    /// Stops that. Its agents hear it, and go on in the new version.
    Interrupt,
    /// The old version stays.
    CallOff,
}

/// A request to [`HOST`](crate::extension::HOST) with [`WindowWorks`]. Sepulkit's app says this when
/// its window shows a chat. A new version needs it to prove itself if the last one had a window.
pub const WINDOW_WORKS: &str = "x-sepulkit/windowWorks";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowWorks {
    pub channel: Uri,
    /// The name of the version of the app. It can be another one than that of the host.
    pub version: String,
}

/// A request to [`HOST`](crate::extension::HOST): whether there's a later release of Sepulkit. The
/// answer is a [`LatestRelease`]. The host has to look on the internet for that, so clients only ask
/// if the user wants to know.
pub const LOOK_FOR_UPDATE: &str = "x-sepulkit/lookForUpdate";

/// `sepulkit update --check --json` says the same.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestRelease {
    /// The version that counts there. Missing if there's none yet.
    #[serde(default)]
    pub current: Option<String>,
    #[serde(rename = "latest")]
    pub number: String,
    /// What's new in it, in the words of whoever has made it.
    #[serde(default)]
    pub about: Option<String>,
    /// Whether it's later than the version that counts.
    pub is_new: bool,
}

/// A request to [`HOST`](crate::extension::HOST) with [`UpdateSepulkit`]: the host gets the latest
/// release and changes to it. The answer is [`Updated`].
///
/// It only comes when all of that is over. In the meantime, [`VersionChange`] shows how it goes on,
/// and the user may have to decide something. If the change works, the host that was asked is gone
/// by then. So the client asks the next one, as always, and that one knows what has become of it.
pub const UPDATE: &str = "x-sepulkit/update";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSepulkit {
    pub channel: Uri,
    /// Made up by the client. The [change](VersionChange::id) gets the same one.
    pub id: Uuid,
    /// Also if the release isn't later than the version that counts, or if that one was built from
    /// code.
    #[serde(default)]
    pub anyway: bool,
    /// Doesn't wait for anything that's running. What can't go on in the other version is stopped.
    #[serde(default)]
    pub at_once: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Updated {
    /// The name of the version that works now.
    pub version: String,
}

/// Why a device doesn't look for a later release or change to it, for the user.
pub fn no_update(failure: &Failure, device: &str) -> String {
    match failure.code() {
        Some(METHOD_NOT_FOUND) => format!(
            "The Sepulkit on {device} is too old for that. Run `sepulkit update` on {device} itself this \
             time. After that, it also works from here."
        ),
        _ => failure.to_string(),
    }
}

/// For whom the host runs `sepulkit update`. That finds it as JSON in [`UPDATE_MARK`], and so does the
/// `sepulkit install` of the release, which asks for the change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asked {
    /// The one of [`UpdateSepulkit`].
    pub id: Uuid,
    /// The one for [`ChangeVersion`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<Uuid>,
}

impl Asked {
    /// `None` if whoever has started this program wants it for themselves.
    pub fn from_env() -> Option<Self> {
        let text = env::var(UPDATE_MARK).ok()?;
        serde_json::from_str(&text).ok()
    }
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
    /// What's still running and can't go on in the new version.
    pub commands: Vec<RunningCommand>,
    /// It takes long, so the user should [decide](DECIDE_CHANGE) how it goes on. Without an answer,
    /// the other agents go on after a while, and Sepulkit tries again later.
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

impl ChangeEnd {
    /// For whoever tells each thing only once. If a version is fine at first and has to go later, the
    /// same change has ended twice, and both are news.
    pub fn news_id(&self) -> Uuid {
        Uuid::from_u128(self.id.as_u128() ^ u128::from(self.was_fine))
    }
}

#[cfg(test)]
mod tests {
    use ahp_types::{errors::json_rpc_error_codes::INTERNAL_ERROR, messages::JsonRpcError};

    use super::*;

    #[test]
    fn a_sepulkit_that_is_too_old_says_what_helps() {
        let told = |code| {
            let error = JsonRpcError {
                code,
                message: "The disk is full.".into(),
                data: None,
            };
            no_update(&Failure::Refused(error), "server")
        };
        assert!(told(METHOD_NOT_FOUND).contains("Run `sepulkit update` on server itself"));
        assert_eq!(told(INTERNAL_ERROR), "The disk is full.");
    }
}
