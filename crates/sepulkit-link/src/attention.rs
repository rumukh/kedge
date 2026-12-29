//! What needs the user, for somebody who looks at something else. A phone in a pocket rings for it.
//!
//! The list of sessions says it, too. But that one changes with everything that an agent does, and
//! each message wakes a phone up.

use ahp_types::{actions::StateAction, common::Uri};
use serde::{Deserialize, Serialize};

/// The channel. Its state is [`Attention`], and the only action is [`ATTENTION_CHANGED`]. That comes
/// some seconds late, so that nobody hears of what the user has seen or answered at once.
///
/// Whoever follows this also gets [`ADDRESSES_CHANGED`](crate::extension::ADDRESSES_CHANGED).
pub const ATTENTION: &str = "x-sepulkit-attention://";

/// An action with the whole new state as `attention`.
pub const ATTENTION_CHANGED: &str = "x-sepulkit/attentionChanged";

/// So many needs are in the state at most.
pub const MOST_NEEDS: usize = 20;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attention {
    /// The most urgent ones come first, and among those the newest. If there are too many, the last
    /// ones are missing.
    pub needs: Vec<Need>,
    /// A host that has just started doesn't know all of them yet. Before it does, nobody can say that
    /// one is over.
    pub is_complete: bool,
}

/// Why a session needs the user. There's at most one of these for each.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Need {
    pub session: Uri,
    /// What the session is called.
    pub title: String,
    pub kind: NeedKind,
    /// Another one means that something new has happened. So it's worth ringing again.
    pub id: String,
    /// When that was.
    pub at: String,
    /// What the agent wants to do, why it couldn't go on, or how its last answer starts. Empty if
    /// there's nothing to say.
    pub text: String,
    /// Whether the text goes on.
    #[serde(default)]
    pub is_cut: bool,
}

/// The most urgent one comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NeedKind {
    /// The agent waits for an answer.
    Asks,
    /// The agent couldn't go on, and nobody has seen that.
    Failed,
    /// The agent is done, and nobody has seen that.
    // Also stands for anything a newer version may add, so it has to come last.
    #[serde(other)]
    Done,
}

impl Attention {
    pub fn changed(&self) -> StateAction {
        StateAction::Unknown(serde_json::json!({ "type": ATTENTION_CHANGED, "attention": self }))
    }

    pub fn from_action(action: &StateAction) -> Option<Self> {
        match action {
            StateAction::Unknown(action) if action["type"] == ATTENTION_CHANGED => {
                Self::deserialize(&action["attention"]).ok()
            }
            _ => None,
        }
    }
}
