//! Random conversations with servers that only find in their cache what their documentation
//! promises. A mistake here makes nothing fail. It only costs the user a lot.
//!
//! Each conversation follows from its number alone. `SEPULKIT_RUNS` sets how many there are.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

use sepulkit_core::{
    message::{
        AssistantMessage, AssistantPart, Author, Message, NativeReply, Part, StopReason, ToolCall,
        ToolResult, UserMessage,
    },
    model::{Asked, Expected, ModelInfo, ModelRequest, THIS_SESSION},
};
use serde_json::{Value, json, value::to_raw_value};

use super::{Api, Files, Input, prepare};
use crate::access::{Endpoint, Model};

const EFFORTS: [&str; 4] = ["none", "low", "medium", "high"];
const DEFAULT: &str = "medium";

/// Part of every note about a new effort.
const NOTE: &str = "your effort to";

/// So far back do both servers look from the end of a request. Claude's does it from each mark.
const FAR: usize = 20;

#[test]
fn whatever_was_sent_before_is_found_in_the_cache() {
    let runs = std::env::var("SEPULKIT_RUNS").map_or(6, |runs| runs.parse().unwrap());
    for api in [Api::Messages, Api::Responses] {
        for seed in 1..=runs {
            converse(api, seed);
        }
    }
}

/// One conversation of four models. One of them can't change its effort, and one is from another source,
/// although it has the same API. At any time, the user may choose another model or effort. Requests may
/// fail, or the user stops them before there's a reply.
fn converse(api: Api, seed: u64) {
    let mut dice = Dice::new(seed);
    let mut efforts = vec![None, Some("low"), Some("medium"), Some("high")];
    if api == Api::Responses {
        efforts.push(Some("none"));
    }
    let mut models = ["a", "b", "old", "other/a"].map(|id| model(api, id, &efforts));
    models[2].can_change_effort = false;
    models[3].origin = Some("other".into());
    let mut caches: HashMap<String, HashSet<u64>> = HashMap::new();
    let mut requests: HashMap<String, Vec<Known>> = HashMap::new();
    let mut talk = Talk::default();
    let (mut who, mut effort, mut has_reply) = (0, Some("low"), true);
    for step in 0..60 {
        // Often, the user has stopped the last request because of one of these.
        if dice.chance(if has_reply { 6 } else { 20 }) {
            who = dice.roll(models.len());
        }
        if dice.chance(if has_reply { 12 } else { 50 }) {
            effort = efforts[dice.roll(efforts.len())];
        }
        // Then the user may go on without saying anything.
        if has_reply || dice.chance(60) {
            talk.add_input(&mut dice);
        }
        let request = talk.ask(&models[who].info.id, effort);
        let sent = Sent::new(api, &models[who], &request);
        let place = format!("{api:?}, seed {seed}, step {step}");
        assert_eq!(
            sent.effort.as_deref().unwrap_or(DEFAULT),
            effort.unwrap_or(DEFAULT),
            "{place}"
        );

        // A thought that the model can't read would be refused, and one that's missing has to be paid again.
        let readable = talk.thoughts.iter();
        let readable = readable.filter(|(origin, _)| *origin == models[who].origin);
        let readable: Vec<_> = readable.map(|(_, thought)| thought.clone()).collect();
        assert_eq!(sent.thoughts, readable, "{place}");

        let before = requests.entry(request.model.clone()).or_default();
        let is_there = |known: &&Known| sent.prefixes.get(known.end) == Some(&known.prefix);
        let last = match models[who].can_change_effort {
            true => before.last(),
            // Only what had the same effort is of any use.
            false => before.iter().rev().find(|known| known.effort == effort),
        };
        // After a rest, everything since its start is read again.
        let was_resting = |last: &Known| last.effort == Some("none") && effort != last.effort;
        assert!(
            last.is_none_or(|last| is_there(&last) || was_resting(last)),
            "{place}: it has changed"
        );
        let cache = caches.entry(request.model.clone()).or_default();
        let looks = sent.looks.iter().copied();
        let found = looks
            .filter(|end| cache.contains(&sent.prefixes[*end]))
            .max();
        // Of those without a reply, only the last one is marked. Claude has no more marks.
        let fitting: Vec<_> = before.iter().filter(is_there).collect();
        let is_last = |known: &Known| fitting.last().is_some_and(|last| last.end == known.end);
        let known = fitting.iter().filter(|known| known.is_cached);
        // A rest that began with old messages leaves something useful, but nobody looks for that.
        let known = known.filter(|known| known.effort != Some("none") || !known.has_note);
        let known = known.filter(|known| known.has_reply || is_last(known));
        let known = known.map(|known| known.end).max();
        assert!(
            found >= known,
            "{place}: found {found:?} instead of {known:?}"
        );
        let is_cached = !dice.chance(6);
        has_reply = is_cached && !dice.chance(10);
        if is_cached {
            cache.extend(sent.marks.iter().map(|mark| sent.prefixes[*mark]));
        }
        before.push(Known {
            end: sent.end,
            prefix: sent.prefixes[sent.end],
            effort,
            has_note: sent.has_note,
            is_cached,
            has_reply,
        });
        if has_reply {
            talk.answer(&models[who], &mut dice);
        }
    }
}

pub(super) struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }

    pub fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % sides
    }

    pub fn chance(&mut self, percent: usize) -> bool {
        self.roll(100) < percent
    }
}

/// An earlier request.
struct Known {
    /// See [`Sent::end`], and everything up to there.
    end: usize,
    prefix: u64,
    effort: Option<&'static str>,
    /// See [`Sent::has_note`].
    has_note: bool,
    /// Whether it got as far as the server's cache.
    is_cached: bool,
    has_reply: bool,
}

/// What the agent loop knows of a conversation.
#[derive(Default)]
struct Talk {
    history: Vec<Arc<Message>>,
    asked: Vec<Asked>,
    /// How many messages there were with the last request and its reply.
    known: usize,
    calls: usize,
    open: Vec<String>,
    /// All of them in their order, and where they're from.
    thoughts: Vec<(Option<String>, String)>,
}

impl Talk {
    /// Results for all open calls, or a prompt. Sometimes there's a note, too.
    fn add_input(&mut self, dice: &mut Dice) {
        let has_calls = !self.open.is_empty();
        for call_id in self.open.drain(..) {
            self.history.push(Arc::new(Message::ToolResult(ToolResult {
                parts: vec![Part::Text(format!("result of {call_id}"))],
                call_id,
                is_error: false,
                execution: None,
            })));
        }
        let mut say = |author| {
            let text = format!("message {}", self.history.len());
            self.history.push(Arc::new(Message::User(UserMessage {
                author,
                parts: vec![Part::Text(text)],
            })));
        };
        // Extensions may have something to say about each call.
        let notes = match dice.roll(40) {
            0..=1 if has_calls => 25,
            2..=5 => 1,
            _ => 0,
        };
        for _ in 0..notes {
            say(Author::Sepulkit);
        }
        if !has_calls {
            say(Author::User);
        }
    }

    fn ask(&mut self, model: &str, effort: Option<&str>) -> ModelRequest {
        let asked = Asked {
            from: self.known,
            model: model.into(),
            effort: effort.map(str::to_owned),
        };
        let last = self.asked.last();
        if last.is_none_or(|last| last.model != asked.model || last.effort != asked.effort) {
            self.asked.push(asked.clone());
        }
        self.known = self.history.len();
        let has_changed = self.asked.len() > 1;
        ModelRequest {
            model: asked.model,
            effort: asked.effort,
            asked: if has_changed {
                self.asked.clone()
            } else {
                Vec::new()
            },
            system: format!("You are a test agent.\n{THIS_SESSION}\n- Folder: a\n").into(),
            tools: Arc::new([]),
            history: self.history.clone(),
            started_with: 0,
            cache_key: "a-session".into(),
            max_output_tokens: None,
            once: false,
            short_cache: false,
            expected: Expected::default(),
        }
    }

    /// Mostly with calls, sometimes with many at the same time. Before that, the model often thinks.
    fn answer(&mut self, model: &Model, dice: &mut Dice) {
        let count = match dice.roll(10) {
            0..=2 => 0,
            3 if dice.chance(50) => 25,
            _ => 1 + dice.roll(3),
        };
        let text = format!("reply {}", self.history.len());
        let is_claude = model.endpoint.api() == Api::Messages;
        let mut native = Vec::new();
        if dice.chance(70) {
            let thought = format!("thought {}", self.history.len());
            self.thoughts.push((model.origin.clone(), thought.clone()));
            native.push(match is_claude {
                true => json!({ "type": "thinking", "thinking": "", "signature": thought }),
                false => json!({ "type": "reasoning", "encrypted_content": thought }),
            });
        }
        native.push(match is_claude {
            true => json!({ "type": "text", "text": text }),
            false => json!({ "type": "message", "role": "assistant", "content": text }),
        });
        let mut parts = vec![AssistantPart::Text(text)];
        for _ in 0..count {
            self.calls += 1;
            let id = format!("call_{}", self.calls);
            self.open.push(id.clone());
            native.push(match is_claude {
                true => json!({ "type": "tool_use", "id": id, "name": "read", "input": {} }),
                false => json!({ "type": "function_call", "call_id": id, "name": "read" }),
            });
            parts.push(AssistantPart::ToolCall(ToolCall {
                id,
                name: "read".into(),
                arguments: "{}".into(),
            }));
        }
        self.history
            .push(Arc::new(Message::Assistant(AssistantMessage {
                model: model.info.id.clone(),
                parts,
                native: Some(NativeReply {
                    api: model.mark(),
                    body: to_raw_value(&native).unwrap().into(),
                }),
                stop: StopReason::EndTurn,
                usage: None,
            })));
        self.known = self.history.len();
    }
}

fn model(api: Api, id: &str, efforts: &[Option<&str>]) -> Model {
    Model {
        info: ModelInfo {
            id: id.into(),
            name: id.into(),
            vendor: "Test".into(),
            max_input_tokens: 100_000,
            max_output_tokens: 64_000,
            max_request_bytes: None,
            efforts: EFFORTS
                .into_iter()
                .filter(|effort| efforts.contains(&Some(effort)))
                .map(str::to_owned)
                .collect(),
            accepts_images: true,
            accepts_audio: false,
            price_step: None,
            cache_minutes: None,
            cache_minutes_from_start: Some(12 * 60),
            cache_renews: false,
            short_cache_minutes: None,
            new_effort_price: None,
            cache_prices: None,
            token_prices: None,
        },
        name_there: id.into(),
        origin: None,
        company: None,
        endpoint: Endpoint::new(api, "http://localhost", [], vec![]).unwrap(),
        system_role: "developer",
        adaptive_thinking: true,
        default_effort: Some(DEFAULT.into()),
        can_change_effort: true,
        has_cache_options: api == Api::Responses,
        keeps_thoughts: true,
        input_price: None,
        output_price: None,
        short_cache_price: None,
    }
}

/// What a server sees of a request.
struct Sent {
    /// For each piece, a hash of everything up to there. The first one stands for everything
    /// before the conversation.
    prefixes: Vec<u64>,
    /// The pieces up to which the server puts everything into its cache.
    marks: Vec<usize>,
    /// The last one of them that stays.
    end: usize,
    /// Whether there's a note about the effort behind it. That's only there as long as nothing else
    /// follows.
    has_note: bool,
    /// Up to which pieces it looks for something in its cache.
    looks: Vec<usize>,
    /// The one that counts in the end.
    effort: Option<String>,
    thoughts: Vec<String>,
}

impl Sent {
    fn new(api: Api, model: &Model, request: &ModelRequest) -> Self {
        let prepared = prepare(&Input {
            model,
            request,
            files: &Files::default(),
            strict: false,
            plain: false,
            cant_drop: false,
        });
        let body: Value = serde_json::from_slice(&prepared.unwrap().body).unwrap();
        let mut sent = Self {
            prefixes: vec![0],
            marks: Vec::new(),
            end: 0,
            has_note: false,
            looks: Vec::new(),
            effort: None,
            thoughts: Vec::new(),
        };
        match api {
            Api::Messages => sent.read_claude(&body),
            _ => sent.read_gpt(&body),
        }
        sent
    }

    fn read_claude(&mut self, body: &Value) {
        self.new_effort(&body["output_config"], &Value::Null);
        let (mut has_input, mut last) = (false, Value::Null);
        for message in body["messages"].as_array().unwrap() {
            if message["role"] == "system" {
                assert!(has_input, "it wouldn't count before the next prompt");
                self.new_effort(&message["output_config"], &last);
            }
            has_input = false;
            for block in message["content"].as_array().unwrap() {
                let mut block = block.clone();
                let mark = block.as_object_mut().unwrap().remove("cache_control");
                self.add(&block);
                self.marks.extend(mark.map(|_| self.prefixes.len() - 1));
                has_input |= message["role"] == "user" && block["type"] != "tool_result";
                last = block;
            }
        }
        // One more is for the system prompt.
        assert!(self.marks.len() <= 3);
        self.end = *self.marks.last().unwrap();
        for mark in &self.marks {
            self.looks.extend(mark.saturating_sub(FAR - 1)..=*mark);
        }
    }

    fn read_gpt(&mut self, body: &Value) {
        self.new_effort(&body["reasoning"], &Value::Null);
        let items = body["input"].as_array().unwrap();
        let is_update = |item: &Value| item["type"] == "configuration_update";
        assert!(!is_update(items.last().unwrap()), "it wouldn't count yet");
        let mut ends = Vec::new();
        for (number, item) in items.iter().enumerate() {
            if is_update(item) {
                self.new_effort(&item["reasoning"], items.get(number + 1).unwrap());
                continue;
            }
            let mut item = item.clone();
            let is_output = |item: &Value| item["type"] == "function_call_output";
            let parts = if is_output(&item) {
                "output"
            } else {
                "content"
            };
            let mut has_mark = false;
            if let Some(Value::Array(parts)) = item.get_mut(parts) {
                for part in parts {
                    let part = part.as_object_mut().unwrap();
                    has_mark |= part.remove("prompt_cache_breakpoint").is_some();
                }
            }
            // For the model, a list with only a text is the same as the text.
            if let [text] = item["output"].as_array().map_or(&[][..], Vec::as_slice) {
                item["output"] = text["text"].clone();
            }
            self.add(&item);
            let piece = self.prefixes.len() - 1;
            self.marks.extend(has_mark.then_some(piece));
            // Results of parallel calls count as one.
            let is_last_output = is_output(&item) && !items.get(number + 1).is_some_and(is_output);
            if item["role"] == "user" || is_last_output {
                ends.push(piece);
            }
        }
        self.looks.extend(&self.marks);
        self.looks.extend(ends.iter().rev().take(FAR + 1));
        let last = items.last().unwrap().to_string();
        self.has_note = last.contains(NOTE);
        self.end = match self.has_note {
            true => *self.marks.last().unwrap(),
            false => *ends.last().unwrap(),
        };
        self.marks.extend(ends.last());
        // With more, the server might not keep the last one.
        assert!(self.marks.len() <= 4);
    }

    /// `next_to_it` may be a note about it.
    fn new_effort(&mut self, effort: &Value, next_to_it: &Value) {
        let level = |effort: &Option<String>| {
            let effort = effort.as_deref().unwrap_or(DEFAULT);
            EFFORTS.iter().position(|other| *other == effort)
        };
        let before = level(&self.effort);
        self.effort = effort["effort"].as_str().map(str::to_owned);
        self.add(&json!({ "effort": self.effort }));
        let note = next_to_it.to_string();
        if note.contains(NOTE) {
            let change = match level(&self.effort).cmp(&before) {
                Ordering::Greater => "raised",
                Ordering::Less => "lowered",
                Ordering::Equal => "set",
            };
            assert!(note.contains(&format!("has {change} {NOTE}")), "{note}");
        }
    }

    fn add(&mut self, piece: &Value) {
        let thought = piece.get("signature").or(piece.get("encrypted_content"));
        self.thoughts
            .extend(thought.and_then(Value::as_str).map(str::to_owned));
        let mut prefix = DefaultHasher::new();
        self.prefixes.last().hash(&mut prefix);
        piece.to_string().hash(&mut prefix);
        self.prefixes.push(prefix.finish());
    }
}
