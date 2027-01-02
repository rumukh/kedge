//! Anthropic Messages (`/v1/messages`).

use std::{borrow::Cow, collections::BTreeMap, sync::Arc};

use sepulkit_core::{
    message::{AssistantMessage, Cost, NativeReply, StopReason, Usage},
    model::{ModelError, ModelRequest, ReplyEvent},
    tool::ToolSpec,
};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeMap};
use serde_json::{
    Map, Value,
    value::{RawValue, to_raw_value},
};

use super::{
    Bill, Charge, Input, Progress, ReadReply, Routing, Sorted,
    effort::{Change, Efforts},
    half_known,
    history::{Entry, File, Piece, entries, note},
    lenient,
    mend::mend,
    object, parse,
    parts::Parts,
    sealed_tokens,
    thoughts::{Thoughts, Transformation},
};
use crate::{access::Model, company::Company, error::Complaint};

/// For the user. What the server says about this is for people who copy models.
const NO_THOUGHTS: &str = "Claude doesn't say what it has thought, and this looked like a question \
     about that. Ask about its results in other words, for example \u{201c}Which files are \
     wrong?\u{201d} instead of \u{201c}What have you worked out so far?\u{201d}";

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
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<Routing>,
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
#[serde(tag = "role", rename_all = "snake_case")]
enum Turn<'a> {
    User {
        content: Vec<Block<'a>>,
    },
    #[serde(rename = "assistant")]
    Original {
        content: &'a RawValue,
    },
    #[serde(rename = "assistant")]
    Rebuilt {
        content: Vec<Block<'a>>,
    },
    #[serde(rename = "system")]
    NewEffort {
        /// Has to be there, and has to be empty.
        content: [Block<'a>; 0],
        output_config: OutputConfig<'a>,
    },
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
    #[serde(skip_serializing_if = "Option::is_none")]
    ttl: Option<&'static str>,
}

impl CacheControl {
    /// All marks of a request are the same. A request for an hour can't use what was written for 5 minutes,
    /// so with both of them in one, everything new would be paid twice.
    fn of(request: &ModelRequest) -> Option<Self> {
        (!request.once).then_some(Self {
            r#type: "ephemeral",
            ttl: (!request.short_cache).then_some("1h"),
        })
    }
}

impl<'a> Block<'a> {
    fn text(text: impl Into<Cow<'a, str>>) -> Self {
        Self::Text {
            text: text.into(),
            cache_control: None,
        }
    }

    fn mark(&mut self, mark: Option<CacheControl>) {
        if let Self::Text { cache_control, .. }
        | Self::Image { cache_control, .. }
        | Self::ToolResult { cache_control, .. } = self
        {
            *cache_control = mark;
        }
    }
}

impl<'a> From<Piece<'a>> for Block<'a> {
    fn from(piece: Piece<'a>) -> Self {
        match piece {
            Piece::Text(text) => Self::text(text),
            // This API has no word for it, so no model here hears anything.
            Piece::Recording(_) => Self::text("[A recording.]"),
            Piece::Image(File { media_type, data }) => Self::Image {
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

pub(super) fn body(input: &Input, efforts: Efforts) -> serde_json::Result<Vec<u8>> {
    let request = input.request;
    let mark = CacheControl::of(request);
    let mut messages = Vec::new();
    let mut new_effort = None;
    for entry in entries(input, &efforts) {
        match entry {
            Entry::NewEffort(change) => new_effort = Some(change),
            Entry::EarlierRequest { .. } => mark_end(&mut messages, mark),
            Entry::User(pieces) => say(&mut messages, pieces.into_iter().map(Block::from)),
            Entry::Result {
                id,
                pieces,
                is_error,
            } => {
                // Claude refuses a failed result with a picture, and then the conversation could
                // never go on. The text says what went wrong, too.
                let has_picture = pieces.iter().any(|piece| matches!(piece, Piece::Image(_)));
                let result = Block::ToolResult {
                    tool_use_id: id,
                    content: pieces.into_iter().map(Block::from).collect(),
                    is_error: is_error && !has_picture,
                    cache_control: None,
                };
                say(&mut messages, [result]);
            }
            Entry::Original(content) => {
                change_effort(&mut messages, new_effort.take());
                if content.get() != "[]" {
                    messages.push(Turn::Original { content });
                }
            }
            Entry::Rebuilt { text, calls } => {
                change_effort(&mut messages, new_effort.take());
                let text = (!text.is_empty()).then(|| Block::text(text));
                let calls = calls.into_iter().map(|call| Block::ToolUse {
                    id: call.id,
                    name: call.name,
                    input: object(call.arguments),
                });
                messages.push(Turn::Rebuilt {
                    content: text.into_iter().chain(calls).collect(),
                });
            }
        }
    }
    mark_end(&mut messages, mark);
    change_effort(&mut messages, new_effort);

    let mut system = Vec::new();
    let (shared, own) = request.system_parts();
    if !shared.trim().is_empty() {
        let mut block = Block::text(shared);
        block.mark(mark);
        system.push(block);
    }
    if !own.is_empty() {
        system.push(Block::text(own));
    }
    let tools = request.tools.iter().map(|tool| Tool {
        name: &tool.name,
        description: &tool.description,
        input_schema: Sorted(&tool.parameters),
        eager_input_streaming: true,
    });
    let on_mismatch = match input.strict {
        true => Some("error"),
        false => input.drops_thoughts().then_some("drop_block"),
    };
    serde_json::to_vec(&Body {
        model: &input.model.name_there,
        max_tokens: input.max_output(),
        stream: true,
        thinking: input.model.adaptive_thinking.then(|| Thinking {
            r#type: "adaptive",
            display: "summarized",
            block_binding: on_mismatch.map(|behavior| BlockBinding {
                prefix_mismatch_behavior: behavior,
            }),
        }),
        output_config: efforts.whole.map(|effort| OutputConfig { effort }),
        tools: tools.collect(),
        system,
        messages,
        session_id: input.session(),
        provider: input.routing(),
    })
}

/// Results of parallel calls have to be in one message, so everything the user side says in a
/// row is joined.
fn say<'a>(messages: &mut Vec<Turn<'a>>, blocks: impl IntoIterator<Item = Block<'a>>) {
    let mut blocks = blocks.into_iter().peekable();
    if blocks.peek().is_none() {
        return;
    }
    if let Some(Turn::User { content }) = messages.last_mut() {
        content.extend(blocks);
    } else {
        messages.push(Turn::User {
            content: blocks.collect(),
        });
    }
}

/// Marks the end of this request, or of an earlier one that had the same up to there. From each
/// mark, the server looks back over about 20 blocks for something in its cache. So it finds the
/// earlier one no matter how much came in between, also from other models. There may be four
/// marks, and one is for the system prompt.
fn mark_end(messages: &mut [Turn], mark: Option<CacheControl>) {
    let end = messages.iter_mut().rev().find_map(|turn| match turn {
        Turn::User { content } => content.last_mut(),
        _ => None,
    });
    if let Some(end) = end {
        end.mark(mark);
    }
}

/// Goes behind what the user has said, because Haiku 5.5 makes more of a higher effort there than
/// if it comes before it.
///
/// The server ignores it until there's new input, and results of tools don't count as that. So in
/// the middle of a turn, a note comes with it.
fn change_effort<'a>(messages: &mut Vec<Turn<'a>>, change: Option<Change<'a>>) {
    let Some(change) = change else {
        return;
    };
    let is_input = |block: &Block| !matches!(block, Block::ToolResult { .. });
    let has_input = match messages.last() {
        Some(Turn::User { content }) => content.iter().any(is_input),
        _ => false,
    };
    if !has_input {
        say(messages, [Block::text(note(&change.explain()))]);
    }
    messages.push(Turn::NewEffort {
        content: [],
        output_config: OutputConfig {
            effort: change.effort,
        },
    });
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
    category: Option<String>,
    explanation: Option<String>,
}

#[derive(Default, Deserialize)]
struct Counters {
    input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    #[serde(flatten)]
    charge: Charge,
}

pub(super) struct Reader {
    model: String,
    company: Option<&'static Company>,
    /// See [`Model::mark`].
    mark: String,
    tools: Arc<[ToolSpec]>,
    thoughts: Thoughts,
    /// See [`Model::keeps_thoughts`].
    keeps_thoughts: bool,
    blocks: BTreeMap<usize, OpenBlock>,
    /// So many of them are complete, and that's marked in `parts`.
    complete: usize,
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
    is_complete: bool,
}

impl OpenBlock {
    fn field(&self, name: &str) -> &str {
        self.fields
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    fn is_thought(&self) -> bool {
        self.field("type").ends_with("thinking")
    }
}

impl Reader {
    pub fn new(model: &Model, tools: Arc<[ToolSpec]>, thoughts: Thoughts) -> Self {
        Self {
            model: model.info.id.clone(),
            company: model.company,
            mark: model.mark(),
            tools,
            thoughts,
            keeps_thoughts: model.keeps_thoughts,
            blocks: BTreeMap::new(),
            complete: 0,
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
        let block = OpenBlock {
            fields,
            call,
            is_complete: false,
        };
        self.blocks.insert(index, block);
    }

    /// Only now, a thought has its signature. Without that, no server takes it back.
    fn end(&mut self, index: usize) {
        if let Some(block) = self.blocks.get_mut(&index) {
            block.is_complete = true;
            if let Some((call, arguments)) = &mut block.call
                && let Some(mended) = mend(arguments, &self.tools)
            {
                tracing::info!(model = self.model, "a call had too few backslashes");
                arguments.clone_from(&mended);
                self.parts.mend_arguments(*call, mended);
            }
        }
        if self.blocks.values().all(|block| block.is_complete) {
            self.complete = self.blocks.len();
            self.parts.mark();
        }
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
            charge,
        } = usage;
        if self.company.is_some() {
            self.cost = charge.cost().or(self.cost);
        }
        let known = &mut self.usage;
        known.input_tokens = input_tokens.or(known.input_tokens);
        known.cache_read_input_tokens = cache_read_input_tokens.or(known.cache_read_input_tokens);
        known.cache_creation_input_tokens =
            cache_creation_input_tokens.or(known.cache_creation_input_tokens);
        known.output_tokens = output_tokens.or(known.output_tokens);
    }

    fn usage(&self) -> Option<Usage> {
        let cached = self.usage.cache_read_input_tokens.unwrap_or(0);
        let written = self.usage.cache_creation_input_tokens.unwrap_or(0);
        Some(Usage {
            // Claude counts only what comes after the cached part.
            input: self.usage.input_tokens? + cached + written,
            cache_read: cached,
            cache_write: written,
            output: self.usage.output_tokens.unwrap_or(0),
            cost: self.cost,
        })
    }

    fn stop(&mut self, reason: String, details: Option<StopDetails>) {
        self.stop = Some(match reason.as_str() {
            "tool_use" | "end_turn" | "stop_sequence" if self.parts.has_calls() => {
                StopReason::ToolCalls
            }
            "end_turn" | "stop_sequence" => StopReason::EndTurn,
            "max_tokens" | "model_context_window_exceeded" => StopReason::OutputLimit,
            "refusal" => StopReason::Refusal,
            _ => StopReason::Other(reason),
        });
        let details = details.filter(|_| self.stop == Some(StopReason::Refusal));
        let explanation = details.and_then(|details| match details.category.as_deref() {
            Some("reasoning_extraction") => Some(NO_THOUGHTS.to_owned()),
            _ => details.explanation,
        });
        if let Some(explanation) = explanation {
            // Nobody hears this before the end of the reply. If the loop asks again without what Claude
            // didn't like, nobody has to read it at all.
            self.parts.new_paragraph();
            self.parts.text(&explanation, &mut Vec::new());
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
        self.thoughts.check(&event.input_transformations)?;
        match event.r#type.as_str() {
            "message_start" => {
                if let Some(start) = event.message {
                    self.count(start.usage);
                    self.thoughts.check(&start.input_transformations)?;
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
                    self.stop(reason, delta.stop_details);
                }
            }
            "message_stop" => self.ended = true,
            "error" => {
                return Err(Complaint::from_stream(self.company, &parse(data)?).into_error());
            }
            "content_block_stop" => self.end(event.index),
            "ping" => {}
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
        AssistantMessage {
            usage: self.usage(),
            native: native(self.mark, self.blocks.into_values()),
            model: self.model,
            parts: self.parts.finish(shown),
            stop: self.stop.unwrap_or(StopReason::EndTurn),
        }
    }

    fn begun(&self) -> usize {
        self.blocks.len()
    }

    fn finished(&self) -> usize {
        let mut complete = self.blocks.values().take(self.complete);
        match self.keeps_thoughts || complete.any(|block| !block.is_thought()) {
            true => self.complete,
            false => 0,
        }
    }

    fn make_way(mut self: Box<Self>) -> AssistantMessage {
        self.parts.back_to_mark();
        let told = self.usage();
        let blocks: Vec<_> = self.blocks.into_values().take(self.complete).collect();
        let thoughts = blocks.iter().filter(|block| block.is_thought());
        let thoughts = thoughts.map(|block| {
            // One of them for a thought that people may read, and the other one for all others.
            let sealed = block.field("signature").len() + block.field("data").len();
            sealed_tokens(sealed, 1_200, 2.4)
        });
        let output = thoughts.sum::<u64>() + self.parts.tokens(2.3);
        AssistantMessage {
            model: self.model,
            parts: self.parts.finish(&mut Vec::new()),
            native: native(self.mark, blocks),
            stop: StopReason::made_way(),
            usage: Some(half_known(told, output)),
        }
    }
}

fn native(mark: String, blocks: impl IntoIterator<Item = OpenBlock>) -> Option<NativeReply> {
    let blocks: Vec<_> = blocks.into_iter().collect();
    let body = to_raw_value(&blocks).ok()?;
    Some(NativeReply {
        api: mark,
        body: body.into(),
    })
}

impl Serialize for OpenBlock {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.fields.len()))?;
        for (name, value) in &self.fields {
            match &self.call {
                // Exactly as the model wrote it, or as it meant it.
                Some((_, arguments)) if name == "input" => {
                    map.serialize_entry(name, object(arguments))?;
                }
                _ => map.serialize_entry(name, value)?,
            }
        }
        map.end()
    }
}
