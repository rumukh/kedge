//! What a host says about the devices that may connect to it, and how to change that.
//!
//! These are additions to AHP like the ones in [`extension`](crate::extension). Only clients with
//! [full control](Rights::Full) get them.

use ahp_types::{actions::StateAction, common::Uri};
use serde::{Deserialize, Serialize};

use crate::remote::key::DeviceId;

/// What a client may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Rights {
    /// Everything that the user of the host can do.
    Full,
    /// See everything and change nothing.
    // Also stands for anything a newer version may add, so it has to come last.
    #[serde(other)]
    ViewOnly,
}

/// The channel. Its state is [`DevicesState`], and the only action is [`DEVICES_CHANGED`].
pub const DEVICES: &str = "x-sepulkit-devices://";

/// An action with the whole new state as `devices`.
pub const DEVICES_CHANGED: &str = "x-sepulkit/devicesChanged";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesState {
    /// Those that may connect, in the order in which they were paired.
    pub devices: Vec<PairedDevice>,
    pub network: Network,
    /// Missing if nobody is pairing a device at the moment. The code itself is only in the answer to
    /// [`PAIR`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing: Option<Pairing>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedDevice {
    pub id: DeviceId,
    pub name: String,
    pub rights: Rights,
    pub paired_at: String,
    /// Which device has allowed it. Missing if that was done on this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_by: Option<String>,
    /// The same, but this doesn't change if the device gets another name. Whoever locks out a lost
    /// device should also look at those that were let in from there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_by_id: Option<DeviceId>,
    /// Since when it's connected. Missing if it isn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_since: Option<String>,
    /// When it was here last. Missing if it never was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<String>,
    /// The address it had then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

/// Whether other devices can reach this host.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Network {
    /// Missing if the host doesn't listen. It only does when there's somebody to wait for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Why it can't listen although it should, in words for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// Somebody is pairing a device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pairing {
    /// The same as in [`PairingCode`].
    pub id: String,
    pub rights: Rights,
    pub expires_at: String,
    /// The device that has used the code. Then nobody else can use it any more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_by: Option<DeviceId>,
}

impl DevicesState {
    pub fn changed(&self) -> StateAction {
        StateAction::Unknown(serde_json::json!({ "type": DEVICES_CHANGED, "devices": self }))
    }

    pub fn from_action(action: &StateAction) -> Option<Self> {
        match action {
            StateAction::Unknown(action) if action["type"] == DEVICES_CHANGED => {
                Self::deserialize(&action["devices"]).ok()
            }
            _ => None,
        }
    }
}

/// A request with [`StartPairing`], answered with a [`PairingCode`]. An earlier code isn't good any
/// more after that. If the host doesn't listen yet, it starts.
pub const PAIR: &str = "x-sepulkit/pair";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartPairing {
    pub channel: Uri,
    /// What the new device may do.
    pub rights: Rights,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCode {
    /// For [`DevicesState::pairing`] and [`StopPairing`]. It isn't a secret.
    pub id: String,
    /// What the user enters on the other device.
    pub code: String,
    /// Where that one can reach this host. The first one is the most likely to work.
    pub addresses: Vec<String>,
    pub expires_at: String,
}

/// Without the code.
impl std::fmt::Debug for PairingCode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "PairingCode({})", self.id)
    }
}

/// A request with [`StopPairing`]. The code isn't good any more.
pub const STOP_PAIRING: &str = "x-sepulkit/stopPairing";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopPairing {
    pub channel: Uri,
    pub id: String,
}

/// A request with [`ChangeDevice`]. If the device can do less after that, the answer is a
/// [`TakenBack`].
pub const CHANGE_DEVICE: &str = "x-sepulkit/changeDevice";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeDevice {
    pub channel: Uri,
    pub device: DeviceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rights: Option<Rights>,
}

/// A request with [`RemoveDevice`]. The device is locked out at once, also if it's connected. If
/// it's the one that asks, there may be no answer any more. Otherwise, that's a [`TakenBack`], or
/// nothing if the device could only watch or was gone already.
pub const REMOVE_DEVICE: &str = "x-sepulkit/removeDevice";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveDevice {
    pub channel: Uri,
    pub device: DeviceId,
}

/// What had to end because a device has lost the right to it. Whatever it has sent that isn't in
/// here was over before, and nothing of it starts any more.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TakenBack {
    pub sessions: Vec<TakenBackIn>,
    /// The device was about to sign the host in.
    #[serde(default)]
    pub sign_in: bool,
    /// It wanted another version of Sepulkit, this one. The change is called off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<String>,
    /// It wanted the latest release of Sepulkit, and that wasn't there yet.
    #[serde(default)]
    pub update: bool,
    /// The names of the automations that it had set up. They're still there, but they don't start any
    /// more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automations: Vec<String>,
    /// So many sessions can't say anything at the moment, for example because of a slow disk. If the
    /// device has set something going there, it ends as soon as they get on.
    #[serde(default)]
    pub busy: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TakenBackIn {
    pub session: Uri,
    pub title: String,
    /// The running turn was stopped, because the device had got it going, or had said in there what
    /// to do instead of a command.
    #[serde(default)]
    pub turn: bool,
    /// How many of its prompts were still waiting. They're gone.
    #[serde(default)]
    pub prompts: u32,
    /// How many commands were cancelled or didn't start, because the device had approved them.
    #[serde(default)]
    pub approvals: u32,
    /// How many went on in the background and were stopped, because the device had set them going.
    #[serde(default)]
    pub background: u32,
    /// The agent had brought in another version of Sepulkit in that turn, this one. The change is
    /// called off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rights_that_nobody_knows_yet_are_the_smaller_ones() {
        let read = |text: &str| serde_json::from_value::<Rights>(text.into()).unwrap();
        assert_eq!(read("full"), Rights::Full);
        assert_eq!(read("viewOnly"), Rights::ViewOnly);
        assert_eq!(read("something new"), Rights::ViewOnly);
        assert_eq!(serde_json::json!(Rights::ViewOnly), "viewOnly");
    }
}
