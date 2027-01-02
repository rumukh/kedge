//! A small server that stands for Anthropic and OpenRouter. It knows the keys that count, has lists of models like
//! theirs, and its models do what the script in the prompt says.

use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{Arc, Condvar, Mutex},
    thread,
    time::Duration,
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use sepulkit_tests::script::{Step, call, say};
use serde_json::{Value, json};

use crate::rig::PATIENCE;

// Made up, and as long as real ones.
pub const KEY: &str = "sk-ant-api03-q7Zr_0mXw4TbN9cLhV2sYdKe8uJfGa1PoRi5-EnBtQxWzCk3MvHy6DlUgIjSAA";
pub const NEXT_KEY: &str =
    "sk-ant-api03-Lw8Kp_2nRt5VxCz7BmQj4HgFd9SaYe3UiOo6-TyNrMkEbWqDlXhGv1JcZuPfIsAA";
pub const ROUTER_KEY: &str = "sk-or-v1-5f0d93c1a7e24b86d8f31c09e5b7a2466cd1f08e3a9b7452";

/// What somebody has asked.
#[derive(Clone, Debug)]
pub struct Asked {
    /// `GET /v1/models`
    pub what: String,
    /// What came in the header for it, without "Bearer ".
    pub key: Option<String>,
    /// Everything except for the key: the other headers and the body.
    pub rest: String,
}

#[derive(Default)]
struct State {
    keys: BTreeSet<String>,
    /// These are for a whole organization.
    of_organization: BTreeSet<String>,
    /// With these, somebody only gets the first model of Anthropic.
    limited: BTreeSet<String>,
    asked: Vec<Asked>,
    /// As long as this is there, nobody gets an answer.
    is_silent: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

pub struct Companies {
    pub address: String,
    shared: Arc<Shared>,
}

/// So many models OpenRouter has beside the ones that the tests name.
pub const OTHERS: usize = 30;

impl Companies {
    /// Each of these keys counts for both.
    pub fn new(keys: &[&str]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let shared = Arc::<Shared>::default();
        shared.state.lock().unwrap().keys = keys.iter().map(ToString::to_string).collect();
        let theirs = shared.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let shared = theirs.clone();
                // A client may go in the middle of an answer.
                thread::spawn(move || serve(stream.ok()?, &shared));
            }
        });
        Self { address, shared }
    }

    pub fn refuse(&self, key: &str) {
        self.shared.state.lock().unwrap().keys.remove(key);
    }

    /// From now on, each request with this key would have to name a workspace.
    pub fn ask_for_workspace(&self, key: &str) {
        let mut state = self.shared.state.lock().unwrap();
        state.of_organization.insert(key.into());
    }

    pub fn limit(&self, key: &str) {
        self.shared.state.lock().unwrap().limited.insert(key.into());
    }

    /// From now on, nobody gets an answer, or everybody again.
    pub fn be_silent(&self, is_silent: bool) {
        self.shared.state.lock().unwrap().is_silent = is_silent;
        self.shared.changed.notify_all();
    }

    pub fn asked(&self) -> Vec<Asked> {
        self.shared.state.lock().unwrap().asked.clone()
    }
}

fn serve(stream: TcpStream, shared: &Shared) -> Option<()> {
    let mut stream = BufReader::new(stream);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        if stream.read_line(&mut head).ok()? == 0 {
            return None;
        }
    }
    let header = |name: &str| {
        let lines = head.lines().filter_map(|line| line.split_once(": "));
        let mut lines = lines.filter(|(it, _)| it.eq_ignore_ascii_case(name));
        lines.next().map(|(_, value)| value.to_owned())
    };
    let length = header("content-length").map_or(0, |it| it.parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).ok()?;
    let body = String::from_utf8(body).unwrap();
    let key = header("authorization").map(|it| it.replace("Bearer ", ""));
    let what = head.split(" HTTP").next().unwrap_or_default().to_owned();
    let others = head
        .lines()
        .filter(|it| !it.to_lowercase().starts_with("authorization"));
    let rest = others.chain([&*body]).collect::<Vec<_>>().join("\n");
    let mut stream = stream.into_inner();

    let mut state = shared.state.lock().unwrap();
    state.asked.push(Asked {
        what: what.clone(),
        key: key.clone(),
        rest,
    });
    let waiting = shared
        .changed
        .wait_timeout_while(state, PATIENCE, |it| it.is_silent);
    let (state, _) = waiting.unwrap();
    let is_in = |keys: &BTreeSet<String>| key.as_ref().is_some_and(|key| keys.contains(key));
    let is_right = is_in(&state.keys);
    let (of_organization, limited) = (is_in(&state.of_organization), is_in(&state.limited));
    drop(state);

    let is_public = what == "GET /api/v1/models?q=claude";
    if !is_right && !is_public {
        let refusal = json!({
            "type": "error",
            "error": { "type": "authentication_error", "code": 401, "message": "Invalid bearer token" },
        });
        return answer(&mut stream, "401 Unauthorized", &refusal.to_string());
    }
    if of_organization {
        let refusal = json!({
            "type": "error",
            "error": { "type": "invalid_request_error", "message": NO_WORKSPACE },
        });
        return answer(&mut stream, "400 Bad Request", &refusal.to_string());
    }
    let answer = |stream: &mut TcpStream, body: Value| answer(stream, "200 OK", &body.to_string());
    match &*what {
        "GET /v1/models?limit=1000" => {
            let mut all = claudes();
            if limited {
                all.truncate(1);
            }
            answer(&mut stream, json!({ "data": all }))
        }
        "GET /api/v1/models?q=claude" => {
            let claudes = offers().into_iter().filter(is_claude);
            answer(&mut stream, json!({ "data": claudes.collect::<Vec<_>>() }))
        }
        "GET /api/v1/models/user" => answer(&mut stream, json!({ "data": offers() })),
        "POST /v1/messages" | "POST /api/v1/messages" | "POST /api/v1/responses" => {
            let request: Value = serde_json::from_str(&body).unwrap();
            let (step, count) = next_step(&request);
            thread::sleep(Duration::from_millis(step.pause));
            let events = match what.ends_with("messages") {
                true => of_claude(&step, count),
                false => of_others(&step, count),
            };
            let events = events.iter().map(|event| format!("data: {event}\n\n"));
            write(
                &mut stream,
                "200 OK",
                "text/event-stream",
                &events.collect::<String>(),
            )
        }
        other => panic!("nobody asks for that: {other}"),
    }
}

/// From their documentation.
const NO_WORKSPACE: &str = "This API key is not scoped to a workspace, so this request must include the \
                            anthropic-workspace-id header with the ID of the workspace to use. Add the header, or use \
                            an API key that is scoped to a workspace.";

fn answer(stream: &mut TcpStream, status: &str, body: &str) -> Option<()> {
    write(stream, status, "application/json", body)
}

fn write(stream: &mut TcpStream, status: &str, kind: &str, body: &str) -> Option<()> {
    let head = format!("HTTP/1.1 {status}\r\ncontent-type: {kind}\r\nconnection: close\r\n\r\n");
    stream.write_all((head + body).as_bytes()).ok()
}

/// Anthropic's list has no prices.
fn claudes() -> Vec<Value> {
    let model = |id: &str, name: &str| {
        let is_there = json!({ "supported": true });
        json!({
            "type": "model",
            "id": id,
            "display_name": name,
            "lifecycle": "active",
            "max_input_tokens": 400_000,
            "max_tokens": 64_000,
            "capabilities": {
                "effort": { "supported": true, "low": is_there, "medium": is_there, "high": is_there },
                "image_input": is_there,
                "thinking": { "supported": true, "types": { "adaptive": is_there } },
            },
        })
    };
    vec![
        model("claude-haiku-5-5", "Claude Haiku 5.5"),
        model("claude-opus-5-6", "Claude Opus 5.6"),
    ]
}

fn is_claude(offer: &Value) -> bool {
    offer["id"].as_str().unwrap().starts_with("anthropic/")
}

/// OpenRouter's list. Each model costs a thousandth of a cent more than the one before.
fn offers() -> Vec<Value> {
    let named = [
        ("anthropic/claude-haiku-5.5", "Anthropic: Claude Haiku 5.5"),
        ("anthropic/claude-opus-5.6", "Anthropic: Claude Opus 5.6"),
        ("qwen/qwen4-coder", "Qwen: Qwen4 Coder"),
        ("qwen/qwen4-max", "Qwen: Qwen4 Max"),
        ("openai/gpt-6-luna", "OpenAI: GPT-6 Luna"),
    ];
    let named = named.map(|(id, name)| (id.to_owned(), name.to_owned()));
    let others = (1..=OTHERS).map(|it| (format!("maker/model-{it}"), format!("Maker: Model {it}")));
    let all = named.into_iter().chain(others).zip(1..);
    let all = all.map(|((id, name), number)| {
        let price = f64::from(number) / 1e7;
        json!({
            "id": id,
            "name": name,
            "context_length": 400_000,
            "architecture": { "input_modalities": ["text"], "output_modalities": ["text"] },
            "pricing": {
                "prompt": price.to_string(),
                "completion": (price * 5.0).to_string(),
                "input_cache_read": (price / 10.0).to_string(),
                "input_cache_write": price.to_string(),
                "input_cache_write_1h": (price * 2.0).to_string(),
            },
            "top_provider": { "context_length": 400_000, "max_completion_tokens": 64_000 },
            "supported_parameters": ["tools", "tool_choice"],
            "endpoints": ["/api/v1/messages", "/api/v1/responses"],
        })
    });
    all.collect()
}

/// What matters here of a conversation.
enum Said {
    Prompt(String),
    Reply,
    Result(String),
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().filter_map(|it| it["text"].as_str()).collect(),
        _ => String::new(),
    }
}

/// The same for both protocols.
fn conversation(request: &Value) -> Vec<Said> {
    let mut all = Vec::new();
    let items = request["messages"]
        .as_array()
        .or(request["input"].as_array());
    for item in items.unwrap() {
        match (item["role"].as_str(), item["type"].as_str()) {
            (Some("user"), _) => {
                let parts = item["content"].as_array().into_iter().flatten();
                let results = parts.filter(|it| it["type"] == "tool_result");
                let results = results.map(|it| Said::Result(text_of(&it["content"])));
                let results: Vec<_> = results.collect();
                match results.is_empty() {
                    true => all.push(Said::Prompt(text_of(&item["content"]))),
                    false => all.extend(results),
                }
            }
            (_, Some("function_call_output")) => all.push(Said::Result(text_of(&item["output"]))),
            (Some("assistant"), _) | (_, Some("function_call")) => {
                // A reply can have several items.
                if !matches!(all.last(), Some(Said::Reply)) {
                    all.push(Said::Reply);
                }
            }
            _ => {}
        }
    }
    all
}

/// What the model says now, and how many replies came before.
fn next_step(request: &Value) -> (Step, usize) {
    let all = conversation(request);
    let count = all.iter().filter(|it| matches!(it, Said::Reply)).count();
    let last = match all.last() {
        Some(Said::Result(text)) => text.clone(),
        _ => String::new(),
    };
    let scripts = all.iter().enumerate().rev().find_map(|(at, said)| {
        let Said::Prompt(text) = said else {
            return None;
        };
        // What comes out of a pipe has the line ends of its computer.
        let text = text.replace("\r\n", "\n");
        let (_, script) = text.split_once("```script\n")?;
        Some((at, script.split_once("\n```")?.0.to_owned()))
    });
    let mut step = match scripts {
        Some((at, script)) => {
            let steps: Vec<Step> = serde_json::from_str(&script).unwrap();
            let replies = all[at..].iter().filter(|it| matches!(it, Said::Reply));
            steps[replies.count()].clone()
        }
        // That's how somebody tries out whether it works.
        None if last.is_empty() => call("look", json!({})),
        None => say(&last),
    };
    if step.repeat_result {
        step.say = last;
    }
    (step, count)
}

fn of_claude(step: &Step, count: usize) -> Vec<Value> {
    let mut events =
        vec![json!({ "type": "message_start", "message": { "usage": { "input_tokens": 1 } } })];
    let mut block = |start: Value, delta: Value| {
        let index = events
            .iter()
            .filter(|it| it["type"] == "content_block_stop")
            .count();
        events
            .push(json!({ "type": "content_block_start", "index": index, "content_block": start }));
        events.push(json!({ "type": "content_block_delta", "index": index, "delta": delta }));
        events.push(json!({ "type": "content_block_stop", "index": index }));
    };
    if !step.say.is_empty() {
        block(
            json!({ "type": "text", "text": "" }),
            json!({ "type": "text_delta", "text": step.say }),
        );
    }
    for (index, call) in step.calls.iter().enumerate() {
        let id = format!("toolu_{count}_{index}");
        block(
            json!({ "type": "tool_use", "id": id, "name": call.tool, "input": {} }),
            json!({ "type": "input_json_delta", "partial_json": call.arguments.to_string() }),
        );
    }
    let reason = if step.calls.is_empty() {
        "end_turn"
    } else {
        "tool_use"
    };
    events.push(json!({
        "type": "message_delta",
        "delta": { "stop_reason": reason },
        "usage": {
            "input_tokens": 1_000,
            "cache_read_input_tokens": 10_000 * count,
            "cache_creation_input_tokens": 10_000,
            "output_tokens": 100,
        },
    }));
    events.push(json!({ "type": "message_stop" }));
    events
}

fn of_others(step: &Step, count: usize) -> Vec<Value> {
    let mut items = Vec::new();
    if !step.say.is_empty() {
        items.push(json!({
            "type": "message",
            "id": format!("msg_{count}"),
            "role": "assistant",
            "status": "completed",
            "content": [{ "type": "output_text", "text": step.say, "annotations": [] }],
        }));
    }
    items.extend(step.calls.iter().enumerate().map(|(index, call)| {
        json!({
            "type": "function_call",
            "id": format!("fc_{count}_{index}"),
            "call_id": format!("call_{count}_{index}"),
            "name": call.tool,
            "arguments": call.arguments.to_string(),
            "status": "completed",
        })
    }));
    let mut events =
        vec![json!({ "type": "response.created", "response": { "status": "in_progress" } })];
    for (index, item) in items.iter().enumerate() {
        for kind in ["added", "done"] {
            let kind = format!("response.output_item.{kind}");
            events.push(json!({ "type": kind, "output_index": index, "item": item }));
        }
    }
    let usage = json!({
        "input_tokens": 1_000,
        "input_tokens_details": { "cached_tokens": 500 },
        "output_tokens": 100,
        "cost": 0.0125,
    });
    events.push(json!({
        "type": "response.completed",
        "response": { "status": "completed", "usage": usage },
    }));
    events
}

/// Something that no key has apart from these.
fn parts_of(key: &str) -> Vec<String> {
    let encoded = BASE64_STANDARD.encode(key);
    let parts = [key, &encoded].map(|text| {
        let text = text.trim_end_matches('=').as_bytes().windows(16);
        text.map(|part| String::from_utf8(part.to_vec()).unwrap())
            .collect::<Vec<_>>()
    });
    parts.concat()
}

#[track_caller]
pub fn assert_has_no_key(what: &str, text: &str) {
    for key in [KEY, NEXT_KEY, ROUTER_KEY] {
        let found = parts_of(key).into_iter().find_map(|part| text.find(&part));
        if let Some(at) = found {
            let start = text.floor_char_boundary(at.saturating_sub(300));
            let before: String = text[start..at]
                .chars()
                .filter(|it| !it.is_control())
                .collect();
            panic!("{what} has a part of a key, behind this: {before}");
        }
    }
}

/// Every file in there, except for the one that's made for keys.
#[track_caller]
pub fn assert_no_file_has_a_key(folder: &Path) {
    let mut open = vec![folder.to_owned()];
    let mut count = 0;
    while let Some(path) = open.pop() {
        if path.is_dir() {
            open.extend(fs::read_dir(path).unwrap().map(|it| it.unwrap().path()));
        } else if !path.ends_with("source-keys.json") {
            // Somebody may have it only for themselves, or it's gone by now.
            let Ok(content) = fs::read(&path) else {
                continue;
            };
            assert_has_no_key(
                &path.display().to_string(),
                &String::from_utf8_lossy(&content),
            );
            count += 1;
        }
    }
    assert!(count > 3, "only {count} files");
}
