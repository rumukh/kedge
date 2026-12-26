//! Anthropic Messages (`/v1/messages`).

use std::{borrow::Cow, collections::BTreeMap};

use kedge_core::{
    message::{AssistantMessage, Cost, NativeReply, StopReason, Usage},
    model::{ModelError, ReplyEvent},
};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeMap};
use serde_json::{
    Map, Value,
    value::{RawValue, to_raw_value},
};

use super::{
    Api, Bill, Input, Progress, ReadReply, Sorted, Transformation, check_thoughts,
    history::{Entry, Image, Piece, entries},
    lenient, object, parse,
    parts::Parts,
};
use crate::error::Complaint;

#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    max_tokens: u64,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<Thinking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<OutputConfig<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Tool<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    system: Vec<Block<'a>>,
    messages: Vec<Turn<'a>>,
}

#[derive(Serialize)]
struct Thinking {
    r#type: &'static str,
    /// Without it, the text of the thinking stays empty.
    display: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    block_binding: Option<BlockBinding>,
}

#[derive(Serialize)]
struct BlockBinding {
    prefix_mismatch_behavior: &'static str,
}

#[derive(Serialize)]
struct OutputConfig<'a> {
    effort: &'a str,
}

#[derive(Serialize)]
struct Tool<'a> {
    name: &'a str,
    description: &'a str,
    input_schema: Sorted<'a>,
    /// Otherwise the arguments only arrive once they're complete. For a large file, that would
    /// be a silence of minutes.
    eager_input_streaming: bool,
}

#[derive(Serialize)]
#[serde(tag = "role", content = "content", rename_all = "snake_case")]
enum Turn<'a> {
    User(Vec<Block<'a>>),
    #[serde(rename = "assistant")]
    Original(&'a RawValue),
    #[serde(rename = "assistant")]
    Rebuilt(Vec<Block<'a>>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block<'a> {
    Text {
        text: Cow<'a, str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    Image {
        source: Source<'a>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    ToolUse {
        id: Cow<'a, str>,
        name: &'a str,
        input: &'a RawValue,
    },
    ToolResult {
        tool_use_id: Cow<'a, str>,
        content: Vec<Block<'a>>,
        is_error: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
}

#[derive(Serialize)]
struct Source<'a> {
    r#type: &'static str,
    media_type: &'a str,
    data: &'a str,
}

/// Everything up to a block with this mark can be read from the cache next time.
#[derive(Clone, Copy, Serialize)]
struct CacheControl {
    r#type: &'static str,
    /// Without it, the cache is gone after 5 minutes. People often need longer for their next
    /// prompt, and so do builds. Then everything has to be written again, which costs far more
    /// than the higher price of this.
    ttl: &'static str,
}

impl<'a> Block<'a> {
    fn text(text: impl Into<Cow<'a, str>>) -> Self {
        Self::Text {
            text: text.into(),
            cache_control: None,
        }
    }

    fn mark(&mut self) {
        if let Self::Text { cache_control, .. }
        | Self::Image { cache_control, .. }
        | Self::ToolResult { cache_control, .. } = self
        {
            *cache_control = Some(CacheControl {
                r#type: "ephemeral",
                ttl: "1h",
            });
        }
    }
}

impl<'a> From<Piece<'a>> for Block<'a> {
    fn from(piece: Piece<'a>) -> Self {
        match piece {
            Piece::Text(text) => Self::text(text),
            Piece::Image(Image { media_type, data }) => Self::Image {
                source: Source {
                    r#type: "base64",
                    media_type,
                    data,
                },
                cache_control: None,
            },
        }
    }
}

pub(super) fn body(input: &Input) -> serde_json::Result<Vec<u8>> {
    let request = input.request;
    let mut messages = Vec::new();
    for entry in entries(&request.history, Api::Messages, input.images) {
        match entry {
            Entry::User(pieces) => say(&mut messages, pieces.into_iter().map(Block::from)),
            Entry::Result {
                id,
                pieces,
                is_error,
            } => {
                let result = Block::ToolResult {
                    tool_use_id: id,
                    content: pieces.into_iter().map(Block::from).collect(),
                    is_error,
                    cache_control: None,
                };
                say(&mut messages, [result]);
            }
            Entry::Original(content) if content.get() == "[]" => {}
            Entry::Original(content) => messages.push(Turn::Original(content)),
            Entry::Rebuilt { text, calls } => {
                let text = (!text.is_empty()).then(|| Block::text(text));
                let calls = calls.into_iter().map(|call| Block::ToolUse {
                    id: call.id,
                    name: call.name,
                    input: object(call.arguments),
                });
                messages.push(Turn::Rebuilt(text.into_iter().chain(calls).collect()));
            }
        }
    }
    // This request ends with the last user message, and the one before ended with the last but
    // one. Marking both finds the cache again, no matter how much came in between.
    messages
        .iter_mut()
        .rev()
        .filter_map(|turn| match turn {
            Turn::User(blocks) => blocks.last_mut(),
            _ => None,
        })
        .take(2)
        .for_each(Block::mark);

    let mut system = Vec::new();
    if !request.system.trim().is_empty() {
        let mut block = Block::text(&*request.system);
        block.mark();
        system.push(block);
    }
    let tools = request.tools.iter().map(|tool| Tool {
        name: &tool.name,
        description: &tool.description,
        input_schema: Sorted(&tool.parameters),
        eager_input_streaming: true,
    });
    serde_json::to_vec(&Body {
        model: &request.model,
        max_tokens: input.max_output(),
        stream: true,
        thinking: input.model.adaptive_thinking.then(|| Thinking {
            r#type: "adaptive",
            display: "summarized",
            block_binding: input.strict.then_some(BlockBinding {
                prefix_mismatch_behavior: "error",
            }),
        }),
        output_config: input.effort().map(|effort| OutputConfig { effort }),
        tools: tools.collect(),
        system,
        messages,
    })
}

/// Results of parallel calls have to be in one message, so everything the user side says in a
/// row is joined.
fn say<'a>(messages: &mut Vec<Turn<'a>>, blocks: impl IntoIterator<Item = Block<'a>>) {
    let mut blocks = blocks.into_iter().peekable();
    if blocks.peek().is_none() {
        return;
    }
    if let Some(Turn::User(last)) = messages.last_mut() {
        last.extend(blocks);
    } else {
        messages.push(Turn::User(blocks.collect()));
    }
}

/// All events of this API in one.
#[derive(Deserialize)]
struct Event {
    r#type: String,
    #[serde(default)]
    index: usize,
    message: Option<Start>,
    content_block: Option<Map<String, Value>>,
    delta: Option<Delta>,
    #[serde(default, deserialize_with = "lenient")]
    usage: Counters,
    #[serde(default, deserialize_with = "lenient")]
    copilot_usage: Option<Bill>,
    #[serde(default, deserialize_with = "lenient")]
    input_transformations: Vec<Transformation>,
}

#[derive(Deserialize)]
struct Start {
    #[serde(default, deserialize_with = "lenient")]
    usage: Counters,
    #[serde(default, deserialize_with = "lenient")]
    input_transformations: Vec<Transformation>,
}

#[derive(Deserialize)]
struct Delta {
    text: Option<String>,
    thinking: Option<String>,
    signature: Option<String>,
    partial_json: Option<String>,
    stop_reason: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    stop_details: Option<StopDetails>,
}

#[derive(Deserialize)]
struct StopDetails {
    explanation: Option<String>,
}

#[derive(Default, Deserialize)]
struct Counters {
    input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

pub(super) struct Reader {
    model: String,
    strict: bool,
    blocks: BTreeMap<usize, OpenBlock>,
    parts: Parts,
    usage: Counters,
    cost: Option<Cost>,
    stop: Option<StopReason>,
    ended: bool,
}

/// A block as far as it has arrived.
struct OpenBlock {
    fields: Map<String, Value>,
    /// For a tool call, its number among the parts and its arguments.
    call: Option<(usize, String)>,
}

impl Reader {
    pub fn new(model: String, strict: bool) -> Self {
        Self {
            model,
            strict,
            blocks: BTreeMap::new(),
            parts: Parts::default(),
            usage: Counters::default(),
            cost: None,
            stop: None,
            ended: false,
        }
    }

    fn start(&mut self, index: usize, fields: Map<String, Value>, shown: &mut Vec<ReplyEvent>) {
        let field = |name| fields.get(name).and_then(Value::as_str).unwrap_or_default();
        let mut call = None;
        self.parts.new_paragraph();
        match field("type") {
            "text" => self.parts.text(field("text"), shown),
            "thinking" => self.parts.thinking(field("thinking"), shown),
            "tool_use" => {
                let (id, name) = (field("id").to_owned(), field("name").to_owned());
                call = Some((self.parts.call(id, name, shown), String::new()));
            }
            // It has no text, but has to go back with the others.
            "redacted_thinking" => {}
            other => tracing::debug!(block = other, "unknown block"),
        }
        self.blocks.insert(index, OpenBlock { fields, call });
    }

    fn piece(&mut self, index: usize, delta: Delta, shown: &mut Vec<ReplyEvent>) {
        let Some(block) = self.blocks.get_mut(&index) else {
            tracing::debug!("a piece of an unknown block");
            return;
        };
        if let Some(text) = delta.text {
            self.parts.text(&text, shown);
            append(&mut block.fields, "text", text);
        }
        if let Some(thinking) = delta.thinking {
            self.parts.thinking(&thinking, shown);
            append(&mut block.fields, "thinking", thinking);
        }
        if let Some(signature) = delta.signature {
            append(&mut block.fields, "signature", signature);
        }
        if let (Some(json), Some((call, arguments))) = (delta.partial_json, &mut block.call) {
            self.parts.arguments(*call, &json, shown);
            arguments.push_str(&json);
        }
    }

    /// Later events repeat some counters with newer values.
    fn count(&mut self, usage: Counters) {
        let Counters {
            input_tokens,
            cache_read_input_tokens,
            cache_creation_input_tokens,
            output_tokens,
        } = usage;
        let known = &mut self.usage;
        known.input_tokens = input_tokens.or(known.input_tokens);
        known.cache_read_input_tokens = cache_read_input_tokens.or(known.cache_read_input_tokens);
        known.cache_creation_input_tokens =
            cache_creation_input_tokens.or(known.cache_creation_input_tokens);
        known.output_tokens = output_tokens.or(known.output_tokens);
    }

    fn stop(&mut self, reason: String, details: Option<StopDetails>, shown: &mut Vec<ReplyEvent>) {
        self.stop = Some(match reason.as_str() {
            // Sometimes the one is said and the other done.
            "tool_use" | "end_turn" | "stop_sequence" if self.parts.has_calls() => {
                StopReason::ToolCalls
            }
            "tool_use" | "end_turn" | "stop_sequence" => StopReason::EndTurn,
            "max_tokens" | "model_context_window_exceeded" => StopReason::OutputLimit,
            "refusal" => StopReason::Refusal,
            _ => StopReason::Other(reason),
        });
        if self.stop == Some(StopReason::Refusal)
            && let Some(explanation) = details.and_then(|details| details.explanation)
        {
            self.parts.new_paragraph();
            self.parts.text(&explanation, shown);
        }
    }
}

fn append(fields: &mut Map<String, Value>, name: &str, piece: String) {
    if let Some(Value::String(text)) = fields.get_mut(name) {
        text.push_str(&piece);
    } else {
        fields.insert(name.to_owned(), piece.into());
    }
}

impl ReadReply for Reader {
    fn event(&mut self, data: &str, shown: &mut Vec<ReplyEvent>) -> Result<(), ModelError> {
        // Copilot ends its streams with this. The API has no such event.
        if data == "[DONE]" {
            self.ended = true;
            return Ok(());
        }
        let event: Event = parse(data)?;
        self.cost = event.copilot_usage.map(|bill| bill.cost()).or(self.cost);
        self.count(event.usage);
        check_thoughts(&event.input_transformations, self.strict)?;
        match event.r#type.as_str() {
            "message_start" => {
                if let Some(start) = event.message {
                    self.count(start.usage);
                    check_thoughts(&start.input_transformations, self.strict)?;
                }
            }
            "content_block_start" => {
                self.start(event.index, event.content_block.unwrap_or_default(), shown);
            }
            "content_block_delta" => {
                if let Some(delta) = event.delta {
                    self.piece(event.index, delta, shown);
                }
            }
            "message_delta" => {
                if let Some(delta) = event.delta
                    && let Some(reason) = delta.stop_reason
                {
                    self.stop(reason, delta.stop_details, shown);
                }
            }
            "message_stop" => self.ended = true,
            "error" => return Err(Complaint::from_stream(&parse(data)?).into_error()),
            "content_block_stop" | "ping" => {}
            other => tracing::debug!(event = other, "unknown event"),
        }
        Ok(())
    }

    fn progress(&self) -> Progress {
        match (&self.stop, self.ended) {
            (None, _) => Progress::Writing,
            (Some(_), false) => Progress::Complete,
            (Some(_), true) => Progress::Ended,
        }
    }

    fn finish(self: Box<Self>, shown: &mut Vec<ReplyEvent>) -> AssistantMessage {
        let blocks: Vec<_> = self.blocks.into_values().collect();
        let body = to_raw_value(&blocks).ok();
        let cached = self.usage.cache_read_input_tokens.unwrap_or(0);
        let written = self.usage.cache_creation_input_tokens.unwrap_or(0);
        AssistantMessage {
            model: self.model,
            parts: self.parts.finish(shown),
            native: body.map(|body| NativeReply {
                api: Api::Messages.name().into(),
                body: body.into(),
            }),
            stop: self.stop.unwrap_or(StopReason::EndTurn),
            usage: self.usage.input_tokens.map(|fresh| Usage {
                // Claude counts only what comes after the cached part.
                input: fresh + cached + written,
                cache_read: cached,
                cache_write: written,
                output: self.usage.output_tokens.unwrap_or(0),
                cost: self.cost,
            }),
        }
    }
}

impl Serialize for OpenBlock {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.fields.len()))?;
        for (name, value) in &self.fields {
            match &self.call {
                // Exactly as the model wrote it.
                Some((_, arguments)) if name == "input" => {
                    map.serialize_entry(name, object(arguments))?;
                }
                _ => map.serialize_entry(name, value)?,
            }
        }
        map.end()
    }
}
