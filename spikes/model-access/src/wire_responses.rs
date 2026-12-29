//! OpenAI Responses (`/responses`). The events are the same over HTTP and WebSocket.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::convo::{Api, Origin, Reply, ToolCall, Usage};
use crate::wire::{
    Assemble, CallError, Request, Seen, Shown, Thinking, count, parse, stopped_early, text_of, view,
};

pub fn body(request: &Request) -> Value {
    // Not in `instructions`: from GPT-6.2 on those are placed after the input and never cached.
    let mut input = vec![json!({
        "type": "message",
        "role": "developer",
        "content": [{"type": "input_text", "text": request.system}],
    })];
    for seen in view(request.items, Api::Responses) {
        match seen {
            Seen::Prompt(text) => input.push(json!({
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": text}],
            })),
            Seen::Own(output) => input.extend(output.iter().cloned()),
            Seen::Foreign { text, calls } => {
                if !text.trim().is_empty() {
                    input.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": [{"type": "output_text", "text": text}],
                    }));
                }
                input.extend(calls.iter().map(|call| {
                    json!({
                        "type": "function_call",
                        "call_id": call.id,
                        "name": call.name,
                        "arguments": call.arguments,
                    })
                }));
            }
            Seen::Result { id, output, .. } => input.push(json!({
                "type": "function_call_output",
                "call_id": id,
                "output": output,
            })),
        }
    }

    let tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.parameters,
                "strict": false,
            })
        })
        .collect();
    let mut body = json!({
        "model": request.model,
        "tools": tools,
        "input": input,
        "max_output_tokens": request.max_output,
        "stream": true,
        // The conversation lives in Sepulkit. Without storage, reasoning comes back encrypted.
        "store": false,
        "include": ["reasoning.encrypted_content"],
        "prompt_cache_key": request.cache_key,
    });
    if let Thinking::Effort(effort) = request.thinking {
        body["reasoning"] = json!({"effort": effort, "summary": "auto"});
    }
    body
}

#[derive(Default)]
pub struct Assembler {
    output: BTreeMap<u64, Value>,
    stop: String,
    usage: Value,
    finished: bool,
    ignored: BTreeSet<String>,
}

impl Assemble for Assembler {
    fn event(&mut self, data: &str) -> Result<Shown, CallError> {
        let event = parse(data)?;
        match event["type"].as_str().unwrap_or_default() {
            "response.output_text.delta" => return Ok(Shown::Text(text_of(&event["delta"]))),
            "response.reasoning_summary_text.delta" => {
                return Ok(Shown::Thinking(text_of(&event["delta"])));
            }
            "response.output_item.done" => {
                let next = self.output.len() as u64;
                let index = event["output_index"].as_u64().unwrap_or(next);
                let mut item = event["item"].clone();
                // To verify: these refer to stored items, and nothing is stored.
                if let Some(item) = item.as_object_mut() {
                    item.remove("id");
                    item.remove("status");
                }
                self.output.insert(index, item);
            }
            "response.completed" | "response.incomplete" => {
                let response = &event["response"];
                self.usage = response["usage"].clone();
                self.stop = response["incomplete_details"]["reason"]
                    .as_str()
                    .or(response["status"].as_str())
                    .unwrap_or("completed")
                    .to_owned();
                self.finished = true;
            }
            "response.failed" => {
                return Err(CallError::Failed(event["response"]["error"].to_string()));
            }
            // On a WebSocket, a refused credential can also arrive as an event.
            "error" => {
                let reason = event.to_string();
                return Err(match event["status"].as_u64() {
                    Some(status) => CallError::from_status(status as u16, reason),
                    None => CallError::Failed(reason),
                });
            }
            "response.created"
            | "response.in_progress"
            | "response.output_item.added"
            | "response.content_part.added"
            | "response.content_part.done"
            | "response.output_text.done"
            | "response.reasoning_summary_part.added"
            | "response.reasoning_summary_part.done"
            | "response.reasoning_summary_text.done"
            | "response.function_call_arguments.delta"
            | "response.function_call_arguments.done" => {}
            other => {
                self.ignored.insert(other.to_owned());
            }
        }
        Ok(Shown::Nothing)
    }

    fn is_finished(&self) -> bool {
        self.finished
    }

    fn finish(self: Box<Self>, model: &str) -> Result<Reply, CallError> {
        if !self.finished {
            return Err(stopped_early());
        }
        let native: Vec<Value> = self.output.into_values().collect();
        let mut text = String::new();
        let mut tool_calls = Vec::new();
        for item in &native {
            match item["type"].as_str().unwrap_or_default() {
                "message" => {
                    for part in item["content"].as_array().into_iter().flatten() {
                        text.push_str(part["text"].as_str().unwrap_or_default());
                    }
                }
                "function_call" => tool_calls.push(ToolCall {
                    id: text_of(&item["call_id"]),
                    name: text_of(&item["name"]),
                    arguments: text_of(&item["arguments"]),
                }),
                _ => {}
            }
        }
        Ok(Reply {
            origin: Origin {
                model: model.to_owned(),
                api: Api::Responses,
            },
            text,
            tool_calls,
            native,
            stop: self.stop,
            usage: Usage {
                input: count(&self.usage, "/input_tokens"),
                cached: count(&self.usage, "/input_tokens_details/cached_tokens"),
                cache_written: count(&self.usage, "/input_tokens_details/cache_write_tokens"),
                output: count(&self.usage, "/output_tokens"),
                reasoning: count(&self.usage, "/output_tokens_details/reasoning_tokens"),
                raw: self.usage,
            },
            ignored: self.ignored,
        })
    }
}
