//! Copilot's model list.

use sepulkit_core::{
    message::{Cost, CostUnit},
    model::{CachePrices, ModelError, ModelErrorKind, ModelInfo, PriceStep},
};
use serde::Deserialize;
use serde_json::Value;

use super::runtime::ProviderEndpoint;
use crate::{
    access::{Endpoint, Model},
    api::Api,
    error::error,
};

/// An entry of the list, as far as Sepulkit needs it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    name: String,
    vendor: Option<String>,
    #[serde(default)]
    capabilities: Capabilities,
    policy: Option<Policy>,
    supported_reasoning_efforts: Option<Vec<String>>,
    default_reasoning_effort: Option<String>,
    /// Read later, because a model is useful without it, too.
    #[serde(default)]
    billing: Value,
}

#[derive(Default, Deserialize)]
struct Capabilities {
    #[serde(default)]
    limits: Limits,
    #[serde(default)]
    supports: Supports,
}

#[derive(Default, Deserialize)]
struct Limits {
    max_context_window_tokens: Option<u64>,
    max_prompt_tokens: Option<u64>,
    max_output_tokens: Option<u64>,
}

#[derive(Default, Deserialize)]
struct Supports {
    vision: Option<bool>,
    #[serde(rename = "toolCalls")]
    tool_calls: Option<bool>,
    adaptive_thinking: Option<String>,
}

#[derive(Deserialize)]
struct Policy {
    state: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Billing {
    token_prices: Option<Prices>,
}

/// What the tokens of a request cost if it has up to `max_prompt_tokens`.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Prices {
    input_price: Option<f64>,
    output_price: Option<f64>,
    cache_read_price: Option<f64>,
    cache_write_price: Option<f64>,
    cache_write_1h_price: Option<f64>,
    max_prompt_tokens: Option<u64>,
    /// The prices are for this many tokens.
    batch_size: Option<f64>,
    /// For longer ones. Many models have the same prices there.
    long_context: Option<Box<Prices>>,
}

impl Prices {
    fn step(&self) -> Option<PriceStep> {
        type Price = fn(&Prices) -> Option<f64>;
        const INPUT: [Price; 4] = [
            |prices| prices.input_price,
            |prices| prices.cache_read_price,
            |prices| prices.cache_write_price,
            |prices| prices.cache_write_1h_price,
        ];
        let long = self.long_context.as_deref()?;
        let times = |price: Price| {
            let normal = price(self).filter(|normal| *normal > 0.0)?;
            Some(price(long)? / normal)
        };
        let input = INPUT.into_iter().filter_map(times).fold(1.0, f64::max);
        let output = times(|prices| prices.output_price).unwrap_or(1.0);
        let step = PriceStep {
            tokens: self.max_prompt_tokens?,
            input,
            output,
        };
        (input > 1.0 || output > 1.0).then_some(step)
    }

    /// If a server doesn't find something in its cache, our requests put it there again. With many
    /// models, that costs more than only reading it.
    fn of_cache(&self) -> Option<CachePrices> {
        let writes = [self.cache_write_price, self.cache_write_1h_price];
        let new = writes
            .into_iter()
            .flatten()
            .fold(self.input_price?, f64::max);
        let (found, forgotten) = (self.of_token(self.cache_read_price?)?, self.of_token(new)?);
        (forgotten.nanos > found.nanos).then_some(CachePrices { found, forgotten })
    }

    fn of_token(&self, price: f64) -> Option<Cost> {
        let size = self.batch_size.filter(|size| *size > 0.0)?;
        Some(Cost {
            nanos: (price * 1e9 / size).round() as u64,
            unit: CostUnit::CopilotAiCredit,
            is_estimate: false,
        })
    }
}

/// How much more a token costs that the server doesn't find in its cache.
fn of_forgetting(prices: CachePrices) -> Cost {
    Cost {
        nanos: prices.forgotten.nanos - prices.found.nanos,
        ..prices.found
    }
}

fn prices(model: &str, billing: Value) -> Option<Prices> {
    let billing = Option::<Billing>::deserialize(billing)
        .inspect_err(|reason| tracing::warn!(model, %reason, "a model has unreadable prices"));
    billing.ok()??.token_prices
}

/// A model that may be usable, if there's an endpoint for it.
pub(super) struct Candidate {
    pub info: ModelInfo,
    adaptive_thinking: Option<String>,
    default_effort: Option<String>,
    /// Whether Claude's cache can last for an hour. Without a price for that, it can't.
    has_hour: bool,
    input_price: Option<Cost>,
    output_price: Option<Cost>,
    short_cache_price: Option<Cost>,
}

/// The list doesn't say it, so this is what Anthropic and OpenAI promise. If a model refuses it
/// after all, [`Provider`](crate::Provider) does without it.
fn can_change_effort(id: &str) -> bool {
    match id.split_once('-') {
        Some(("claude", _)) => version(id) >= Some((5, 5)),
        Some(("gpt", _)) => version(id) >= Some((6, 0)),
        _ => false,
    }
}

/// The list doesn't say this either.
fn has_cache_options(id: &str) -> bool {
    id.starts_with("gpt-") && version(id) >= Some((5, 6))
}

/// Nor this. Tried with one model of each family in December 2026. MAI forgets what it has thought with
/// the next prompt, and older ones of Claude and GPT probably do so, too.
fn keeps_thoughts(id: &str) -> bool {
    match id.split_once('-') {
        Some(("claude", _)) => version(id) >= Some((5, 5)),
        Some(("gpt", _)) => version(id) >= Some((5, 6)),
        Some(("grok", _)) => version(id) >= Some((4, 7)),
        _ => false,
    }
}

/// Nor this, not even in Copilot's own list. Tried with each model in January 2027: only GPT-6.3 Astra can
/// hear. If a newer one can't after all, its server says so, and [`Provider`](crate::Provider) remembers it.
fn hears(id: &str) -> bool {
    id.starts_with("gpt-") && version(id) >= Some((6, 3))
}

/// The first number in an ID such as `gpt-6-luna` or `claude-opus-5.6`.
fn version(id: &str) -> Option<(u32, u32)> {
    id.split('-').find_map(|part| {
        let (major, minor) = part.split_once('.').unwrap_or((part, "0"));
        Some((major.parse().ok()?, minor.parse().ok()?))
    })
}

/// Reads the list and leaves out what an agent can't use: models that are turned off, that can't
/// call tools, and `auto`, which only stands for other models.
pub(super) fn candidates(mut list: Value) -> Result<Vec<Candidate>, ModelError> {
    let Some(Value::Array(entries)) = list.get_mut("models").map(Value::take) else {
        return Err(error(
            ModelErrorKind::Protocol,
            "The Copilot runtime didn't send a model list.",
        ));
    };
    let candidate = |entry: Value| {
        let entry: Entry = serde_json::from_value(entry)
            .inspect_err(|reason| tracing::warn!(%reason, "a model has an unreadable entry"))
            .ok()?;
        let limits = entry.capabilities.limits;
        let supports = entry.capabilities.supports;
        let is_on = entry
            .policy
            .and_then(|policy| policy.state)
            .is_none_or(|state| state == "enabled");
        if entry.id == "auto" || !is_on || supports.tool_calls == Some(false) {
            return None;
        }
        let max_output_tokens = limits.max_output_tokens?;
        let max_input_tokens = limits.max_prompt_tokens.or_else(|| {
            let window = limits.max_context_window_tokens?;
            Some(window.saturating_sub(max_output_tokens))
        })?;
        let prices = prices(&entry.id, entry.billing).unwrap_or_default();
        let efforts = entry.supported_reasoning_efforts.unwrap_or_default();
        let forgets = !efforts.is_empty() && !can_change_effort(&entry.id);
        let cache_prices = prices.of_cache();
        Some(Candidate {
            adaptive_thinking: supports.adaptive_thinking,
            default_effort: entry.default_reasoning_effort,
            has_hour: prices.cache_write_1h_price.is_some(),
            input_price: prices.input_price.and_then(|price| prices.of_token(price)),
            output_price: prices.output_price.and_then(|price| prices.of_token(price)),
            short_cache_price: prices
                .cache_write_price
                .and_then(|price| prices.of_token(price)),
            info: ModelInfo {
                price_step: prices.step(),
                // These depend on the API.
                max_request_bytes: None,
                cache_minutes: None,
                cache_minutes_from_start: None,
                cache_renews: false,
                short_cache_minutes: None,
                new_effort_price: cache_prices.filter(|_| forgets).map(of_forgetting),
                cache_prices,
                accepts_audio: hears(&entry.id),
                id: entry.id,
                name: entry.name,
                vendor: entry.vendor.unwrap_or_default(),
                max_input_tokens,
                max_output_tokens,
                efforts,
                accepts_images: supports.vision.unwrap_or(false),
            },
        })
    };
    Ok(entries.into_iter().filter_map(candidate).collect())
}

impl Candidate {
    /// Takes over what the runtime says about calling the model: every header, plus the
    /// credentials.
    pub fn with(self, endpoint: ProviderEndpoint) -> Result<Model, ModelError> {
        let api = match (endpoint.r#type.as_str(), endpoint.wire_api.as_deref()) {
            ("anthropic", _) => Api::Messages,
            ("openai", Some("responses")) => Api::Responses,
            ("openai", _) => Api::ChatCompletions,
            (other, _) => {
                return Err(error(
                    ModelErrorKind::Protocol,
                    format!("Sepulkit doesn't know the API \"{other}\"."),
                ));
            }
        };

        let mut headers: Vec<_> = endpoint.headers.into_iter().collect();
        let mut secrets = Vec::new();
        if let Some(key) = endpoint.api_key {
            let has_authorization = headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("authorization"));
            if !has_authorization {
                headers.push(("Authorization".into(), format!("Bearer {key}")));
            }
            secrets.push(key);
        }
        // Copilot has none so far. If it expires, the server refuses it, and Sepulkit gets another.
        if let Some(token) = endpoint.session_token {
            headers.push((token.header, token.token.clone()));
            secrets.push(token.token);
        }
        let adaptive_thinking = self.adaptive_thinking.as_deref();
        let cache_minutes = match api {
            Api::Messages if !self.has_hour => Some(5),
            _ => api.cache_minutes(),
        };
        let has_cache_options = has_cache_options(&self.info.id);
        Ok(Model {
            endpoint: Endpoint::new(api, &endpoint.base_url, headers, secrets)?,
            adaptive_thinking: adaptive_thinking.is_some_and(|support| support != "unsupported"),
            can_change_effort: can_change_effort(&self.info.id),
            has_cache_options,
            keeps_thoughts: keeps_thoughts(&self.info.id),
            input_price: self.input_price,
            output_price: self.output_price,
            // Others have the same price for everything, and the list may say zero for this one.
            short_cache_price: self.short_cache_price.filter(|_| api == Api::Messages),
            default_effort: self.default_effort,
            info: ModelInfo {
                max_request_bytes: Some(api.max_request_bytes()),
                cache_minutes,
                // That's what our requests ask for. It's a promise from the moment something is
                // written. Reading it only prolongs it by the half an hour from above.
                cache_minutes_from_start: has_cache_options.then_some(12 * 60),
                // Reading costs a fortieth of writing. More often than once an hour, it wouldn't
                // pay off any more.
                cache_renews: api == Api::Messages && self.has_hour,
                short_cache_minutes: (api == Api::Messages).then_some(5),
                ..self.info
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn newer_models_can_do_more() {
        for (id, effort, cache, thoughts, sound) in [
            ("claude-opus-5.6", true, false, true, false),
            ("claude-haiku-5.5", true, false, true, false),
            ("claude-sonnet-5", false, false, false, false),
            ("claude-haiku-4.5", false, false, false, false),
            ("claude-opus-6-fast", true, false, true, false),
            ("gpt-6-luna", true, true, true, false),
            ("gpt-6.2-astra", true, true, true, false),
            ("gpt-6.3-astra", true, true, true, true),
            ("gpt-10.1-sol", true, true, true, true),
            ("gpt-5.6-sol-fast", false, true, true, false),
            ("gpt-5.3-codex", false, false, false, false),
            ("gpt-next", false, false, false, false),
            ("grok-6.4", false, false, true, false),
            ("mai-code-2-flash", false, false, false, false),
            ("gemini-4-neon", false, false, false, false),
        ] {
            let can = (
                can_change_effort(id),
                has_cache_options(id),
                keeps_thoughts(id),
                hears(id),
            );
            assert_eq!(can, (effort, cache, thoughts, sound), "{id}");
        }
    }

    /// Copilot has charged just that for the first two when the effort changed: 1.5352 credits for
    /// 4,040 tokens, and 0.1152 for about 5,000.
    #[test]
    fn a_new_effort_costs_what_the_server_reads_again() {
        for (id, efforts, prices, expected) in [
            ("claude-sonnet-5", 2, [200, 20, 250, 400], Some(380_000)),
            ("gpt-5.6-luna", 2, [20, 2, 25, 0], Some(23_000)),
            ("grok-4.7", 2, [200, 50, 0, 0], Some(150_000)),
            ("free-1", 2, [0, 0, 0, 0], None),
            // It still finds everything.
            ("claude-opus-5.6", 2, [400, 20, 500, 800], None),
            // There's no other effort.
            ("claude-haiku-4.5", 0, [100, 10, 125, 0], None),
        ] {
            let efforts = &["low", "high"][..efforts];
            let [input, read, write, write_1h] = prices;
            let list = json!({ "models": [{
                "id": id,
                "name": id,
                "capabilities": { "limits": {
                    "max_prompt_tokens": 100_000,
                    "max_output_tokens": 10_000,
                } },
                "supportedReasoningEfforts": efforts,
                "billing": { "tokenPrices": {
                    "inputPrice": input,
                    "cacheReadPrice": read,
                    "cacheWritePrice": write,
                    "cacheWrite1hPrice": write_1h,
                    "batchSize": 1_000_000,
                } },
            }] });
            let info = &candidates(list).unwrap()[0].info;
            let price = info.new_effort_price.map(|price| price.nanos);
            assert_eq!(price, expected, "{id}");
            let prices = info.cache_prices;
            let prices = prices.map(|it| (it.found.nanos, it.forgotten.nanos));
            // A token costs a millionth of these, and the user pays for the cache as well.
            let new = input.max(write).max(write_1h);
            let expected = (new > 0).then_some((read * 1_000, new * 1_000));
            assert_eq!(prices, expected, "{id}");
        }
    }
}
