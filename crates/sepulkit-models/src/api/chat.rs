//! OpenAI Chat Completions (`/chat/completions`), as Copilot uses it for Gemini.

use std::{borrow::Cow, collections::BTreeMap};

use sepulkit_core::{
    message::{AssistantMessage, AssistantPart, Cost, NativeReply, StopReason, Usage},
    model::{ModelError, ReplyEvent},
};
use serde::{Deserialize, Serialize};
use serde_json::{
    Map, Value, json,
    value::{RawValue, to_raw_value},
};

use super::{
    Bill, Input, Progress, ReadReply, Sorted,
    effort::Efforts,
    half_known,
    history::{Entry, FileUrl, Piece, entries},
    lenient, object, parse,
    parts::Parts,
    sealed_tokens,
};
use crate::{access::Model, company::Company, error::Complaint};

#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    stream: bool,
    stream_options: StreamOptions,
    max_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Tool<'a>>,
    messages: Vec<Message<'a>>,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
struct Tool<'a> {
    r#type: &'static str,
    function: Function<'a>,
}

#[derive(Serialize)]
struct Function<'a> {
    name: &'a str,
    description: &'a str,
    parameters: Sorted<'a>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Message<'a> {
    Original(&'a RawValue),
    Built(Built<'a>),
}

#[derive(Serialize)]
#[serde(tag = "role", rename_all = "snake_case")]
enum Built<'a> {
    System {
        content: &'a str,
    },
    User {
        content: Content<'a>,
    },
    Assistant {
        content: Option<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<ToolCall<'a>>,
    },
    Tool {
        tool_call_id: Cow<'a, str>,
        content: Content<'a>,
    },
}

#[derive(Serialize)]
struct ToolCall<'a> {
    id: Cow<'a, str>,
    r#type: &'static str,
    function: CalledFunction<'a>,
}

#[derive(Serialize)]
struct CalledFunction<'a> {
    name: &'a str,
    arguments: &'a str,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Content<'a> {
    Text(Cow<'a, str>),
    Parts(Vec<Part<'a>>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Part<'a> {
    Text { text: Cow<'a, str> },
    ImageUrl { image_url: Address<'a> },
}

#[derive(Serialize)]
struct Address<'a> {
    url: FileUrl<'a>,
}

impl<'a> From<Vec<Piece<'a>>> for Content<'a> {
    fn from(mut pieces: Vec<Piece<'a>>) -> Self {
        match pieces.pop() {
            None => Self::Text("".into()),
            Some(Piece::Text(text)) if pieces.is_empty() => Self::Text(text),
            Some(last) => {
                pieces.push(last);
                let part = |piece| match piece {
                    Piece::Text(text) => Part::Text { text },
                    // Copilot only takes images here, so no model hears anything.
                    Piece::Recording(_) => Part::Text {
                        text: "[A recording.]".into(),
                    },
                    Piece::Image(image) => Part::ImageUrl {
                        image_url: Address {
                            url: FileUrl(image),
                        },
                    },
                };
                Self::Parts(pieces.into_iter().map(part).collect())
            }
        }
    }
}

pub(super) fn body(input: &Input, efforts: Efforts) -> serde_json::Result<Vec<u8>> {
    let request = input.request;
    let mut messages = Vec::new();
    if !request.system.trim().is_empty() {
        messages.push(Message::Built(Built::System {
            content: &request.system,
        }));
    }
    for entry in entries(input, &efforts) {
        messages.push(match entry {
            Entry::User(pieces) if pieces.is_empty() => continue,
            // This format can't say either of them. There's never a new effort here.
            Entry::NewEffort(_) | Entry::EarlierRequest { .. } => continue,
            Entry::User(pieces) => Message::Built(Built::User {
                content: pieces.into(),
            }),
            Entry::Result { id, pieces, .. } => Message::Built(Built::Tool {
                tool_call_id: id,
                content: pieces.into(),
            }),
            Entry::Original(message) => Message::Original(message),
            Entry::Rebuilt { text, calls } => Message::Built(Built::Assistant {
                content: (!text.is_empty()).then_some(text),
                tool_calls: calls
                    .into_iter()
                    .map(|call| ToolCall {
                        id: call.id,
                        r#type: "function",
                        function: CalledFunction {
                            name: call.name,
                            arguments: object(call.arguments).get(),
                        },
                    })
                    .collect(),
            }),
        });
    }
    let tools = request.tools.iter().map(|tool| Tool {
        r#type: "function",
        function: Function {
            name: &tool.name,
            description: &tool.description,
            parameters: Sorted(&tool.parameters),
        },
    });
    serde_json::to_vec(&Body {
        model: &input.model.name_there,
        stream: true,
        stream_options: StreamOptions {
            include_usage: true,
        },
        max_tokens: input.max_output(),
        reasoning_effort: efforts.whole,
        tools: tools.collect(),
        messages,
    })
}

#[derive(Deserialize)]
struct Chunk {
    #[serde(default)]
    choices: Vec<Choice>,
    #[serde(default, deserialize_with = "lenient")]
    usage: Option<Counters>,
    #[serde(default, deserialize_with = "lenient")]
    copilot_usage: Option<Bill>,
    error: Option<Value>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    delta: Map<String, Value>,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Counters {
    prompt_tokens: u64,
    prompt_tokens_details: Option<PromptDetails>,
    completion_tokens: u64,
}

#[derive(Default, Deserialize)]
struct PromptDetails {
    cached_tokens: Option<u64>,
}

pub(super) struct Reader {
    model: String,
    company: Option<&'static Company>,
    /// See [`Model::mark`].
    mark: String,
    /// The fields of the message, including those that only this server knows.
    fields: Map<String, Value>,
    /// The calls by their index, each with its number among the parts.
    calls: BTreeMap<u64, (usize, Map<String, Value>)>,
    /// How many of them are complete, and the fields as they were then. That's marked in `parts`.
    complete: (usize, Map<String, Value>),
    parts: Parts,
    usage: Option<Counters>,
    cost: Option<Cost>,
    stop: Option<StopReason>,
    ended: bool,
}

impl Reader {
    pub fn new(model: &Model) -> Self {
        Self {
            model: model.info.id.clone(),
            company: model.company,
            mark: model.mark(),
            fields: Map::new(),
            calls: BTreeMap::new(),
            complete: (0, Map::new()),
            parts: Parts::default(),
            usage: None,
            cost: None,
            stop: None,
            ended: false,
        }
    }

    fn field(&mut self, name: String, value: Value, shown: &mut Vec<ReplyEvent>) {
        if let Value::String(piece) = &value {
            match name.as_str() {
                "content" | "refusal" => self.parts.text(piece, shown),
                "reasoning_text" => self.parts.thinking(piece, shown),
                _ => {}
            }
            if let Some(Value::String(text)) = self.fields.get_mut(&name) {
                text.push_str(piece);
                return;
            }
        }
        self.fields.insert(name, value);
    }

    fn call(&mut self, mut piece: Map<String, Value>, shown: &mut Vec<ReplyEvent>) {
        let next = self.calls.len() as u64;
        let index = piece.remove("index").and_then(|index| index.as_u64());
        let function = piece.remove("function").unwrap_or_default();
        let field = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let (call, fields) = self.calls.entry(index.unwrap_or(next)).or_insert_with(|| {
            let id = field(piece.get("id").unwrap_or_default());
            let name = field(&function["name"]);
            let call = self.parts.call(id, name.clone(), shown);
            let start = json!({"type": "function", "function": {"name": name}});
            let Value::Object(start) = start else {
                unreachable!("it's an object")
            };
            (call, start)
        });
        self.parts.arguments(
            *call,
            function["arguments"].as_str().unwrap_or_default(),
            shown,
        );
        // The ID, and fields such as a signature that has to go back with the call.
        for (name, value) in piece {
            if !value.is_null() && value != "" {
                fields.insert(name, value);
            }
        }
    }

    /// Nothing says that a piece is complete. But nothing can follow in a call when its arguments are.
    /// By then, there's also what seals the thought before it.
    fn look_at_calls(&mut self) {
        let mut open = self.calls.values().skip(self.complete.0);
        let is_complete = |(call, _): &(usize, Map<String, Value>)| {
            let arguments = self.parts.arguments_of(*call);
            arguments.ends_with('}') && serde_json::from_str::<&RawValue>(arguments).is_ok()
        };
        if self.calls.len() > self.complete.0 && open.all(is_complete) {
            self.complete = (self.calls.len(), self.fields.clone());
            self.parts.mark();
        }
    }

    /// The message as it has to go back. Without any content, a server may refuse it.
    fn message(
        mark: String,
        mut fields: Map<String, Value>,
        calls: impl IntoIterator<Item = (usize, Map<String, Value>)>,
        parts: &[AssistantPart],
    ) -> Option<NativeReply> {
        let calls = calls.into_iter().map(|(call, mut fields)| {
            if let Some(AssistantPart::ToolCall(call)) = parts.get(call) {
                fields["function"]["arguments"] = object(&call.arguments).get().into();
            }
            Value::Object(fields)
        });
        let calls: Vec<_> = calls.collect();
        if calls.is_empty() && fields.values().all(|value| value == "") {
            return None;
        }
        fields.insert("role".into(), "assistant".into());
        fields.entry("content").or_insert(Value::Null);
        if !calls.is_empty() {
            fields.insert("tool_calls".into(), calls.into());
        }
        let body = to_raw_value(&fields).ok()?;
        Some(NativeReply {
            api: mark,
            body: body.into(),
        })
    }

    fn stop(&mut self, reason: String) {
        let refusal = self.fields.get("refusal").and_then(Value::as_str);
        let declines = refusal.is_some_and(|refusal| !refusal.is_empty());
        self.stop = Some(match reason.as_str() {
            "length" => StopReason::OutputLimit,
            "content_filter" => StopReason::Refusal,
            "stop" if declines => StopReason::Refusal,
            "stop" | "tool_calls" if self.parts.has_calls() => StopReason::ToolCalls,
            "stop" => StopReason::EndTurn,
            _ => StopReason::Other(reason),
        });
    }
}

impl ReadReply for Reader {
    fn event(&mut self, data: &str, shown: &mut Vec<ReplyEvent>) -> Result<(), ModelError> {
        if data == "[DONE]" {
            self.ended = true;
            return Ok(());
        }
        let chunk: Chunk = parse(data)?;
        if let Some(reason) = chunk.error.filter(|reason| !reason.is_null()) {
            return Err(Complaint::from_stream(self.company, &reason).into_error());
        }
        // Every chunk has these, but only the last one has the real numbers.
        self.usage = chunk.usage.or(self.usage.take());
        self.cost = chunk.copilot_usage.map(|bill| bill.cost()).or(self.cost);
        for choice in chunk.choices {
            for (name, value) in choice.delta {
                match (name.as_str(), value) {
                    ("role", _) | (_, Value::Null) => {}
                    ("tool_calls", Value::Array(pieces)) => {
                        for piece in pieces {
                            if let Value::Object(piece) = piece {
                                self.call(piece, shown);
                            }
                        }
                    }
                    (_, value) => self.field(name, value, shown),
                }
            }
            self.look_at_calls();
            if let Some(reason) = choice.finish_reason {
                self.stop(reason);
            }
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
        let parts = self.parts.finish(shown);
        AssistantMessage {
            model: self.model,
            native: Self::message(self.mark, self.fields, self.calls.into_values(), &parts),
            parts,
            stop: self.stop.unwrap_or(StopReason::EndTurn),
            usage: self
                .usage
                .filter(|usage| usage.prompt_tokens > 0)
                .map(|usage| Usage {
                    input: usage.prompt_tokens,
                    cache_read: usage
                        .prompt_tokens_details
                        .and_then(|details| details.cached_tokens)
                        .unwrap_or(0),
                    cache_write: 0,
                    output: usage.completion_tokens,
                    cost: self.cost,
                }),
        }
    }

    /// Only calls count, because of anything else, nobody can say when it's complete. So whatever comes
    /// between two of them belongs to the second one.
    fn begun(&self) -> usize {
        match self.parts.is_at_mark() {
            true => self.complete.0,
            false => self.calls.len().max(self.complete.0 + 1),
        }
    }

    fn finished(&self) -> usize {
        self.complete.0
    }

    fn make_way(mut self: Box<Self>) -> AssistantMessage {
        self.parts.back_to_mark();
        let (count, fields) = self.complete;
        let sealed = fields.get("reasoning_opaque").and_then(Value::as_str);
        let thought = sealed.map_or(0, |sealed| sealed_tokens(sealed.len(), 1_000, 3.5));
        let output = thought + self.parts.tokens(3.6);
        let parts = self.parts.finish(&mut Vec::new());
        let calls = self.calls.into_values().take(count);
        AssistantMessage {
            model: self.model,
            native: Self::message(self.mark, fields, calls, &parts),
            parts,
            stop: StopReason::made_way(),
            usage: Some(half_known(None, output)),
        }
    }
}
