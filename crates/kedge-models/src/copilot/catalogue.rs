//! Copilot's model list.

use kedge_core::model::{ModelError, ModelErrorKind, ModelInfo};
use serde::Deserialize;
use serde_json::Value;

use super::runtime::ProviderEndpoint;
use crate::{
    access::{Endpoint, Model},
    api::Api,
    error::error,
};

/// An entry of the list, as far as Kedge needs it.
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

/// A model that may be usable, if there's an endpoint for it.
pub(super) struct Candidate {
    pub info: ModelInfo,
    adaptive_thinking: bool,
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
        Some(Candidate {
            info: ModelInfo {
                id: entry.id,
                name: entry.name,
                vendor: entry.vendor.unwrap_or_default(),
                max_input_tokens,
                max_output_tokens,
                efforts: entry.supported_reasoning_efforts.unwrap_or_default(),
                accepts_images: supports.vision.unwrap_or(false),
            },
            adaptive_thinking: supports
                .adaptive_thinking
                .is_some_and(|support| support != "unsupported"),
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
                    format!("Kedge doesn't know the API \"{other}\"."),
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
        // Copilot has none so far. If it expires, the server refuses it, and Kedge gets another.
        if let Some(token) = endpoint.session_token {
            headers.push((token.header, token.token.clone()));
            secrets.push(token.token);
        }
        Ok(Model {
            endpoint: Endpoint::new(api, &endpoint.base_url, headers, secrets)?,
            info: self.info,
            adaptive_thinking: self.adaptive_thinking,
        })
    }
}
