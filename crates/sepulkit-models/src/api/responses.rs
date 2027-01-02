//! OpenAI Responses (`/responses`).

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use sepulkit_core::{
    message::{AssistantMessage, AssistantPart, Cost, NativeReply, StopReason, Usage},
    model::{ModelError, ReplyEvent},
};
use serde::{Deserialize, Serialize};
use serde_json::{
    Value, json,
    value::{RawValue, to_raw_value},
};

use super::{
    Bill, Charge, Input, Progress, ReadReply, Routing, Sorted,
    effort::Efforts,
    half_known,
    history::{Entry, FileUrl, Piece, entries, note},
    lenient, parse,
    parts::Parts,
    sealed_tokens,
    thoughts::{Thoughts, Transformation},
};
use crate::{access::Model, company::Company, error::Complaint};

#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    stream: bool,
    /// The conversation lives in Sepulkit.
    store: bool,
    /// Without storage, the reasoning has to come back encrypted.
    include: [&'static str; 1],
    prompt_cache_key: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_options: Option<CacheOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<Reasoning<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Tool<'a>>,
    input: Vec<Item<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<Routing>,
}

#[derive(Serialize)]
struct CacheOptions {
    /// With `implicit`, the server decides what's worth keeping. That's the default, but it has to be
    /// there. With `explicit` and no mark anywhere, it keeps nothing.
    mode: &'static str,
    /// Without it, the server may forget the conversation after half an hour. People often need
    /// longer for their next prompt. OpenAI takes twice as much for writing then, so only Copilot
    /// gets this. There, it costs the same.
    #[serde(skip_serializing_if = "Option::is_none")]
    ttl: Option<&'static str>,
}

#[derive(Serialize)]
struct Reasoning<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<&'a str>,
    summary: &'static str,
}

#[derive(Serialize)]
struct Tool<'a> {
    r#type: &'static str,
    name: &'a str,
    description: &'a str,
    parameters: Sorted<'a>,
    strict: bool,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Item<'a> {
    Original(&'a RawValue),
    Built(Built<'a>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Built<'a> {
    Message {
        role: &'static str,
        content: Words<'a>,
    },
    FunctionCall {
        call_id: Cow<'a, str>,
        name: &'a str,
        arguments: &'a str,
    },
    FunctionCallOutput {
        call_id: Cow<'a, str>,
        output: Output<'a>,
    },
    ConfigurationUpdate {
        reasoning: NewEffort<'a>,
    },
}

#[derive(Serialize)]
#[serde(untagged)]
enum Words<'a> {
    Pieces(Vec<Content<'a>>),
    /// What another model has said. OpenRouter wants an ID for pieces of a model, and there's none.
    Said(String),
}

#[derive(Serialize)]
struct NewEffort<'a> {
    effort: &'a str,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Content<'a> {
    InputText {
        text: Cow<'a, str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt_cache_breakpoint: Option<Breakpoint>,
    },
    InputImage {
        image_url: FileUrl<'a>,
        detail: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt_cache_breakpoint: Option<Breakpoint>,
    },
    InputAudio {
        audio_url: FileUrl<'a>,
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt_cache_breakpoint: Option<Breakpoint>,
    },
    OutputText {
        text: String,
    },
}

/// With a request, the server puts up to four places into its cache. One of them is always the end.
const MOST_MARKS: usize = 3;

/// Here, the server should look for the conversation in its cache.
#[derive(Clone, Copy, Serialize)]
struct Breakpoint {
    mode: &'static str,
}

impl<'a> Content<'a> {
    fn text(text: impl Into<Cow<'a, str>>) -> Self {
        Self::InputText {
            text: text.into(),
            prompt_cache_breakpoint: None,
        }
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum Output<'a> {
    Text(Cow<'a, str>),
    Content(Vec<Content<'a>>),
}

impl<'a> From<Piece<'a>> for Content<'a> {
    fn from(piece: Piece<'a>) -> Self {
        match piece {
            Piece::Text(text) => Self::text(text),
            Piece::Image(image) => Self::InputImage {
                image_url: FileUrl(image),
                detail: "auto",
                prompt_cache_breakpoint: None,
            },
            Piece::Recording(recording) => Self::InputAudio {
                audio_url: FileUrl(recording),
                prompt_cache_breakpoint: None,
            },
        }
    }
}

impl<'a> From<Vec<Piece<'a>>> for Output<'a> {
    fn from(mut pieces: Vec<Piece<'a>>) -> Self {
        match pieces.pop() {
            None => Self::Text("".into()),
            Some(Piece::Text(text)) if pieces.is_empty() => Self::Text(text),
            Some(last) => {
                pieces.push(last);
                Self::Content(pieces.into_iter().map(Content::from).collect())
            }
        }
    }
}

pub(super) fn body(input: &Input, efforts: Efforts) -> serde_json::Result<Vec<u8>> {
    let request = input.request;
    let (mut items, mut marks) = (Vec::new(), 0);
    let say = |role, content: Vec<_>| {
        let content = (!content.is_empty()).then_some(Words::Pieces(content))?;
        Some(Item::Built(Built::Message { role, content }))
    };
    let (shared, own) = request.system_parts();
    for part in [shared, own] {
        if !part.trim().is_empty() {
            // Not in `instructions`: from GPT-6.2 on, those come after the input and are never cached.
            items.extend(say(input.model.system_role, vec![Content::text(part)]));
        }
    }
    let mut entries = entries(input, &efforts).into_iter().peekable();
    while let Some(entry) = entries.next() {
        match entry {
            // By itself, the server only looks at the ends of the last 20 messages.
            Entry::EarlierRequest { is_far } => {
                if is_far && input.has_cache_options() {
                    mark(items.last_mut());
                    marks += 1;
                }
            }
            // Before the results of the reply's calls if they're new. Behind them, GPT-6.1 Terra
            // doesn't always follow it.
            Entry::NewEffort(change) => {
                // The next request may have something else instead of the note.
                if entries.peek().is_none() && input.has_cache_options() {
                    mark(items.last_mut());
                    marks += 1;
                }
                items.push(Item::Built(Built::ConfigurationUpdate {
                    reasoning: NewEffort {
                        effort: change.effort,
                    },
                }));
                if !change.has_input {
                    let text = Content::text(note(&change.explain()));
                    items.extend(say("user", vec![text]));
                }
            }
            Entry::User(pieces) => {
                items.extend(say("user", pieces.into_iter().map(Content::from).collect()));
            }
            Entry::Result { id, pieces, .. } => {
                items.push(Item::Built(Built::FunctionCallOutput {
                    call_id: id,
                    output: pieces.into(),
                }));
            }
            Entry::Original(output) => {
                let output: Vec<&RawValue> = serde_json::from_str(output.get())?;
                items.extend(output.into_iter().map(Item::Original));
            }
            Entry::Rebuilt { text, calls } => {
                if !text.is_empty() {
                    let content = match input.model.is_sent_on() {
                        true => Words::Said(text),
                        false => Words::Pieces(vec![Content::OutputText { text }]),
                    };
                    let role = "assistant";
                    items.push(Item::Built(Built::Message { role, content }));
                }
                items.extend(calls.into_iter().map(|call| {
                    Item::Built(Built::FunctionCall {
                        call_id: call.id,
                        name: call.name,
                        arguments: call.arguments,
                    })
                }));
            }
        }
    }
    // Another session may have asked before with the same up to there, and this is its first request. All later
    // ones find more, and don't always have room for this.
    if !own.is_empty() && marks < MOST_MARKS && input.has_cache_options() {
        mark(items.first_mut());
    }
    let tools = request.tools.iter().map(|tool| Tool {
        r#type: "function",
        name: &tool.name,
        description: &tool.description,
        parameters: Sorted(&tool.parameters),
        strict: false,
    });
    serde_json::to_vec(&Body {
        model: &input.model.name_there,
        stream: true,
        store: false,
        include: ["reasoning.encrypted_content"],
        prompt_cache_key: &request.cache_key,
        prompt_cache_options: input.has_cache_options().then_some(match request.once {
            false => CacheOptions {
                mode: "implicit",
                ttl: input.model.info.cache_minutes_from_start.map(|_| "12h"),
            },
            true => CacheOptions {
                mode: "explicit",
                ttl: None,
            },
        }),
        max_output_tokens: request.max_output_tokens,
        reasoning: (!input.model.info.efforts.is_empty()).then_some(Reasoning {
            effort: efforts.whole,
            summary: "auto",
        }),
        tools: tools.collect(),
        input: items,
        session_id: input.session(),
        provider: input.routing(),
    })
}

fn mark(item: Option<&mut Item>) {
    let content = match item {
        Some(Item::Built(Built::Message {
            content: Words::Pieces(content),
            ..
        })) => content,
        Some(Item::Built(Built::FunctionCallOutput { output, .. })) => {
            // Only a list can have a mark. For the model, it's the same.
            if let Output::Text(text) = output {
                *output = Output::Content(vec![Content::text(std::mem::take(text))]);
            }
            let Output::Content(content) = output else {
                return;
            };
            content
        }
        _ => return,
    };
    if let Some(
        Content::InputText {
            prompt_cache_breakpoint,
            ..
        }
        | Content::InputImage {
            prompt_cache_breakpoint,
            ..
        }
        | Content::InputAudio {
            prompt_cache_breakpoint,
            ..
        },
    ) = content.last_mut()
    {
        *prompt_cache_breakpoint = Some(Breakpoint { mode: "explicit" });
    }
}

/// All events of this API in one.
#[derive(Deserialize)]
struct Event {
    r#type: String,
    #[serde(default)]
    output_index: u64,
    delta: Option<String>,
    item: Option<Box<RawValue>>,
    response: Option<Response>,
    #[serde(default, deserialize_with = "lenient")]
    copilot_usage: Option<Bill>,
}

#[derive(Deserialize)]
struct Response {
    status: Option<String>,
    incomplete_details: Option<IncompleteDetails>,
    error: Option<Value>,
    /// Only OpenRouter has it, and it says more than the code of the error.
    error_type: Option<Value>,
    #[serde(default, deserialize_with = "lenient")]
    usage: Option<Counters>,
    #[serde(default, deserialize_with = "lenient")]
    copilot_usage: Option<Bill>,
    #[serde(default, deserialize_with = "lenient")]
    input_transformations: Vec<Transformation>,
}

#[derive(Deserialize)]
struct IncompleteDetails {
    reason: Option<String>,
}

#[derive(Deserialize)]
struct Counters {
    input_tokens: u64,
    input_tokens_details: Option<InputDetails>,
    output_tokens: u64,
    #[serde(flatten)]
    charge: Charge,
}

#[derive(Default, Deserialize)]
struct InputDetails {
    cached_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
}

/// What's worth knowing about an item of the output.
#[derive(Deserialize)]
struct Known {
    r#type: String,
    call_id: Option<String>,
    name: Option<String>,
    arguments: Option<String>,
    #[serde(default)]
    content: Vec<Written>,
    #[serde(default)]
    summary: Vec<Written>,
}

#[derive(Deserialize)]
struct Written {
    text: Option<String>,
    refusal: Option<String>,
}

#[derive(Deserialize)]
struct Sealed<'a> {
    #[serde(borrow)]
    encrypted_content: Option<Cow<'a, str>>,
}

pub(super) struct Reader {
    model: String,
    company: Option<&'static Company>,
    /// See [`Model::mark`].
    mark: String,
    thoughts: Thoughts,
    /// See [`Model::keeps_thoughts`].
    keeps_thoughts: bool,
    begun: BTreeSet<u64>,
    /// The complete items as they came.
    items: BTreeMap<u64, Box<RawValue>>,
    /// Whether one of them is more than a thought.
    has_content: bool,
    /// How many there were when all that had begun were complete, and whether one of them was more
    /// than a thought. That's marked in `parts`.
    complete: (usize, bool),
    /// The items of which something was shown. For a call, its number among the parts.
    shown: BTreeMap<u64, Option<usize>>,
    parts: Parts,
    refused: bool,
    usage: Option<Counters>,
    cost: Option<Cost>,
    stop: Option<StopReason>,
}

impl Reader {
    pub fn new(model: &Model, thoughts: Thoughts) -> Self {
        Self {
            model: model.info.id.clone(),
            company: model.company,
            mark: model.mark(),
            thoughts,
            keeps_thoughts: model.keeps_thoughts,
            begun: BTreeSet::new(),
            items: BTreeMap::new(),
            has_content: false,
            complete: (0, false),
            shown: BTreeMap::new(),
            parts: Parts::default(),
            refused: false,
            usage: None,
            cost: None,
            stop: None,
        }
    }

    fn text(&mut self, item: u64, piece: &str, shown: &mut Vec<ReplyEvent>) {
        self.begun.insert(item);
        self.shown.entry(item).or_default();
        self.parts.text(piece, shown);
    }

    fn thinking(&mut self, item: u64, piece: &str, shown: &mut Vec<ReplyEvent>) {
        self.begun.insert(item);
        self.shown.entry(item).or_default();
        self.parts.thinking(piece, shown);
    }

    fn call(&mut self, item: u64, known: &Known, shown: &mut Vec<ReplyEvent>) -> usize {
        let call = self.shown.entry(item).or_default();
        *call.get_or_insert_with(|| {
            let id = known.call_id.clone().unwrap_or_default();
            let name = known.name.clone().unwrap_or_default();
            self.parts.call(id, name, shown)
        })
    }

    fn started(&mut self, index: u64, item: &RawValue, shown: &mut Vec<ReplyEvent>) {
        self.begun.insert(index);
        self.parts.new_paragraph();
        if let Ok(known) = serde_json::from_str::<Known>(item.get())
            && known.r#type == "function_call"
        {
            self.call(index, &known, shown);
        }
    }

    fn done(
        &mut self,
        index: u64,
        item: Box<RawValue>,
        shown: &mut Vec<ReplyEvent>,
    ) -> Result<(), ModelError> {
        let known: Known = parse(item.get())?;
        self.refused |= known.content.iter().any(|part| part.refusal.is_some());
        // Not every server streams the content of every item.
        let is_new = !self.shown.contains_key(&index);
        match known.r#type.as_str() {
            "message" if is_new => {
                for part in &known.content {
                    self.parts.new_paragraph();
                    for text in [&part.text, &part.refusal].into_iter().flatten() {
                        self.text(index, text, shown);
                    }
                }
            }
            "reasoning" if is_new => {
                for part in known.summary.iter().chain(&known.content) {
                    self.parts.new_paragraph();
                    let text = part.text.as_deref().unwrap_or_default();
                    self.thinking(index, text, shown);
                }
            }
            "function_call" => {
                let call = self.call(index, &known, shown);
                let arguments = known.arguments.as_deref().unwrap_or_default();
                self.parts.missing_arguments(call, arguments, shown);
            }
            "message" | "reasoning" => {}
            other => tracing::debug!(item = other, "unknown item"),
        }
        self.has_content |= known.r#type != "reasoning";
        self.items.insert(index, item);
        self.begun.insert(index);
        if self.items.len() == self.begun.len() {
            self.complete = (self.items.len(), self.has_content);
            self.parts.mark();
        }
        Ok(())
    }

    fn ended(&mut self, response: Response) -> Result<(), ModelError> {
        self.thoughts.check(&response.input_transformations)?;
        self.cost = response.copilot_usage.map(|bill| bill.cost()).or(self.cost);
        self.usage = response.usage;
        if let (Some(usage), Some(_)) = (&self.usage, self.company) {
            self.cost = usage.charge.cost();
        }
        let reason = response
            .incomplete_details
            .and_then(|details| details.reason);
        self.stop = Some(match reason.as_deref() {
            Some("max_output_tokens") => StopReason::OutputLimit,
            Some("content_filter") => StopReason::Refusal,
            Some(other) => StopReason::Other(other.to_owned()),
            None if response.status.as_deref() == Some("incomplete") => StopReason::OutputLimit,
            None if self.refused => StopReason::Refusal,
            None if self.parts.has_calls() => StopReason::ToolCalls,
            None => StopReason::EndTurn,
        });
        Ok(())
    }
}

impl ReadReply for Reader {
    fn event(&mut self, data: &str, shown: &mut Vec<ReplyEvent>) -> Result<(), ModelError> {
        if data == "[DONE]" {
            return Ok(());
        }
        let event: Event = parse(data)?;
        let index = event.output_index;
        let piece = event.delta.as_deref().unwrap_or_default();
        self.cost = event.copilot_usage.map(|bill| bill.cost()).or(self.cost);
        match event.r#type.as_str() {
            "response.output_text.delta" => self.text(index, piece, shown),
            "response.refusal.delta" => {
                self.refused = true;
                self.text(index, piece, shown);
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                self.thinking(index, piece, shown);
            }
            "response.reasoning_summary_part.added" | "response.content_part.added" => {
                self.parts.new_paragraph();
            }
            "response.function_call_arguments.delta" => {
                if let Some(Some(call)) = self.shown.get(&index) {
                    self.parts.arguments(*call, piece, shown);
                }
            }
            "response.output_item.added" => {
                if let Some(item) = event.item {
                    self.started(index, &item, shown);
                }
            }
            "response.output_item.done" => {
                if let Some(item) = event.item {
                    self.done(index, item, shown)?;
                }
            }
            "response.completed" | "response.incomplete" => {
                if let Some(response) = event.response {
                    self.ended(response)?;
                }
            }
            "response.failed" => {
                let reason = event.response.map_or(Value::Null, |response| {
                    json!({ "error": response.error, "error_type": response.error_type })
                });
                return Err(Complaint::from_stream(self.company, &reason).into_error());
            }
            "error" => {
                return Err(Complaint::from_stream(self.company, &parse(data)?).into_error());
            }
            "response.created"
            | "response.in_progress"
            | "response.queued"
            | "response.content_part.done"
            | "response.output_text.done"
            | "response.refusal.done"
            | "response.reasoning_summary_part.done"
            | "response.reasoning_summary_text.done"
            | "response.reasoning_text.done"
            | "response.function_call_arguments.done"
            | "keepalive" => {}
            other => tracing::debug!(event = other, "unknown event"),
        }
        Ok(())
    }

    fn progress(&self) -> Progress {
        if self.stop.is_some() {
            Progress::Ended
        } else {
            Progress::Writing
        }
    }

    fn finish(self: Box<Self>, shown: &mut Vec<ReplyEvent>) -> AssistantMessage {
        let parts = self.parts.finish(shown);
        let mut items = self.items;
        // A call gets a result, so it has to go back even if the server never finished it.
        for (index, call) in self.shown {
            if let Some(AssistantPart::ToolCall(call)) = call.and_then(|call| parts.get(call))
                && let Ok(item) = to_raw_value(&Built::FunctionCall {
                    call_id: call.id.as_str().into(),
                    name: &call.name,
                    arguments: &call.arguments,
                })
            {
                items.entry(index).or_insert(item);
            }
        }
        AssistantMessage {
            model: self.model,
            parts,
            native: native(self.mark, items.into_values()),
            stop: self.stop.unwrap_or(StopReason::EndTurn),
            // Copilot sometimes sends none if the output limit was reached.
            usage: self.usage.map(|usage| {
                let details = usage.input_tokens_details.unwrap_or_default();
                Usage {
                    input: usage.input_tokens,
                    cache_read: details.cached_tokens.unwrap_or(0),
                    cache_write: details.cache_write_tokens.unwrap_or(0),
                    output: usage.output_tokens,
                    cost: self.cost,
                }
            }),
        }
    }

    fn begun(&self) -> usize {
        self.begun.len()
    }

    fn finished(&self) -> usize {
        match self.complete {
            (count, has_content) if has_content || self.keeps_thoughts => count,
            _ => 0,
        }
    }

    fn make_way(mut self: Box<Self>) -> AssistantMessage {
        self.parts.back_to_mark();
        let items: Vec<_> = self.items.into_values().take(self.complete.0).collect();
        // Grok adds nothing to a thought.
        let name = self.model.rsplit('/').next();
        let (more, for_each) = match name.is_some_and(|name| name.starts_with("grok")) {
            true => (0, 3.6),
            false => (7_200, 19.5),
        };
        let thoughts = items.iter().filter_map(|item| {
            let thought: Sealed = serde_json::from_str(item.get()).ok()?;
            let characters = thought.encrypted_content?.len();
            Some(sealed_tokens(characters, more, for_each))
        });
        let output = thoughts.sum::<u64>() + self.parts.tokens(3.6);
        AssistantMessage {
            model: self.model,
            parts: self.parts.finish(&mut Vec::new()),
            native: native(self.mark, items),
            stop: StopReason::made_way(),
            usage: Some(half_known(None, output)),
        }
    }
}

fn native(mark: String, items: impl IntoIterator<Item = Box<RawValue>>) -> Option<NativeReply> {
    let items: Vec<_> = items.into_iter().collect();
    let body = to_raw_value(&items).ok()?;
    Some(NativeReply {
        api: mark,
        body: body.into(),
    })
}
