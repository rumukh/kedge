//! Where models come from beside GitHub Copilot, and how the user adds such a source, tries it and removes it.
//!
//! What a host has is in [`HostState::sources`](crate::extension::HostState::sources), and what it could have in
//! [`HostState::offers`](crate::extension::HostState::offers). Each of these requests needs full rights.
//!
//! **A key only goes in one direction.** It comes in with [`AddSource`], and after that, no request, no state and no
//! error has it, not even a part of it. Whoever has lost it gets a new one where it's from.

use std::fmt;

use ahp_types::{common::Uri, state::SessionModelInfo};
use serde::{Deserialize, Serialize};

use crate::extension::Cost;

/// A request to [`HOST`](crate::extension::HOST) with [`AddSource`], answered with
/// [`ModelSource`](crate::extension::ModelSource). If the source is there already, it gets this key instead of the one
/// that it has.
///
/// The host asks the source which models it has before it keeps anything. So if there's an answer, the key is right. An
/// error says what's wrong, and then nothing has changed.
pub const ADD_SOURCE: &str = "x-sepulkit/addSource";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddSource {
    pub channel: Uri,
    /// The ID of an [offer](SourceOffer).
    pub source: String,
    pub key: String,
}

impl fmt::Debug for AddSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut shown = f.debug_struct("AddSource");
        shown.field("source", &self.source);
        shown.finish_non_exhaustive()
    }
}

/// Somebody whose models the user can have with a key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceOffer {
    pub id: String,
    /// For people.
    pub name: String,
    /// Which models they have, in a few words.
    pub about: String,
    /// The page where somebody gets a key, and can say how much it may cost at most.
    pub keys: String,
    /// The host would keep the key in a file that only the user can read, but not encrypted. See
    /// [`PLAIN_SECRETS`](crate::extensions::PLAIN_SECRETS).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_plain: bool,
}

/// A request to [`HOST`](crate::extension::HOST) with [`NameSource`], without a result. Its key is gone after that, and
/// conversations with its models need another one to go on.
pub const REMOVE_SOURCE: &str = "x-sepulkit/removeSource";

/// A request to [`HOST`](crate::extension::HOST) with [`NameSource`], answered with [`TriedSource`]. A model of this
/// source has to call a tool and to understand what comes back. That takes some seconds, and it costs the user less
/// than a cent. An error says what's wrong.
pub const TRY_SOURCE: &str = "x-sepulkit/trySource";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NameSource {
    pub channel: Uri,
    /// Its ID.
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriedSource {
    /// What people call the model that has done it. It's a cheap one.
    pub model: String,
    pub millis: u32,
    /// Missing if nobody knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
}

/// A request to [`HOST`](crate::extension::HOST) with [`FindModels`], answered with [`FoundModels`].
///
/// Some sources have hundreds of models. The list that every client gets only has those of them that somebody has used
/// before, and this finds the others. Whoever chooses one of them by its ID gets it, and from then on, it's in the list,
/// too.
pub const FIND_MODELS: &str = "x-sepulkit/findModels";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindModels {
    pub channel: Uri,
    /// Some words. Each of them has to be somewhere in the ID or the name of a model. Without any, it's all of them.
    pub text: String,
    /// How many to return.
    pub most: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundModels {
    /// In the order of their sources, like in the list that every client has.
    pub models: Vec<SessionModelInfo>,
    /// How many others there are.
    pub more: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_sees_a_key_by_accident() {
        let wish = AddSource {
            channel: "x:".into(),
            source: "anthropic".into(),
            key: "sk-ant-madeup".into(),
        };
        let shown = format!("{wish:?}");
        assert!(
            shown.contains("anthropic") && !shown.contains("sk-"),
            "{shown}"
        );
    }
}
