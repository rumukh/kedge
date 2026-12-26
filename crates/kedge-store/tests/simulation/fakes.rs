//! A model, its server and some tools. None of them is reliable.

use std::{sync::Arc, time::Duration};

use kedge_core::{
    agent::{Limits, ModelChoice, Setup, Work},
    blob::BlobId,
    message::{
        AssistantMessage, AssistantPart, Author, Message, NativeReply, Part, StopReason, ToolCall,
        Usage,
    },
    model::{ModelError, ModelErrorKind, ModelRequest, ReplyEvent},
    tool::{CallCheck, ToolOutcome, ToolSpec},
};
use serde_json::{json, value::RawValue};

/// SplitMix64. The same seed always gives the same run.
#[derive(Clone)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    pub fn below(&mut self, end: u64) -> u64 {
        self.next() % end.max(1)
    }

    pub fn percent(&mut self, chance: u64) -> bool {
        self.below(100) < chance
    }

    pub fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u64) as usize]
    }
}

pub fn model_choice(number: u64) -> ModelChoice {
    ModelChoice {
        model: format!("model-{number}"),
        effort: (number % 2 == 1).then(|| "high".into()),
        max_input_tokens: 0,
        accepts_images: true,
    }
}

/// What a version of Kedge brings along.
pub fn setup(version: u64, tools: u64, limits: Limits) -> Setup {
    let tool = |name: &str| ToolSpec {
        name: name.into(),
        description: format!("{name}, as of version {tools}"),
        parameters: json!({"type": "object", "properties": {"n": {"type": "integer"}}}),
    };
    Setup {
        system: format!("You are Kedge, version {version}.").into(),
        tools: Arc::from([tool("shell"), tool("read"), tool("edit")]),
        limits,
    }
}

pub struct Model {
    pub rng: Rng,
    /// More tokens than this are too many for the server.
    pub limit: u64,
    /// The server counts differently than we do.
    pub bytes_for_ten_tokens: u64,
    /// How many of its replies hit the output limit, in percent.
    pub cut_off: u64,
    /// Fewer calls and no trouble, so that everything comes to an end.
    pub calm: bool,
    calls: u64,
    last_call: Option<(String, String)>,
}

/// Pieces and the time before each of them, in milliseconds.
pub struct Stream {
    pub pieces: Vec<(u64, ReplyEvent)>,
    pub failure: Option<(u64, ModelError)>,
}

impl Model {
    pub fn new(mut rng: Rng, limit: u64) -> Self {
        Self {
            limit,
            bytes_for_ten_tokens: rng.pick(&[12, 30, 30, 50]),
            cut_off: rng.pick(&[4, 4, 4, 4, 60]),
            rng,
            calm: false,
            calls: 0,
            last_call: None,
        }
    }

    pub fn answer(&mut self, request: &ModelRequest) -> Stream {
        let size = size(request) * 10 / self.bytes_for_ten_tokens;
        if size > self.limit {
            return self.fail(ModelErrorKind::InputTooLong, 0, None);
        }
        if !self.calm && self.rng.percent(18) {
            let kind = self.rng.pick(&[
                ModelErrorKind::RateLimited,
                ModelErrorKind::RateLimited,
                ModelErrorKind::Unavailable,
                ModelErrorKind::Connection,
                ModelErrorKind::Connection,
                ModelErrorKind::SignInNeeded,
                ModelErrorKind::Rejected,
                ModelErrorKind::Protocol,
            ]);
            let retry_after = self.rng.percent(30).then(|| 1 + self.rng.below(90));
            let pieces = self.rng.below(5);
            return self.fail(kind, pieces, retry_after);
        }
        if is_summary(request) {
            return self.summary(size);
        }
        self.reply(size, request)
    }

    fn fail(&mut self, kind: ModelErrorKind, pieces: u64, retry_after: Option<u64>) -> Stream {
        let pieces = (0..pieces).map(|_| {
            let event = match self.rng.below(4) {
                0 => ReplyEvent::Thinking("hm ".into()),
                1 => ReplyEvent::ToolCallStarted {
                    id: "call_0".into(),
                    name: "shell".into(),
                },
                _ => ReplyEvent::Text("la ".into()),
            };
            (self.rng.below(50), event)
        });
        let pieces = pieces.collect();
        let error = ModelError {
            kind,
            message: format!("{kind:?}"),
            retry_after: retry_after.map(Duration::from_secs),
        };
        Stream {
            pieces,
            failure: Some((self.rng.below(2_000), error)),
        }
    }

    fn summary(&mut self, size: u64) -> Stream {
        let parts = match self.rng.below(10) {
            0 => Vec::new(),
            1 => vec![self.call()],
            _ => vec![AssistantPart::Text("In short: it works.".into())],
        };
        self.stream(parts, StopReason::EndTurn, size)
    }

    fn reply(&mut self, size: u64, request: &ModelRequest) -> Stream {
        let calls = match self.rng.below(100) {
            _ if self.calm && self.rng.percent(80) => 0,
            0..25 => 0,
            25..75 => 1,
            75..85 => 2,
            _ => 3 + self.rng.below(6),
        };
        let mut parts = Vec::new();
        for _ in 0..self.rng.below(3) {
            let length = self.rng.pick(&[3, 40, 40, 40, 1_500]);
            let text: String = (0..length)
                .map(|_| self.rng.pick(&['a', 'é', ' ']))
                .collect();
            parts.push(match self.rng.below(3) {
                0 => AssistantPart::Thinking(text),
                _ => AssistantPart::Text(text),
            });
        }
        // What it does because of this prompt. The checks look for these words.
        if self.rng.percent(30) {
            let steps = request.history.len();
            parts.push(AssistantPart::Text(format!("After {steps} messages.")));
        }
        for _ in 0..calls {
            parts.push(self.call());
        }
        let is_cut_off = !self.calm && self.rng.percent(self.cut_off);
        let stop = match self.rng.below(100) {
            _ if is_cut_off => StopReason::OutputLimit,
            0..2 if !self.calm => StopReason::Refusal,
            2..4 => StopReason::Other("pause".into()),
            _ if calls > 0 => StopReason::ToolCalls,
            _ => StopReason::EndTurn,
        };
        self.stream(parts, stop, size)
    }

    /// The arguments say what the tool is going to do.
    fn call(&mut self) -> AssistantPart {
        self.calls += 1;
        let repeats = self.rng.percent(35);
        if let (true, Some((name, arguments))) = (repeats, &self.last_call) {
            return tool_call(name, arguments);
        }
        let name = match self.rng.below(100) {
            0..3 => "fly",
            3..50 => "read",
            50..80 => "shell",
            _ => "edit",
        };
        let trouble = !self.calm;
        let arguments = json!({
            "n": self.calls,
            "ms": self.rng.pick(&[0, 5, 50, 500, 3_000]),
            "size": self.rng.pick(&[0, 10, 100, 900, 3_000, 9_000]),
            "read": name == "read" || self.rng.percent(10),
            "fail": trouble && self.rng.percent(25),
            "bad": trouble && self.rng.percent(4),
            "ask": self.rng.percent(12),
            "image": self.rng.percent(5),
            "stubborn": trouble && self.rng.percent(10),
        });
        let mut arguments = arguments.to_string();
        if trouble && self.rng.percent(3) {
            arguments.truncate(arguments.len() / 2);
        }
        self.last_call = Some((name.into(), arguments.clone()));
        tool_call(name, &arguments)
    }

    fn stream(&mut self, parts: Vec<AssistantPart>, stop: StopReason, size: u64) -> Stream {
        let mut pieces = Vec::new();
        let as_it_is = self.rng.percent(90);
        // Some providers send nothing but the end, and some send something else first.
        let streams = self.rng.percent(90);
        for part in parts.iter().filter(|_| streams) {
            let mut push = |rng: &mut Rng, event| pieces.push((rng.below(30), event));
            match part {
                AssistantPart::Text(text) | AssistantPart::Thinking(text) => {
                    let is_text = matches!(part, AssistantPart::Text(_));
                    for chunk in chunks(text, &mut self.rng) {
                        let chunk = if as_it_is {
                            chunk
                        } else {
                            chunk.to_uppercase()
                        };
                        let event = match is_text {
                            true => ReplyEvent::Text(chunk),
                            false => ReplyEvent::Thinking(chunk),
                        };
                        push(&mut self.rng, event);
                    }
                }
                AssistantPart::ToolCall(call) => {
                    let (id, name) = (call.id.clone(), call.name.clone());
                    push(&mut self.rng, ReplyEvent::ToolCallStarted { id, name });
                    for json in chunks(&call.arguments, &mut self.rng) {
                        let id = call.id.clone();
                        push(&mut self.rng, ReplyEvent::ToolCallArguments { id, json });
                    }
                }
            }
        }
        let native = self.rng.percent(70).then(|| {
            // Odd on purpose. It has to come back exactly like this.
            let body = format!(
                r#"[ {{"b":1.0,"a":"\u00e9","n":{}}}, "{}"]"#,
                self.rng.below(1_000),
                "z".repeat(self.rng.below(300) as usize)
            );
            NativeReply {
                api: "fake".into(),
                body: Arc::from(RawValue::from_string(body).unwrap()),
            }
        });
        let usage = self.rng.percent(85).then(|| Usage {
            input: size,
            cache_read: size / 2,
            output: parts.iter().map(part_size).sum::<u64>() * 10 / self.bytes_for_ten_tokens,
            ..Usage::default()
        });
        let reply = AssistantMessage {
            model: "fake".into(),
            parts,
            native,
            stop,
            usage,
        };
        let finished = ReplyEvent::Finished(Box::new(reply));
        pieces.push((self.rng.below(100), finished));
        Stream {
            pieces,
            failure: None,
        }
    }
}

fn tool_call(name: &str, arguments: &str) -> AssistantPart {
    AssistantPart::ToolCall(ToolCall {
        id: "call_0".into(),
        name: name.into(),
        arguments: arguments.into(),
    })
}

fn chunks(text: &str, rng: &mut Rng) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let size = 1 + rng.below(1 + chars.len() as u64 / 2) as usize;
    chars.chunks(size).map(|it| it.iter().collect()).collect()
}

fn part_size(part: &AssistantPart) -> u64 {
    let bytes = match part {
        AssistantPart::Text(text) | AssistantPart::Thinking(text) => text.len(),
        AssistantPart::ToolCall(call) => call.arguments.len(),
    };
    bytes as u64
}

/// In bytes.
fn size(request: &ModelRequest) -> u64 {
    let parts = |parts: &[Part]| -> u64 {
        let sizes = parts.iter().map(|part| match part {
            Part::Text(text) => text.len() as u64,
            Part::Image { .. } => 3_000,
        });
        sizes.sum()
    };
    let history = request.history.iter().map(|message| match &**message {
        Message::User(message) => parts(&message.parts),
        Message::ToolResult(result) => parts(&result.parts),
        Message::Assistant(reply) => reply.parts.iter().map(part_size).sum(),
    });
    history.sum::<u64>() + 300
}

pub fn is_summary(request: &ModelRequest) -> bool {
    let last = request.history.last().map(|message| &**message);
    matches!(last, Some(Message::User(note))
        if note.author == Author::Kedge
            && matches!(&note.parts[..], [Part::Text(text)] if text.contains("Write a summary")))
}

pub fn flag(work: &Work, name: &str) -> bool {
    work.arguments[name] == true
}

pub fn check(work: &Work) -> Result<CallCheck, String> {
    if flag(work, "bad") {
        return Err("That can't work.".into());
    }
    Ok(CallCheck {
        title: format!("{} number {}", work.tool, work.arguments["n"]),
        read_only: flag(work, "read"),
        needs_approval: flag(work, "ask").then(|| "It's dangerous.".into()),
    })
}

/// Every outcome has its own words, so that the checks can find it again.
pub fn outcome(work: &Work, is_partial: bool) -> ToolOutcome {
    let size = work.arguments["size"].as_u64().unwrap_or(0) as usize;
    let mut parts = vec![Part::Text(format!(
        "{} {}{}",
        words_of(work),
        if is_partial { "only half of it " } else { "" },
        "x".repeat(size)
    ))];
    if flag(work, "image") {
        parts.push(Part::Image {
            blob: BlobId("ab".repeat(32)),
            media_type: "image/png".into(),
        });
    }
    let count = match &work.state {
        Some(state) => state["count"].as_u64().unwrap() + 1,
        None => 1,
    };
    ToolOutcome {
        parts,
        is_error: flag(work, "fail"),
        details: json!({"exit_code": 0, "diff": "d".repeat(size / 4)}),
        state: (!flag(work, "read")).then(|| json!({ "count": count })),
    }
}

pub fn words_of(work: &Work) -> String {
    format!("outcome-of-{}", work.call)
}

pub type Pending = Work;
