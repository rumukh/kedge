//! One question to a model, with files but without a session: `sepulkit ask`.
//!
//! AHP only has chats. An agent that wants to know what's in fifty pictures would fill the user's list with
//! them, and each one would start with all of the tools and instructions.

use ahp_types::{
    common::Uri,
    state::{Message, ModelSelection, UsageInfo},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A request to [`HOST`](crate::extension::HOST) with [`Ask`], answered with [`Answered`]. It takes as long as
/// the model does. Nothing but a whole answer counts as one: if the model declines, is cut off or can't take one
/// of the files, that's an error.
///
/// Whoever sends this again pays again. So it mustn't wait for a lost connection.
pub const ASK: &str = "x-sepulkit/ask";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    pub channel: Uri,
    /// The question, and what belongs to it. The model gets the label of each attachment, and nothing else about
    /// it. An address such as `x-sepulkit-content:/blob/6fa1b2c3d4e5` stands for something that the host has,
    /// and the start of its name is enough.
    ///
    /// If it has no `model`, the host takes the one of the agent that asks, or else one that can take the files.
    pub message: Message,
    /// The agent that asks. What the answer costs belongs to its turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<AskedBy>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskedBy {
    pub session: Uri,
    /// See [`GiveWork::call`](crate::extension::GiveWork::call).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<Uuid>,
    /// See [`GiveWork::work`](crate::extension::GiveWork::work).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<Uuid>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Answered {
    pub text: String,
    pub model: ModelSelection,
    /// What people call the model.
    pub model_name: String,
    /// With [`UsageExtra`](crate::extension::UsageExtra).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageInfo>,
}
