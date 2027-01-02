//! The three request formats. Each turns a conversation into the body of a request, and the events
//! of a stream into a reply.

mod chat;
mod effort;
mod history;
mod mend;
mod messages;
mod parts;
mod responses;
#[cfg(test)]
mod same_bytes;
#[cfg(test)]
mod simulation;
mod thoughts;

use std::sync::Arc;

pub(crate) use history::Files;
use sepulkit_core::{
    message::{AssistantMessage, Cost, Usage},
    model::{ModelError, ModelErrorKind, ModelRequest, ReplyEvent},
    tool::ToolSpec,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};
use serde_json::{Value, value::RawValue};
pub(crate) use thoughts::{Lost, Thoughts};

use crate::{access::Model, error::error};

/// A request format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Api {
    /// Anthropic Messages, for Claude.
    Messages,
    /// OpenAI Responses, for GPT, Grok and MAI.
    Responses,
    /// OpenAI Chat Completions, for Gemini.
    ChatCompletions,
}

impl Api {
    /// A part of what marks the replies that came over this API, see [`Model::mark`]. It's stored with
    /// them, so it must never change.
    pub fn name(self) -> &'static str {
        match self {
            Self::Messages => "anthropic-messages",
            Self::Responses => "openai-responses",
            Self::ChatCompletions => "openai-chat-completions",
        }
    }

    /// See [`ModelInfo::cache_minutes`](sepulkit_core::model::ModelInfo::cache_minutes).
    pub(crate) fn cache_minutes(self) -> Option<u32> {
        match self {
            // That's what our requests ask for.
            Self::Messages => Some(60),
            Self::Responses => Some(30),
            Self::ChatCompletions => None,
        }
    }

    /// See [`ModelInfo::max_request_bytes`](sepulkit_core::model::ModelInfo::max_request_bytes). The list of
    /// models doesn't say it. Tried in January 2027: with 33.5 MB, Copilot still takes a request to
    /// Claude, GPT, Grok or MAI, and with 33.6 MB not any more. For Gemini, that's 5.2 and 5.3 MB.
    pub(crate) fn max_request_bytes(self) -> u64 {
        match self {
            Self::Messages | Self::Responses => 32 << 20,
            Self::ChatCompletions => 5 << 20,
        }
    }

    pub(crate) fn path(self) -> &'static str {
        match self {
            Self::Messages => "/v1/messages",
            Self::Responses => "/responses",
            Self::ChatCompletions => "/chat/completions",
        }
    }
}

/// What the body of a request is made from.
pub(crate) struct Input<'a> {
    pub model: &'a Model,
    pub request: &'a ModelRequest,
    pub files: &'a Files,
    /// Ask for an error if something before an earlier thought has changed.
    pub strict: bool,
    /// Leave out everything that only newer models know: that the effort changes within the
    /// conversation, and how to use the cache.
    pub plain: bool,
    /// The server doesn't know what [`Self::drops_thoughts`] is about.
    pub cant_drop: bool,
}

/// Whether the model gets recordings as they are. Only one of the APIs has a word for them.
pub(crate) fn hears(model: &Model) -> bool {
    model.info.accepts_audio && model.endpoint.api == Api::Responses
}

impl Input<'_> {
    fn can_change_effort(&self) -> bool {
        // Chat Completions has no way to say it.
        let api = self.model.endpoint.api;
        self.model.can_change_effort && !self.plain && api != Api::ChatCompletions
    }

    fn has_cache_options(&self) -> bool {
        self.model.has_cache_options && !self.plain
    }

    /// Whether the server should leave out thoughts that it can't check any more, instead of refusing all of it.
    /// There shouldn't be any, because those from before this stretch [aren't sent](history::entries).
    fn drops_thoughts(&self) -> bool {
        let can_have_some = self.model.binds_thoughts() && self.model.adaptive_thinking;
        can_have_some && !self.strict && !self.cant_drop
    }

    /// Everybody who has a model keeps a cache of their own. With this, all requests of a conversation go to the
    /// same one.
    fn session(&self) -> Option<&str> {
        self.model.is_sent_on().then_some(&*self.request.cache_key)
    }

    fn routing(&self) -> Option<Routing> {
        self.model.is_sent_on().then_some(Routing {
            data_collection: "deny",
        })
    }

    fn max_output(&self) -> u64 {
        self.request
            .max_output_tokens
            .map_or(self.model.info.max_output_tokens, u64::from)
    }
}

/// To whom OpenRouter may send a request on.
#[derive(Serialize)]
struct Routing {
    /// Some companies keep what they get, or train their models with it. They're left out.
    data_collection: &'static str,
}

/// A request that only needs an address.
pub(crate) struct Prepared {
    pub body: Vec<u8>,
    pub strict: bool,
    /// See [`Input::drops_thoughts`].
    pub drops_thoughts: bool,
    /// Whether it says somewhere in the conversation that the effort has changed.
    pub changes_effort: bool,
    /// Whether there's something in it that only newer models know, see [`Input::plain`].
    pub has_news: bool,
    /// See [`ModelRequest::short_cache`].
    pub short_cache: bool,
}

/// Writes a request.
///
/// **The same input has to give the same bytes in every process and every version of Sepulkit.**
/// Otherwise all running sessions lose their prompt cache, and the newest models their earlier
/// thinking.
///
/// Fails if it has too many bytes for the server.
pub(crate) fn prepare(input: &Input) -> Result<Prepared, ModelError> {
    let efforts = input.efforts();
    let changes_effort = !efforts.changes.is_empty();
    let body = match input.model.endpoint.api {
        Api::Messages => messages::body(input, efforts),
        Api::Responses => responses::body(input, efforts),
        Api::ChatCompletions => chat::body(input, efforts),
    };
    let body = body.map_err(|_| {
        error(
            ModelErrorKind::Rejected,
            "The conversation can't be turned into a request.",
        )
    })?;
    // The loop has only estimated this. Without this check, all of it would be sent before the server
    // says no.
    let most = input.model.info.max_request_bytes.unwrap_or(u64::MAX);
    if body.len() as u64 > most {
        let megabytes = |bytes: u64| bytes as f64 / 1e6;
        let (size, most) = (megabytes(body.len() as u64), megabytes(most));
        return Err(error(
            ModelErrorKind::TooManyBytes,
            format!("The request has {size:.1} MB, and the model's server takes {most:.1} MB."),
        ));
    }
    Ok(Prepared {
        body,
        strict: input.strict,
        drops_thoughts: input.drops_thoughts(),
        changes_effort,
        has_news: changes_effort || input.has_cache_options(),
        short_cache: input.request.short_cache,
    })
}

/// Builds a reply from the events of one stream.
///
/// A reply consists of pieces: thoughts, texts and calls. If it has to
/// [make way](sepulkit_core::model::MakeWay), it can only end between two of them.
pub(crate) trait ReadReply: Send {
    /// Takes the data of one event, and adds what there is to show to `shown`.
    fn event(&mut self, data: &str, shown: &mut Vec<ReplyEvent>) -> Result<(), ModelError>;

    fn progress(&self) -> Progress;

    /// The reply, once there is [progress](Self::progress) beyond [`Progress::Writing`]. Adds what
    /// hasn't been shown yet to `shown`.
    fn finish(self: Box<Self>, shown: &mut Vec<ReplyEvent>) -> AssistantMessage;

    /// How many pieces have begun.
    fn begun(&self) -> usize;

    /// After how many pieces the reply can end, so that its server takes them back without the rest.
    /// That's as many as possible, and all of them are finished. 0 if it can't end yet.
    fn finished(&self) -> usize;

    /// The reply as far as it's [finished](Self::finished). The server hasn't said yet what it has
    /// used, only sometimes how large the request was. So its `output` is an estimate.
    fn make_way(self: Box<Self>) -> AssistantMessage;
}

/// Roughly how many tokens a thought had that came back sealed. Each server adds `more` characters to
/// it, whatever its length is.
fn sealed_tokens(characters: usize, more: usize, for_each: f64) -> u64 {
    (characters.saturating_sub(more) as f64 / for_each) as u64
}

/// The usage of a reply that has made way. `told` is what the server has said before that.
fn half_known(told: Option<Usage>, output: u64) -> Usage {
    Usage {
        output,
        cost: None,
        ..told.unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    Writing,
    /// The server has said why the model stopped, so nothing of the reply is missing. The number
    /// of tokens may still follow.
    Complete,
    /// Nothing more will come.
    Ended,
}

/// Reads the reply of `model`, which can use these tools.
pub(crate) fn reader(
    model: &Model,
    tools: &Arc<[ToolSpec]>,
    thoughts: Thoughts,
) -> Box<dyn ReadReply> {
    match model.endpoint.api {
        Api::Messages => Box::new(messages::Reader::new(model, tools.clone(), thoughts)),
        Api::Responses => Box::new(responses::Reader::new(model, thoughts)),
        Api::ChatCompletions => Box::new(chat::Reader::new(model)),
    }
}

fn parse<T: DeserializeOwned>(data: &str) -> Result<T, ModelError> {
    serde_json::from_str(data).map_err(|reason| {
        // Only the position, because the text could be part of a reply.
        error(
            ModelErrorKind::Protocol,
            format!(
                "The model's server sent something unreadable (column {}).",
                reason.column()
            ),
        )
    })
}

/// For what's only nice to know. If it doesn't look as expected, it's left out. A reply that has
/// been paid for must not get lost because of it.
fn lenient<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// What a request cost. Copilot adds it to the events of all three APIs.
#[derive(Deserialize)]
struct Bill {
    total_nano_aiu: f64,
}

impl Bill {
    fn cost(&self) -> Cost {
        Cost::credits(self.total_nano_aiu.max(0.0) as u64)
    }
}

/// What OpenRouter takes for a request, in dollars. It's in the usage.
#[derive(Default, Deserialize)]
struct Charge {
    #[serde(default, deserialize_with = "lenient")]
    cost: Option<f64>,
    /// The user has given OpenRouter a key of somebody who has the model. Then that one also gets something.
    #[serde(default, deserialize_with = "lenient")]
    is_byok: bool,
    #[serde(default, deserialize_with = "lenient")]
    cost_details: ChargeDetails,
}

#[derive(Default, Deserialize)]
struct ChargeDetails {
    upstream_inference_cost: Option<f64>,
}

impl Charge {
    fn cost(&self) -> Option<Cost> {
        let others = self.cost_details.upstream_inference_cost;
        let others = others.filter(|_| self.is_byok).unwrap_or_default();
        Some(Cost::dollars((self.cost? + others).max(0.0)))
    }
}

/// JSON whose fields are always written in the same order.
///
/// `serde_json` keeps the order in which they were added, because of its feature `preserve_order`.
struct Sorted<'a>(&'a Value);

impl Serialize for Sorted<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Object(fields) => {
                let mut fields: Vec<_> = fields.iter().collect();
                fields.sort_unstable_by_key(|(name, _)| *name);
                serializer.collect_map(
                    fields
                        .into_iter()
                        .map(|(name, value)| (name, Sorted(value))),
                )
            }
            Value::Array(items) => serializer.collect_seq(items.iter().map(Sorted)),
            other => other.serialize(serializer),
        }
    }
}

/// The arguments of a tool call as a JSON object. If the output limit cuts a model off, they're
/// something else, and two of the three APIs refuse that in the history.
fn object(arguments: &str) -> &RawValue {
    serde_json::from_str::<&RawValue>(arguments)
        .ok()
        .filter(|json| json.get().starts_with('{'))
        .unwrap_or_else(|| serde_json::from_str("{}").expect("this is JSON"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Otherwise, the same tools could become other bytes in the next version of Sepulkit, and every
    /// running session would lose its prompt cache.
    #[test]
    fn the_order_of_fields_means_nothing() {
        let schema: Value = serde_json::from_str(r#"{"b":[{"d":1,"c":2}],"a":3}"#).unwrap();
        let json = serde_json::to_string(&Sorted(&schema)).unwrap();
        assert_eq!(json, r#"{"a":3,"b":[{"c":2,"d":1}]}"#);
    }
}
