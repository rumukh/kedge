//! What the app saves about panels.

use ahp_types::common::Uri;
use serde::{Deserialize, Serialize};

/// A panel, by the name of its extension and its own.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PanelName {
    pub extension: String,
    pub panel: String,
}

/// What was open when the user left.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tabs {
    pub open: Vec<PanelName>,
    pub current: Option<PanelName>,
}

/// What the user has written into a field, as long as nobody else has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    /// The panel in its session, see [`sepulkit_link::extensions::Panel`].
    pub channel: Uri,
    pub field: String,
    pub text: String,
}
