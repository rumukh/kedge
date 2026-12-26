//! What the three request formats have in common.

use std::fmt;

use serde_json::Value;

use crate::convo::{Api, Item, Reply, ToolCall};
use crate::tools::ToolSpec;
use crate::{wire_chat, wire_messages, wire_responses};

/// Everything a request body is built from. The same input always gives the same body, so what was
/// sent before stays unchanged.
pub struct Request<'a> {
    pub model: &'a str,
    pub system: &'a str,
    pub tools: &'a [ToolSpec],
    pub items: &'a [Item],
    pub thinking: &'a Thinking,
    pub max_output: u32,
    pub cache_key: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Thinking {
    Off,
    /// A fixed number of tokens, for older Claude models.
    Budget(u32),
    /// One of the levels the live catalogue lists for the model.
    Effort(String),
}

/// What there is to show for one event of a stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    Nothing,
    Thinking(String),
    Text(String),
}

/// Builds a reply from the events of one stream.
pub trait Assemble: Send {
    fn event(&mut self, data: &str) -> Result<Shown, CallError>;

    fn is_finished(&self) -> bool;

    /// Fails if the stream stopped before the reply was complete.
    fn finish(self: Box<Self>, model: &str) -> Result<Reply, CallError>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallError {
    /// The server refused the credential (401 or 403).
    Rejected {
        status: u16,
        body: String,
    },
    Status {
        status: u16,
        body: String,
    },
    /// The server reported an error inside the stream, or sent something unreadable.
    Failed(String),
    /// The connection broke, or the stream stopped early.
    Broken(String),
}

impl CallError {
    pub fn from_status(status: u16, body: String) -> Self {
        match status {
            401 | 403 => Self::Rejected { status, body },
            _ => Self::Status { status, body },
        }
    }

    pub fn is_temporary(&self) -> bool {
        match self {
            Self::Broken(_) => true,
            Self::Status { status, .. } => matches!(*status, 408 | 429 | 500..=599),
            Self::Rejected { .. } | Self::Failed(_) => false,
        }
    }
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected { status, body } => write!(f, "credential refused ({status}): {body}"),
            Self::Status { status, body } => write!(f, "server answered {status}: {body}"),
            Self::Failed(reason) => write!(f, "request failed: {reason}"),
            Self::Broken(reason) => write!(f, "connection broke: {reason}"),
        }
    }
}

impl std::error::Error for CallError {}

pub fn body(api: Api, request: &Request) -> Value {
    match api {
        Api::Messages => wire_messages::body(request),
        Api::Responses => wire_responses::body(request),
        Api::ChatCompletions => wire_chat::body(request),
    }
}

pub fn assembler(api: Api) -> Box<dyn Assemble> {
    match api {
        Api::Messages => Box::<wire_messages::Assembler>::default(),
        Api::Responses => Box::<wire_responses::Assembler>::default(),
        Api::ChatCompletions => Box::<wire_chat::Assembler>::default(),
    }
}

/// One conversation item as a particular model gets to see it.
pub enum Seen<'a> {
    Prompt(&'a str),
    /// Written over the same API. Goes back unchanged, thinking included. A model that can't read
    /// the thinking of another one ignores it.
    Own(&'a [Value]),
    /// Written over another API. Its thinking is left out, because it can't be expressed here.
    Foreign {
        text: &'a str,
        calls: Vec<ToolCall>,
    },
    Result {
        id: String,
        output: &'a str,
        is_error: bool,
    },
}

pub fn view(items: &[Item], reader: Api) -> Vec<Seen<'_>> {
    let mut own = false;
    let mut seen = Vec::new();
    for item in items {
        seen.push(match item {
            Item::Prompt { text } => Seen::Prompt(text),
            Item::Reply(reply) => {
                own = reply.origin.api == reader;
                if own {
                    Seen::Own(&reply.native)
                } else {
                    let portable = |call: &ToolCall| ToolCall {
                        id: portable_id(&call.id),
                        ..call.clone()
                    };
                    Seen::Foreign {
                        text: &reply.text,
                        calls: reply.tool_calls.iter().map(portable).collect(),
                    }
                }
            }
            Item::ToolStarted { .. } => continue,
            Item::ToolResult {
                id,
                output,
                is_error,
            } => Seen::Result {
                // Has to match the ID the call was sent with.
                id: if own { id.clone() } else { portable_id(id) },
                output,
                is_error: *is_error,
            },
        });
    }
    seen
}

/// Claude accepts only these characters in a tool call ID, and OpenAI at most 64 of them.
fn portable_id(id: &str) -> String {
    let fits = (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    if fits {
        return id.to_owned();
    }
    let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("call_{hash:016x}")
}

pub fn parse(data: &str) -> Result<Value, CallError> {
    serde_json::from_str(data)
        .map_err(|error| CallError::Failed(format!("unreadable event: {error}")))
}

pub fn append(target: &mut Value, field: &str, piece: &str) {
    if let Some(Value::String(text)) = target.get_mut(field) {
        text.push_str(piece);
    } else {
        target[field] = Value::from(piece);
    }
}

pub fn text_of(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

pub fn count(usage: &Value, pointer: &str) -> u64 {
    usage.pointer(pointer).and_then(Value::as_u64).unwrap_or(0)
}

pub fn stopped_early() -> CallError {
    CallError::Broken("the stream stopped before the reply was complete".into())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::tools;

    const APIS: [Api; 3] = [Api::Messages, Api::Responses, Api::ChatCompletions];

    fn assemble(api: Api, model: &str, events: &[Value]) -> Result<Reply, CallError> {
        let mut assembler = assembler(api);
        for event in events {
            assembler.event(&event.to_string())?;
        }
        if api == Api::ChatCompletions {
            assembler.event("[DONE]")?;
        }
        assembler.finish(model)
    }

    fn claude() -> Vec<Value> {
        vec![
            json!({"type": "message_start", "message": {"usage": {"input_tokens": 5, "cache_read_input_tokens": 90, "cache_creation_input_tokens": 5}}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "hidden "}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "thought"}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "c2ln"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "read", "input": {}}}),
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"name\":"}}),
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "\"a.txt\"}"}}),
            json!({"type": "content_block_stop", "index": 1}),
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 7}}),
            json!({"type": "message_stop"}),
        ]
    }

    fn gpt() -> Vec<Value> {
        vec![
            json!({"type": "response.reasoning_summary_text.delta", "delta": "hidden thought"}),
            json!({"type": "response.output_item.done", "output_index": 0, "item": {"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "c2ln"}}),
            json!({"type": "response.output_item.done", "output_index": 1, "item": {"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read", "arguments": "{\"name\":\"a.txt\"}"}}),
            json!({"type": "response.completed", "response": {"status": "completed", "usage": {"input_tokens": 100, "input_tokens_details": {"cached_tokens": 90}, "output_tokens": 7}}}),
        ]
    }

    fn gemini() -> Vec<Value> {
        vec![
            json!({"choices": [{"delta": {"role": "assistant", "content": null, "reasoning_text": "hidden thought"}}]}),
            json!({"choices": [{"delta": {"reasoning_opaque": "c2ln", "tool_calls": [{"index": 0, "id": "odd:id/1", "function": {"name": "read", "arguments": "{\"name\":"}}]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "\"a.txt\"}"}}]}, "finish_reason": "tool_calls"}]}),
            json!({"choices": [], "usage": {"prompt_tokens": 100, "prompt_tokens_details": {"cached_tokens": 90}, "completion_tokens": 7}}),
        ]
    }

    fn replies() -> [Reply; 3] {
        [
            assemble(Api::Messages, "claude", &claude()).unwrap(),
            assemble(Api::Responses, "gpt", &gpt()).unwrap(),
            assemble(Api::ChatCompletions, "gemini", &gemini()).unwrap(),
        ]
    }

    /// A conversation in which each model in turn asks for a tool and gets its result.
    fn mixed_conversation() -> Vec<Item> {
        let mut items = vec![Item::Prompt { text: "go".into() }];
        for reply in replies() {
            let id = reply.tool_calls[0].id.clone();
            items.push(Item::Reply(reply));
            items.push(Item::ToolStarted { id: id.clone() });
            items.push(Item::ToolResult {
                id,
                output: "contents".into(),
                is_error: false,
            });
        }
        items
    }

    fn body_for(api: Api, model: &str, items: &[Item]) -> Value {
        body(
            api,
            &Request {
                model,
                system: "system",
                tools: &tools::specs(),
                items,
                thinking: &Thinking::Effort("low".into()),
                max_output: 1000,
                cache_key: "key",
            },
        )
    }

    #[test]
    fn each_format_gives_the_same_reply() {
        for reply in replies() {
            assert_eq!(reply.tool_calls.len(), 1, "{:?}", reply.origin);
            assert_eq!(reply.tool_calls[0].name, "read");
            assert_eq!(reply.tool_calls[0].arguments, "{\"name\":\"a.txt\"}");
            assert_eq!(reply.usage.input, 100);
            assert_eq!(reply.usage.cached, 90);
            assert_eq!(reply.usage.output, 7);
            assert!(reply.ignored.is_empty(), "{:?}", reply.ignored);
        }
    }

    #[test]
    fn a_stream_that_stops_early_is_not_a_reply() {
        for (api, events) in APIS.into_iter().zip([claude(), gpt(), gemini()]) {
            let mut assembler = assembler(api);
            for event in &events[..events.len() - 1] {
                assembler.event(&event.to_string()).unwrap();
            }
            assert!(matches!(assembler.finish("m"), Err(CallError::Broken(_))));
        }
    }

    #[test]
    fn thinking_goes_back_unchanged_over_the_same_api_and_nowhere_else() {
        let items = mixed_conversation();
        for (api, reply) in APIS.into_iter().zip(replies()) {
            let body = body_for(api, "any model", &items);
            let messages = if api == Api::Responses {
                &body["input"]
            } else {
                &body["messages"]
            };
            let sent = messages.to_string();
            for part in &reply.native {
                // Claude's parts are inside a message, the others stand on their own.
                assert!(sent.contains(&part.to_string()), "{api:?} lacks {part}");
            }
            assert_eq!(sent.matches("c2ln").count(), 1, "{api:?}");
        }
    }
    #[test]
    fn every_tool_result_refers_to_a_call_in_the_same_request() {
        let items = mixed_conversation();
        for (api, call_id, result_id) in [
            (Api::Messages, "id", "tool_use_id"),
            (Api::Responses, "call_id", "call_id"),
            (Api::ChatCompletions, "id", "tool_call_id"),
        ] {
            for model in ["claude", "gpt", "gemini"] {
                let text = body_for(api, model, &items).to_string();
                let ids = |field: &str| -> Vec<String> {
                    let start = format!("\"{field}\":\"");
                    text.split(&start)
                        .skip(1)
                        .map(|rest| rest.split('"').next().unwrap().to_owned())
                        .collect()
                };
                let calls = ids(call_id);
                let results = ids(result_id);
                assert!(results.len() >= 3);
                assert!(
                    results.iter().all(|id| calls.contains(id)),
                    "{api:?} {model}"
                );
            }
        }
    }

    #[test]
    fn what_was_sent_before_stays_the_same() {
        fn without_cache_marks(mut messages: Vec<Value>) -> Vec<Value> {
            for message in &mut messages {
                for block in message["content"].as_array_mut().into_iter().flatten() {
                    if let Some(block) = block.as_object_mut() {
                        block.remove("cache_control");
                    }
                }
            }
            messages
        }

        let items = mixed_conversation();
        for (api, field) in APIS.into_iter().zip(["messages", "input", "messages"]) {
            let messages = |saved: usize| {
                let body = body_for(api, "claude", &items[..saved]);
                without_cache_marks(body[field].as_array().unwrap().clone())
            };
            let last = messages(items.len());
            // A request is only sent after a prompt or a tool result.
            for saved in [1, 4, 7] {
                let earlier = messages(saved);
                assert_eq!(earlier, last[..earlier.len()], "{api:?} after {saved}");
            }
        }
    }
}
