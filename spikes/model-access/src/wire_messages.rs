//! Anthropic Messages (`/v1/messages`).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::convo::{Api, Origin, Reply, ToolCall, Usage};
use crate::wire::{
    Assemble, CallError, Request, Seen, Shown, Thinking, append, count, parse, stopped_early,
    text_of, view,
};

pub fn body(request: &Request) -> Value {
    let mut messages: Vec<Value> = Vec::new();
    for seen in view(request.items, Api::Messages) {
        match seen {
            Seen::Prompt(text) => push(
                &mut messages,
                "user",
                vec![json!({"type": "text", "text": text})],
            ),
            Seen::Own(blocks) => push(&mut messages, "assistant", blocks.to_vec()),
            Seen::Foreign { text, calls } => {
                let mut blocks = Vec::new();
                if !text.trim().is_empty() {
                    blocks.push(json!({"type": "text", "text": text}));
                }
                blocks.extend(calls.iter().map(|call| {
                    let input = serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
                    json!({"type": "tool_use", "id": call.id, "name": call.name, "input": input})
                }));
                push(&mut messages, "assistant", blocks);
            }
            Seen::Result {
                id,
                output,
                is_error,
            } => push(
                &mut messages,
                "user",
                vec![json!({
                    "type": "tool_result",
                    "tool_use_id": id,
                    "content": output,
                    "is_error": is_error,
                })],
            ),
        }
    }
    // Everything up to here can be read from the cache next time.
    if let Some(block) = messages
        .last_mut()
        .and_then(|message| message["content"].as_array_mut())
        .and_then(|blocks| blocks.last_mut())
    {
        block["cache_control"] = json!({"type": "ephemeral"});
    }

    let tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.parameters,
            })
        })
        .collect();
    let mut body = json!({
        "model": request.model,
        "max_tokens": request.max_output,
        "stream": true,
        "system": [{
            "type": "text",
            "text": request.system,
            "cache_control": {"type": "ephemeral"},
        }],
        "tools": tools,
        "messages": messages,
    });
    match request.thinking {
        Thinking::Off => {}
        Thinking::Budget(tokens) => {
            body["thinking"] = json!({"type": "enabled", "budget_tokens": tokens});
        }
        Thinking::Effort(effort) => {
            // Without "display" the text of the thinking stays empty.
            body["thinking"] = json!({"type": "adaptive", "display": "summarized"});
            body["output_config"] = json!({"effort": effort});
        }
    }
    body
}

/// Results of parallel tool calls have to be in one message, so equal roles are joined.
fn push(messages: &mut Vec<Value>, role: &str, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut()
        && last["role"] == role
        && let Some(content) = last["content"].as_array_mut()
    {
        content.extend(blocks);
        return;
    }
    messages.push(json!({"role": role, "content": blocks}));
}

#[derive(Default)]
pub struct Assembler {
    blocks: Vec<Value>,
    /// Tool arguments arrive as pieces of JSON text, kept here by block.
    arguments: BTreeMap<usize, String>,
    stop: String,
    usage: Value,
    finished: bool,
    ignored: BTreeSet<String>,
}

impl Assembler {
    fn delta(&mut self, event: &Value) -> Result<Shown, CallError> {
        let index = event["index"].as_u64().unwrap_or(u64::MAX) as usize;
        let delta = &event["delta"];
        let Some(block) = self.blocks.get_mut(index) else {
            return Err(CallError::Failed("a piece of an unknown block".into()));
        };
        let kind = delta["type"].as_str().unwrap_or_default();
        let field = match kind {
            "text_delta" => "text",
            "thinking_delta" => "thinking",
            "signature_delta" => "signature",
            "input_json_delta" => {
                let piece = delta["partial_json"].as_str().unwrap_or_default();
                self.arguments.entry(index).or_default().push_str(piece);
                return Ok(Shown::Nothing);
            }
            _ => {
                self.ignored.insert(kind.to_owned());
                return Ok(Shown::Nothing);
            }
        };
        let piece = text_of(&delta[field]);
        append(block, field, &piece);
        Ok(match field {
            "text" => Shown::Text(piece),
            "thinking" => Shown::Thinking(piece),
            _ => Shown::Nothing,
        })
    }

    /// Later events repeat some counters with newer values.
    fn update_usage(&mut self, usage: &Value) {
        for (name, value) in usage.as_object().into_iter().flatten() {
            self.usage[name.as_str()] = value.clone();
        }
    }
}

impl Assemble for Assembler {
    fn event(&mut self, data: &str) -> Result<Shown, CallError> {
        let event = parse(data)?;
        match event["type"].as_str().unwrap_or_default() {
            "message_start" => self.update_usage(&event["message"]["usage"]),
            "content_block_start" => self.blocks.push(event["content_block"].clone()),
            "content_block_delta" => return self.delta(&event),
            "message_delta" => {
                self.update_usage(&event["usage"]);
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    self.stop = reason.to_owned();
                }
            }
            "message_stop" => self.finished = true,
            "error" => return Err(CallError::Failed(event["error"].to_string())),
            "content_block_stop" | "ping" => {}
            other => {
                self.ignored.insert(other.to_owned());
            }
        }
        Ok(Shown::Nothing)
    }

    fn is_finished(&self) -> bool {
        self.finished
    }

    fn finish(mut self: Box<Self>, model: &str) -> Result<Reply, CallError> {
        if !self.finished {
            return Err(stopped_early());
        }
        let mut text = String::new();
        let mut tool_calls = Vec::new();
        for (index, block) in self.blocks.iter_mut().enumerate() {
            match block["type"].as_str().unwrap_or_default() {
                "text" => text.push_str(block["text"].as_str().unwrap_or_default()),
                "tool_use" => {
                    let arguments = self
                        .arguments
                        .remove(&index)
                        .filter(|arguments| !arguments.is_empty())
                        .unwrap_or_else(|| "{}".to_owned());
                    // Fails if the reply hit the output limit in the middle of a call.
                    block["input"] = serde_json::from_str(&arguments).map_err(|error| {
                        CallError::Failed(format!("incomplete tool arguments: {error}"))
                    })?;
                    tool_calls.push(ToolCall {
                        id: text_of(&block["id"]),
                        name: text_of(&block["name"]),
                        arguments,
                    });
                }
                _ => {}
            }
        }
        let cached = count(&self.usage, "/cache_read_input_tokens");
        let cache_written = count(&self.usage, "/cache_creation_input_tokens");
        Ok(Reply {
            origin: Origin {
                model: model.to_owned(),
                api: Api::Messages,
            },
            text,
            tool_calls,
            native: self.blocks,
            stop: self.stop,
            usage: Usage {
                // Claude counts only the uncached part here.
                input: count(&self.usage, "/input_tokens") + cached + cache_written,
                cached,
                cache_written,
                output: count(&self.usage, "/output_tokens"),
                reasoning: count(&self.usage, "/output_tokens_details/thinking_tokens"),
                raw: self.usage,
            },
            ignored: self.ignored,
        })
    }
}
