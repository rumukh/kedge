//! The state that follows from the records.

use serde::{Deserialize, Serialize};

use super::input::{ModelChoice, Prompt};
use crate::id::PromptId;

/// The part of an agent's state that a new stretch carries over.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Carried {
    pub(super) model: ModelChoice,
    #[serde(default)]
    pub(super) waiting: Vec<Prompt>,
}

/// A prompt that was accepted at some time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownPrompt {
    pub id: PromptId,
    /// Of its content. Tells a repeated prompt from a change that comes too late.
    pub hash: u64,
}
