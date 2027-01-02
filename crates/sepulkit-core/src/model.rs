//! What a model provider has to do.

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use futures_util::stream::BoxStream;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::{
    message::{AssistantMessage, Cost, Message, Usage},
    tool::ToolSpec,
};

#[async_trait]
pub trait ModelProvider: Send + Sync {
    /// The models the user can pick. Models that can't be called directly are left out.
    async fn models(&self) -> Result<Vec<ModelInfo>, ModelError>;

    /// Sends one request. Dropping the stream cancels it.
    ///
    /// The provider renews a refused token once by itself. It doesn't retry anything else,
    /// because the agent loop owns the only retry budget.
    ///
    /// As long as `way` is wanted, the reply ends early where that's possible. A provider that can't
    /// do that ignores it.
    async fn reply(&self, request: ModelRequest, way: MakeWay) -> Result<ReplyStream, ModelError>;
}

/// Ends with exactly one [`ReplyEvent::Finished`] or with an error.
pub type ReplyStream = BoxStream<'static, Result<ReplyEvent, ModelError>>;

/// Everything except the last event is only for showing progress.
#[derive(Clone, Debug)]
pub enum ReplyEvent {
    Thinking(String),
    Text(String),
    ToolCallStarted { id: String, name: String },
    ToolCallArguments { id: String, json: String },
    Finished(Box<AssistantMessage>),
}

/// Whether a reply should make way for something new, such as a prompt. That can change at any time,
/// also back.
///
/// The model then finishes what it's writing: a thought, a text or a call. The reply ends there, with
/// everything that's finished and with [`StopReason::made_way`]. So nothing is ever cut off in the
/// middle. Only the provider knows where a reply can end so that the server still takes it back.
/// Where it can't, it comes to its end as usual.
///
/// [`StopReason::made_way`]: crate::message::StopReason::made_way
#[derive(Clone, Debug, Default)]
pub struct MakeWay(Arc<watch::Sender<bool>>);

impl MakeWay {
    pub fn set(&self, is_wanted: bool) {
        self.0.send_replace(is_wanted);
    }

    pub fn is_wanted(&self) -> bool {
        *self.0.borrow()
    }

    /// Returns when that isn't the same any more.
    pub async fn changes_from(&self, was_wanted: bool) {
        // It can't be closed, because this holds it open.
        _ = self.0.subscribe().wait_for(|it| *it != was_wanted).await;
    }
}

/// With the last one of these, the part of a [system prompt](ModelRequest::system) begins that others can't have,
/// because it's about this very conversation.
pub const THIS_SESSION: &str = "\n# This session\n";

#[derive(Clone, Debug)]
pub struct ModelRequest {
    pub model: String,
    /// One of the model's [`efforts`](ModelInfo::efforts). `None` leaves it to the server.
    pub effort: Option<String>,
    /// Who was asked within [`history`](Self::history), and with which effort. A new entry starts
    /// with each request for which one of the two is different than for the request before. The
    /// last one is this request. Empty if nothing has ever changed.
    ///
    /// With it, a provider can send what was sent before unchanged, so that the server still finds
    /// it in its cache. That's why a request also counts if the user has stopped it before there
    /// was a reply.
    pub asked: Vec<Asked>,
    /// It has [two parts](Self::system_parts).
    pub system: Arc<str>,
    pub tools: Arc<[ToolSpec]>,
    pub history: Vec<Arc<Message>>,
    /// How many messages this stretch has started with. They come from before it, and what was in front of
    /// them has changed since then. So it's normal that the newest models can't read the thoughts in them any
    /// more, and a mistake if that happens to others. Isn't sent.
    pub started_with: usize,
    /// The same for all requests of a conversation, so that they reach the same prompt cache.
    pub cache_key: String,
    pub max_output_tokens: Option<u32>,
    /// This is a single question. Nothing that starts like this ever comes again, so the server doesn't have
    /// to keep it in its cache, because that costs more with many models. And if it turns out that the model
    /// can't hear, that's an error, because an answer without the recordings would be worth nothing.
    pub once: bool,
    /// The server only has to keep it for a [short time](ModelInfo::short_cache_minutes).
    pub short_cache: bool,
    /// Isn't sent.
    pub expected: Expected,
}

impl ModelRequest {
    /// What the system prompt can say in other conversations, too, and the rest. Servers find the first part in
    /// their cache if another one has asked before. But they only look at certain places, so a provider has to
    /// keep the two apart. If there's no second part, that's from an earlier version.
    pub fn system_parts(&self) -> (&str, &str) {
        let own = self.system.rfind(THIS_SESSION);
        self.system.split_at(own.unwrap_or(self.system.len()))
    }
}

/// How large a request probably is, in tokens. A server says that at the end of a reply. If the reply
/// has [made way](MakeWay), that never comes, and then this helps to estimate what it has cost.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Expected {
    /// All input tokens, including the cached ones.
    pub input: u64,
    /// What the server probably finds in its cache.
    pub cached: u64,
}

/// See [`ModelRequest::asked`].
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    /// The first message that the request before didn't have yet, apart from its reply. If there's
    /// none, it's the length of the history.
    pub from: usize,
    pub model: String,
    pub effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub vendor: String,
    /// The most input tokens a request may have.
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
    /// The most bytes a request may have, with all images as Base64. `None` if nobody knows.
    pub max_request_bytes: Option<u64>,
    /// From lowest to highest. Empty if the model has no such setting.
    pub efforts: Vec<String>,
    pub accepts_images: bool,
    /// Whether it can hear [recordings](crate::message::Part::is_recording).
    pub accepts_audio: bool,
    /// `None` if a token costs the same in a long request.
    pub price_step: Option<PriceStep>,
    /// How long the server keeps a conversation in its cache, from the start of the last request
    /// that had it. What's in there costs a fraction of the normal price. `None` if nobody knows.
    pub cache_minutes: Option<u32>,
    /// Some servers promise to keep it for longer than that, but only from its first request on,
    /// however many come after that one. It's in the cache until both times are over.
    pub cache_minutes_from_start: Option<u32>,
    /// Whether it pays off to send the last request once more before that, because then the server
    /// keeps the conversation for as long again.
    pub cache_renews: bool,
    /// How long it keeps one that it [should only keep for a short time](ModelRequest::short_cache). Writing
    /// that costs less, and sending the last request once more keeps it for as long again. `None` if there's
    /// no choice.
    pub short_cache_minutes: Option<u32>,
    /// How much more each token of a conversation costs in the first request with another effort,
    /// because the server then finds nothing in its cache. `None` if it still does, or if nobody
    /// knows the price.
    pub new_effort_price: Option<Cost>,
    /// What each token costs that was in the last request, too. `None` if nobody knows.
    pub cache_prices: Option<CachePrices>,
    /// What all others cost, for people who are about to choose a model. `None` if nobody knows, or if the user doesn't
    /// get a bill for each token.
    pub token_prices: Option<TokenPrices>,
}

impl ModelInfo {
    /// What it costs to change the effort in a conversation with this many tokens. See
    /// [`new_effort_price`](Self::new_effort_price).
    pub fn cost_of_new_effort(&self, tokens: u64) -> Option<Cost> {
        let price = self.new_effort_price?;
        Some(price.times(tokens as f64 * self.input_step(tokens)))
    }

    /// What the cache has saved for this request. Without it, the server would have had to read and keep all of
    /// that once more.
    pub fn saved_by_cache(&self, used: &Usage) -> Option<Cost> {
        let CachePrices { found, forgotten } = self.cache_prices?;
        let price = forgotten.saturating_sub(found);
        let saved = price.times(used.cache_read as f64 * self.input_step(used.input));
        Some(Cost {
            is_estimate: true,
            ..saved
        })
    }

    /// How many times as much an input token costs in a request with so many of them.
    fn input_step(&self, tokens: u64) -> f64 {
        let step = self.price_step.filter(|step| tokens > step.tokens);
        step.map_or(1.0, |step| step.input)
    }
}

/// What a token costs that the server has seen before.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CachePrices {
    /// If it's still in the server's cache.
    pub found: Cost,
    /// If the server has forgotten it, so that it has to be read and kept once more.
    pub forgotten: Cost,
}

/// What a token costs without any cache.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TokenPrices {
    /// One that the model reads.
    pub input: Cost,
    /// One that it writes.
    pub output: Cost,
}

/// With more input than this, every token of a request costs more, not only those above it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceStep {
    /// The most input tokens at the normal price.
    pub tokens: u64,
    /// How many times as much an input token costs above that.
    pub input: f64,
    /// The same for an output token.
    pub output: f64,
}

#[derive(Clone, Debug, thiserror::Error)]
#[error("{message}")]
pub struct ModelError {
    pub kind: ModelErrorKind,
    /// For the user. Never contains a token, a header or the user's quota.
    pub message: String,
    /// How long the server asked us to wait.
    pub retry_after: Option<Duration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelErrorKind {
    /// Only the user can fix this, by signing in.
    SignInNeeded,
    RateLimited,
    /// The server has no capacity or failed.
    Unavailable,
    /// The connection failed, broke off or stayed silent for too long.
    Connection,
    /// The input doesn't fit the model.
    InputTooLong,
    /// The request has more bytes than the server takes. That says nothing about its tokens: mostly, it's
    /// because of images.
    TooManyBytes,
    /// The server rejected the request, and sending it again won't help.
    Rejected,
    /// The same, but nothing is wrong with the request. The user has used up their allowance, or
    /// somebody doesn't allow it.
    NotAllowed,
    /// Here, nothing is wrong with it either: there's no such model, or not for this user.
    NoModel,
    /// The server sent something we don't understand.
    Protocol,
}

impl ModelErrorKind {
    /// Whether the same request may work later.
    pub fn is_temporary(self) -> bool {
        matches!(
            self,
            Self::RateLimited | Self::Unavailable | Self::Connection
        )
    }
}
