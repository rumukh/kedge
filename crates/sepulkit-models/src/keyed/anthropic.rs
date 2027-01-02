//! Anthropic's list of models. It says everything except for what they cost.

use std::collections::{BTreeMap, HashSet};

use sepulkit_core::model::{ModelError, ModelErrorKind};
use serde::Deserialize;
use serde_json::Value;

use super::{Keyed, Listed, Offer, in_order, sorted};
use crate::error::error;

/// An entry of the list, as far as Sepulkit needs it.
#[derive(Deserialize)]
struct Entry {
    id: String,
    display_name: String,
    max_input_tokens: Option<u64>,
    max_tokens: Option<u64>,
    #[serde(default)]
    capabilities: Option<Capabilities>,
}

#[derive(Default, Deserialize)]
struct Capabilities {
    /// Each effort, and whether there's any.
    #[serde(default)]
    effort: BTreeMap<String, Value>,
    #[serde(default)]
    image_input: Support,
    #[serde(default)]
    thinking: Thinking,
}

#[derive(Default, Deserialize)]
struct Thinking {
    #[serde(default)]
    types: BTreeMap<String, Value>,
}

#[derive(Default, Deserialize)]
struct Support {
    supported: Option<bool>,
}

fn is_supported(value: &Value) -> bool {
    value["supported"] == true
}

pub(super) async fn offers(keyed: &Keyed) -> Result<Vec<Offer>, ModelError> {
    let mut list = keyed.ask("/v1/models?limit=1000").await?;
    let Some(Value::Array(entries)) = list.get_mut("data").map(Value::take) else {
        let message = "Anthropic didn't send a list of models.";
        return Err(error(ModelErrorKind::Protocol, message));
    };
    let mut offers: Vec<_> = entries.into_iter().filter_map(offer).collect();
    // Some are there twice, with and without the date.
    let mut ids = HashSet::new();
    offers.retain(|offer| ids.insert(offer.id.clone()));
    let names: Vec<_> = offers.iter().map(|offer| offer.id.as_str()).collect();
    let known = keyed.prices.of_claude(&keyed.client, &names).await;
    for offer in &mut offers {
        let Some(known) = known.as_ref().and_then(|known| known.find(&offer.id)) else {
            tracing::warn!(model = offer.id, "nobody knows what this model costs");
            continue;
        };
        offer.listed = known.listed();
        offer.default_effort = known.default_effort();
    }
    in_order(&mut offers);
    Ok(offers)
}

fn offer(entry: Value) -> Option<Offer> {
    let entry: Entry = serde_json::from_value(entry)
        .inspect_err(|reason| tracing::warn!(%reason, "a model has an unreadable entry"))
        .ok()?;
    let can = entry.capabilities.unwrap_or_default();
    let window = entry.max_input_tokens.filter(|window| *window > 0)?;
    let efforts = can.effort.iter();
    let efforts = efforts.filter(|(_, support)| is_supported(support));
    Some(Offer {
        id: usual_name(&entry.id),
        name_there: entry.id,
        name: entry.display_name,
        vendor: "Anthropic".into(),
        window,
        longest_reply: entry.max_tokens.filter(|most| *most > 0)?,
        efforts: sorted(efforts.map(|(effort, _)| effort.clone()).collect()),
        default_effort: None,
        accepts_images: can.image_input.supported == Some(true),
        accepts_audio: false,
        adaptive_thinking: can.thinking.types.get("adaptive").is_some_and(is_supported),
        listed: Listed::default(),
    })
}

/// Anthropic writes `claude-haiku-4-5-20251001`, and everybody else `claude-haiku-4.5`.
fn usual_name(id: &str) -> String {
    let is_number = |part: &str| !part.is_empty() && part.bytes().all(|it| it.is_ascii_digit());
    let mut parts: Vec<&str> = id.split('-').collect();
    if parts
        .last()
        .is_some_and(|last| last.len() == 8 && is_number(last))
    {
        parts.pop();
    }
    let mut name = String::new();
    for (index, part) in parts.iter().enumerate() {
        let before = index.checked_sub(1).map(|before| parts[before]);
        match before {
            None => {}
            Some(before) if is_number(before) && is_number(part) => name.push('.'),
            Some(_) => name.push('-'),
        }
        name.push_str(part);
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_has_the_same_name_everywhere() {
        for (id, expected) in [
            ("claude-opus-5-6", "claude-opus-5.6"),
            ("claude-sonnet-5", "claude-sonnet-5"),
            ("claude-haiku-4-5-20251001", "claude-haiku-4.5"),
            ("claude-opus-4-20250514", "claude-opus-4"),
            ("claude-opus-6-1-fast", "claude-opus-6.1-fast"),
            ("claude", "claude"),
        ] {
            assert_eq!(usual_name(id), expected, "{id}");
        }
    }
}
