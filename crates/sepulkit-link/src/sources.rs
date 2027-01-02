//! Where models come from beside GitHub Copilot, and how the user adds such a source, tries it and removes it.
//!
//! What a host has is in [`HostState::sources`](crate::extension::HostState::sources), and what it could have in
//! [`HostState::offers`](crate::extension::HostState::offers). Each of these requests needs full rights. Which models
//! somebody means with a part of a name is up to [`fitting`], for people and for the check of an agent's commands.
//!
//! **A key only goes in one direction.** It comes in with [`AddSource`], and after that, no request, no state and no
//! error has it, not even a part of it. Whoever has lost it gets a new one where it's from.

use std::fmt;

use ahp_types::{common::Uri, state::SessionModelInfo};
use serde::{Deserialize, Serialize};

use crate::extension::{Cost, ModelSource};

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
    pub keys: KeyPage,
    /// The host would keep the key in a file that only the user can read, but not encrypted. See
    /// [`PLAIN_SECRETS`](crate::extensions::PLAIN_SECRETS).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_plain: bool,
}

/// Where the user gets a key. Whoever asks for the key should show both before that.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyPage {
    /// Starts with `https://`.
    pub address: String,
    /// What matters there, in one or two sentences. With some settings, a key doesn't work here, and a lost one could
    /// cost more than it has to.
    pub advice: String,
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

impl TriedSource {
    pub fn words(&self) -> String {
        let seconds = f64::from(self.millis) / 1000.0;
        let cost = self
            .cost
            .as_ref()
            .map(|cost| format!(" and cost {}", cost.words()));
        format!(
            "It works: {} has called a tool and understood what came back. That took {seconds:.1} s{}.",
            self.model,
            cost.unwrap_or_default()
        )
    }
}

/// What people call the source that's always there. It isn't in any list.
pub const COPILOT: &str = "GitHub Copilot";

/// The source that a model is from, by its ID. `None` if that's [Copilot](COPILOT).
pub fn source_of<'a>(sources: &'a [ModelSource], model: &str) -> Option<&'a ModelSource> {
    let (source, _) = model.split_once('/')?;
    sources.iter().find(|it| it.id == source)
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

/// Finds models by their name or a part of it. In front of that, there can be the source that they're from, such as
/// `anthropic/opus`. Without one, it's those of Copilot if that has any with this name. So whoever adds another
/// source still gets the same models as before.
///
/// `about` says the ID and the name of a model, and `sources` has the IDs of all sources beside Copilot.
pub fn fitting<'a, M>(
    models: &'a [M],
    about: impl Fn(&M) -> (&str, &str),
    sources: &[impl AsRef<str>],
    name: &str,
) -> Vec<&'a M> {
    if let Some(exact) = models.iter().find(|it| about(it).0 == name) {
        return vec![exact];
    }
    // Copilot isn't among them.
    let split = |name: &str| {
        let (source, rest) = name.split_once('/')?;
        let source = sources.iter().position(|it| it.as_ref() == source)?;
        Some((source, rest.to_lowercase()))
    };
    let (source, part) = match split(name) {
        Some((source, part)) => (Some(source), part),
        None => (None, name.to_lowercase()),
    };
    let fitting = |is_from: &dyn Fn(Option<usize>) -> bool| {
        let found = models.iter().filter(|it| {
            let (id, name) = about(it);
            let (from, id) = match split(id) {
                Some((source, rest)) => (Some(source), rest),
                None => (None, id.to_lowercase()),
            };
            is_from(from) && (id.contains(&part) || name.to_lowercase().contains(&part))
        });
        found.collect::<Vec<_>>()
    };
    match fitting(&|from| from == source) {
        found if found.is_empty() => fitting(&|_| source.is_none()),
        found => found,
    }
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
