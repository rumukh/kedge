//! OpenRouter's list of models. Everybody may see it, and it also says what each of them costs.

use sepulkit_core::model::{ModelError, ModelErrorKind};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use super::{Keyed, Listed, Offer, SMALLEST_WINDOW, in_order, sorted};
use crate::{error::error, family::version, prices::Prices};

/// An entry of the list, as far as Sepulkit needs it.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Entry {
    /// Who has made the model, and its name.
    id: String,
    name: String,
    context_length: Option<u64>,
    architecture: Architecture,
    pricing: Pricing,
    top_provider: Provider,
    supported_parameters: Vec<String>,
    endpoints: Option<Vec<String>>,
    reasoning: Option<Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Architecture {
    input_modalities: Vec<String>,
    output_modalities: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Provider {
    context_length: Option<u64>,
    max_completion_tokens: Option<u64>,
}

/// In dollars for a token.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Pricing {
    #[serde(deserialize_with = "number")]
    prompt: Option<f64>,
    #[serde(deserialize_with = "number")]
    completion: Option<f64>,
    #[serde(deserialize_with = "number")]
    input_cache_read: Option<f64>,
    #[serde(deserialize_with = "number")]
    input_cache_write: Option<f64>,
    #[serde(deserialize_with = "number")]
    input_cache_write_1h: Option<f64>,
    /// Other prices for longer requests, or for certain hours of the day.
    overrides: Vec<Value>,
    /// Only for those.
    min_prompt_tokens: Option<u64>,
}

/// They're written as text, so that nothing gets rounded.
fn number<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<f64>, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::String(text) => text.parse().ok(),
        value => value.as_f64(),
    })
}

impl Pricing {
    /// `or` has the prices that count where this says nothing.
    fn prices(&self, or: &Prices) -> Prices {
        Prices {
            input: self.prompt.or(or.input),
            output: self.completion.or(or.output),
            cached: self.input_cache_read.or(or.cached),
            written: self.input_cache_write.or(or.written),
            written_for_an_hour: self.input_cache_write_1h.or(or.written_for_an_hour),
        }
    }

    fn listed(&self) -> Listed {
        let mut prices = self.prices(&Prices::default());
        let steps = self.overrides.iter().filter(|it| it["utc_start"].is_null());
        let steps = steps.filter_map(|it| Self::deserialize(it).ok());
        let steps = steps.filter_map(|it| Some((it.min_prompt_tokens?, it)));
        let mut steps: Vec<_> = steps.collect();
        steps.sort_by_key(|(tokens, _)| *tokens);
        for (tokens, above) in steps {
            let above = above.prices(&prices);
            // An agent is soon above this, so these are its normal prices.
            if tokens < 2 * SMALLEST_WINDOW {
                prices = above;
                continue;
            }
            let step = prices.step(tokens, &above);
            return Listed { prices, step };
        }
        Listed { prices, step: None }
    }
}

impl Entry {
    /// Without who has made it.
    pub fn name(&self) -> &str {
        self.id.split_once('/').map_or(&self.id, |(_, name)| name)
    }

    pub fn is_claude(&self) -> bool {
        self.id.starts_with("anthropic/claude-")
    }

    pub fn listed(&self) -> Listed {
        self.pricing.listed()
    }

    pub fn default_effort(&self) -> Option<String> {
        if self.name() == "claude-opus-5.5" {
            // The list says `high`, but both companies' documentation says this.
            return Some("medium".into());
        }
        let effort = self.reasoning.as_ref()?.get("default_effort")?;
        effort.as_str().map(str::to_owned)
    }

    /// Without anything, the model has no such setting. `null` means that OpenRouter takes every effort, and
    /// turns it into something that the model knows.
    fn efforts(&self) -> Vec<String> {
        let Some(reasoning) = &self.reasoning else {
            return Vec::new();
        };
        let always_thinks = reasoning["mandatory"] == true;
        match reasoning.get("supported_efforts") {
            None => Vec::new(),
            Some(Value::Array(efforts)) => {
                let efforts = efforts.iter().filter_map(Value::as_str);
                sorted(efforts.map(str::to_owned).collect())
            }
            Some(_) => {
                let efforts = ["none", "low", "medium", "high"];
                let efforts = efforts.iter().skip(usize::from(always_thinks));
                efforts.map(ToString::to_string).collect()
            }
        }
    }

    /// Leaves out what an agent can't use: models without tools or with too little room, those that answer
    /// with pictures or sound, those that only answer hours later, and names that stand for other models.
    fn is_useful(&self) -> bool {
        let is_another_name = self.id.starts_with('~') || self.id.starts_with("openrouter/");
        // Below zero, it depends on the model that OpenRouter chooses for each request.
        let has_no_price = self.pricing.prompt.is_none_or(|price| price < 0.0);
        let can = |ability: &str| self.supported_parameters.iter().any(|it| it == ability);
        let paths = self.endpoints.as_deref().unwrap_or_default();
        let path = match self.is_claude() {
            true => "/api/v1/messages",
            false => "/api/v1/responses",
        };
        !is_another_name
            && !has_no_price
            && !self.id.contains(":batch")
            && can("tools")
            && self.architecture.output_modalities == ["text"]
            && self
                .window()
                .is_some_and(|window| window >= SMALLEST_WINDOW)
            && (self.endpoints.is_none() || paths.iter().any(|it| it == path))
    }

    /// The first number is what the largest of all servers takes. The second one is from the server that gets most
    /// of the requests.
    fn window(&self) -> Option<u64> {
        let windows = [self.context_length, self.top_provider.context_length];
        windows.into_iter().flatten().min()
    }

    fn offer(self) -> Option<Offer> {
        let window = self.window()?;
        let listed = self.listed();
        let takes = |kind: &str| {
            self.architecture
                .input_modalities
                .iter()
                .any(|it| it == kind)
        };
        let maker = self.id.split('/').next().unwrap_or_default();
        let (vendor, name) = self.name.split_once(": ").unwrap_or((maker, &self.name));
        Some(Offer {
            longest_reply: self.top_provider.max_completion_tokens.unwrap_or(window),
            efforts: self.efforts(),
            default_effort: self.default_effort(),
            accepts_images: takes("image"),
            accepts_audio: takes("audio"),
            // Opus and Sonnet 4.6 were the first ones.
            adaptive_thinking: self.is_claude() && version(self.name()) >= Some((4, 6)),
            name: name.into(),
            vendor: vendor.into(),
            window,
            listed,
            name_there: self.id.clone(),
            id: self.id,
        })
    }
}

pub(super) async fn offers(keyed: &Keyed) -> Result<Vec<Offer>, ModelError> {
    // Only what the user's own settings there allow. This one needs the key, so it also says whether that's right.
    let list = keyed.ask("/api/v1/models/user").await?;
    let entries = entries(list)?.into_iter();
    let mut offers: Vec<_> = entries
        .filter(Entry::is_useful)
        .filter_map(Entry::offer)
        .collect();
    in_order(&mut offers);
    Ok(offers)
}

pub(super) fn entries(mut list: Value) -> Result<Vec<Entry>, ModelError> {
    let Some(Value::Array(entries)) = list.get_mut("data").map(Value::take) else {
        let message = "OpenRouter didn't send a list of models.";
        return Err(error(ModelErrorKind::Protocol, message));
    };
    let entry = |entry: Value| {
        serde_json::from_value(entry)
            .inspect_err(|reason| tracing::warn!(%reason, "a model has an unreadable entry"))
            .ok()
    };
    Ok(entries.into_iter().filter_map(entry).collect())
}
