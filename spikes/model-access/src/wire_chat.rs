//! OpenAI Chat Completions (`/chat/completions`).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::convo::{Api, Origin, Reply, ToolCall, Usage};
use crate::wire::{
    Assemble, CallError, Request, Seen, Shown, Thinking, append, count, parse, stopped_early,
    text_of, view,
};

pub fn body(request: &Request) -> Value {
    let mut messages = vec![json!({"role": "system", "content": request.system})];
    for seen in view(request.items, Api::ChatCompletions) {
        match seen {
            Seen::Prompt(text) => messages.push(json!({"role": "user", "content": text})),
            Seen::Own(message) => messages.extend(message.iter().cloned()),
            Seen::Foreign { text, calls } => {
                if text.is_empty() && calls.is_empty() {
                    continue;
                }
                let mut message = json!({"role": "assistant", "content": text});
                if !calls.is_empty() {
                    let calls = calls.iter().map(|call| {
                        json!({
                            "id": call.id,
                            "type": "function",
                            "function": {"name": call.name, "arguments": call.arguments},
                        })
                    });
                    message["tool_calls"] = calls.collect();
                }
                messages.push(message);
            }
            Seen::Result { id, output, .. } => messages.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "content": output,
            })),
        }
    }

    let tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                },
            })
        })
        .collect();
    let mut body = json!({
        "model": request.model,
        "messages": messages,
        "tools": tools,
        "max_tokens": request.max_output,
        "stream": true,
        "stream_options": {"include_usage": true},
    });
    if let Thinking::Effort(effort) = request.thinking {
        body["reasoning_effort"] = effort.as_str().into();
    }
    body
}

#[derive(Default)]
pub struct Assembler {
    /// Text fields of the message, including ones that only this server uses.
    fields: Map<String, Value>,
    calls: BTreeMap<u64, Value>,
    stop: String,
    usage: Value,
    finished: bool,
    ignored: BTreeSet<String>,
}

impl Assembler {
    fn field(&mut self, name: &str, value: &Value) -> Shown {
        let Value::String(piece) = value else {
            self.ignored.insert(format!("delta.{name}"));
            self.fields.insert(name.to_owned(), value.clone());
            return Shown::Nothing;
        };
        if let Some(Value::String(text)) = self.fields.get_mut(name) {
            text.push_str(piece);
        } else {
            self.fields.insert(name.to_owned(), value.clone());
        }
        match name {
            "content" => Shown::Text(piece.clone()),
            "reasoning_text" => Shown::Thinking(piece.clone()),
            "reasoning_opaque" => Shown::Nothing,
            _ => {
                self.ignored.insert(format!("delta.{name}"));
                Shown::Nothing
            }
        }
    }

    fn call_piece(&mut self, piece: &Value) {
        let next = self.calls.len() as u64;
        let call = self
            .calls
            .entry(piece["index"].as_u64().unwrap_or(next))
            .or_insert_with(
                || json!({"type": "function", "function": {"name": "", "arguments": ""}}),
            );
        for (name, value) in piece.as_object().into_iter().flatten() {
            match name.as_str() {
                "index" => {}
                "function" => {
                    if let Some(name) = value["name"].as_str().filter(|name| !name.is_empty()) {
                        call["function"]["name"] = name.into();
                    }
                    if let Some(piece) = value["arguments"].as_str() {
                        append(&mut call["function"], "arguments", piece);
                    }
                }
                _ if value.is_null() || value == "" => {}
                // The ID, and fields such as a signature that has to go back with the call.
                name => call[name] = value.clone(),
            }
        }
    }
}

impl Assemble for Assembler {
    fn event(&mut self, data: &str) -> Result<Shown, CallError> {
        if data == "[DONE]" {
            self.finished = true;
            return Ok(Shown::Nothing);
        }
        let chunk = parse(data)?;
        if let Some(error) = chunk.get("error") {
            return Err(CallError::Failed(error.to_string()));
        }
        if chunk["usage"].is_object() {
            self.usage = chunk["usage"].clone();
        }
        let mut shown = Shown::Nothing;
        for choice in chunk["choices"].as_array().into_iter().flatten() {
            if let Some(reason) = choice["finish_reason"].as_str() {
                self.stop = reason.to_owned();
            }
            for (name, value) in choice["delta"].as_object().into_iter().flatten() {
                match name.as_str() {
                    "role" => {}
                    "tool_calls" => {
                        for piece in value.as_array().into_iter().flatten() {
                            self.call_piece(piece);
                        }
                    }
                    _ if value.is_null() => {}
                    name => match self.field(name, value) {
                        Shown::Nothing => {}
                        something => shown = something,
                    },
                }
            }
        }
        Ok(shown)
    }

    fn is_finished(&self) -> bool {
        self.finished
    }

    fn finish(mut self: Box<Self>, model: &str) -> Result<Reply, CallError> {
        if !self.finished {
            return Err(stopped_early());
        }
        let content = self.fields.remove("content").unwrap_or(Value::Null);
        let text = text_of(&content);
        let tool_calls: Vec<ToolCall> = self
            .calls
            .values()
            .map(|call| ToolCall {
                id: text_of(&call["id"]),
                name: text_of(&call["function"]["name"]),
                arguments: text_of(&call["function"]["arguments"]),
            })
            .collect();

        let mut message = json!({"role": "assistant", "content": content});
        for (name, value) in self.fields {
            message[name] = value;
        }
        if !self.calls.is_empty() {
            message["tool_calls"] = self.calls.into_values().collect();
        }
        Ok(Reply {
            origin: Origin {
                model: model.to_owned(),
                api: Api::ChatCompletions,
            },
            text,
            tool_calls,
            native: vec![message],
            stop: self.stop,
            usage: Usage {
                input: count(&self.usage, "/prompt_tokens"),
                cached: count(&self.usage, "/prompt_tokens_details/cached_tokens"),
                cache_written: 0,
                output: count(&self.usage, "/completion_tokens"),
                // Copilot puts this next to the other counters instead of inside the details.
                reasoning: count(&self.usage, "/reasoning_tokens"),
                raw: self.usage,
            },
            ignored: self.ignored,
        })
    }
}
