//! A model that does what the prompt says.
//!
//! A prompt can have a script, see [`prompt`]. Each step is one reply. The model finds out from
//! the history where it is, so it goes on correctly after the host was killed.
//!
//! It also understands the `[AHP-TEST]` blocks of AHP's official conformance suite.

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use sepulkit_core::{
    message::{
        AssistantMessage, AssistantPart, Author, Cost, Message, NativeReply, Part, StopReason,
        ToolCall, Usage,
    },
    model::{
        CachePrices, MakeWay, ModelError, ModelErrorKind, ModelInfo, ModelProvider, ModelRequest,
        PriceStep, ReplyEvent, ReplyStream,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{select, time::sleep};

use crate::{SIGN_IN_FIRST, is_signed_in, leaks::Leak};

/// One reply.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Step {
    pub think: String,
    pub say: String,
    pub calls: Vec<Call>,
    /// In how many pieces the text arrives. Zero means one.
    pub pieces: usize,
    /// Before each piece, in milliseconds.
    pub pause: u64,
    /// How often it fails before it works.
    pub fail: u32,
    pub error: Option<Failure>,
    /// It starts, but never comes to an end.
    pub hang: bool,
    /// Like most real ones, it can end early if it has to [make way](MakeWay). Whatever has begun by then
    /// is finished.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub makes_way: bool,
    /// Like a command with this name, it doesn't end before the test wants it. If it can make way, it
    /// stops in the middle of its text until then. With everything real, that's a file that it waits for.
    pub held: Option<String>,
    pub crash: bool,
    /// The model declines to go on.
    // Some tests depend on how long a script is.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub refuses: bool,
    /// Say what the last tool has returned.
    pub repeat_result: bool,
    /// Say what the system prompt is.
    pub repeat_system: bool,
    /// How long the conversation is by the server's count. Zero means a thousand, or see [`COUNTS`].
    pub tokens: u64,
    /// What it costs. Zero means a fiftieth of one.
    pub credits: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Call {
    pub tool: String,
    pub arguments: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Failure {
    Connection,
    Rejected(String),
    SignInNeeded,
}

pub fn say(text: &str) -> Step {
    Step {
        say: text.into(),
        ..Step::default()
    }
}

pub fn call(tool: &str, arguments: Value) -> Step {
    calls([(tool, arguments)])
}

pub fn calls<'a>(calls: impl IntoIterator<Item = (&'a str, Value)>) -> Step {
    let calls = calls.into_iter().map(|(tool, arguments)| Call {
        tool: tool.into(),
        arguments,
    });
    Step {
        calls: calls.collect(),
        ..Step::default()
    }
}

/// How many milliseconds it takes to say which models there are.
pub const DELAY: &str = "SEPULKIT_TEST_MODELS_AFTER";

/// With this file in the host's folder, asking which models there are crashes once.
pub const CRASH: &str = "crash-models";

/// With this one, there's only the first model.
pub const FEWER: &str = "fewer-models";

/// Nobody gets to know which models there are until this one is gone.
pub const LATE: &str = "late-models";

/// With this one, the servers forget a conversation after three minutes. So whoever wants to keep it
/// there has to ask again at once. What they only have to keep for a short time, they forget after one, so that
/// comes after half a minute.
pub const SHORT_CACHE: &str = "short-cache";

/// With this one, the model says how long a conversation really is.
pub const COUNTS: &str = "model-counts";

/// With this one, everybody knows what it costs to keep a conversation there. Only then, new users
/// are asked whether they want that.
pub const CACHE_PRICES: &str = "cache-prices";

/// With this variable, there's another source of models beside Copilot. It has the same ones, but they can't
/// hear, and it takes dollars.
pub const OTHER_SOURCE: &str = "SEPULKIT_TEST_OTHER_SOURCE";

/// What the IDs of its models start with, and its name.
pub const OTHER: (&str, &str) = ("other", "Another company");

/// With this variable, the user can add the companies that really exist. Its value is the address of a server that
/// stands for all of them.
pub const COMPANIES: &str = "SEPULKIT_TEST_COMPANIES";

/// As long as there's a file with this name, that source only says what's in there. If that's about a key, it
/// doesn't accept the user's.
pub const OTHER_FAILS: &str = "other-fails";

/// With [`OTHER_SOURCE`], whoever wants to know something from GitHub leaves a line in this one.
pub const ASKED_GITHUB: &str = "asked-github";

/// Somebody wants to know something from GitHub. `log` is in the same folder as [`ASKED_GITHUB`].
pub fn asks_github(log: &Path, what: &str) {
    if std::env::var_os(OTHER_SOURCE).is_none() {
        return;
    }
    let log = log.with_file_name(ASKED_GITHUB);
    let log = OpenOptions::new().create(true).append(true).open(log);
    let written = log.and_then(|mut log| log.write_all(format!("{what}\n").as_bytes()));
    written.expect("it can be written down");
}

const START: &str = "```script\n";
const END: &str = "\n```";

/// A prompt that makes the model reply with these steps.
pub fn prompt(title: &str, steps: &[Step]) -> String {
    format!("{title}\n{START}{}{END}", json!(steps))
}

pub struct ScriptedModel {
    /// Every request leaves a line here.
    log: PathBuf,
    count: Mutex<u64>,
    /// The host has made a mistake in how it talks to models.
    pub is_misunderstood: bool,
    pub leak: Option<Arc<Leak>>,
    /// Whether it's the [other source](OTHER_SOURCE).
    pub is_other: bool,
}

/// A line in the log of requests.
#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    /// In microseconds since 1970.
    pub at: u64,
    pub model: String,
    pub effort: Option<String>,
    /// The first line of the prompt.
    pub title: String,
    pub step: usize,
    /// How long the reply may be, in tokens.
    pub most: Option<u32>,
    /// Whether the server only has to keep it for a short time.
    pub short_cache: bool,
}

pub fn micros_now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_micros() as u64
}

impl ScriptedModel {
    pub fn new(log: PathBuf) -> Self {
        Self {
            log,
            count: Mutex::default(),
            is_misunderstood: false,
            leak: None,
            is_other: false,
        }
    }

    /// How often this step was asked for, also by earlier hosts.
    fn requests(&self, title: &str, step: usize) -> u32 {
        let log = fs::read_to_string(&self.log).unwrap_or_default();
        let requests = log.lines().map(serde_json::from_str::<Request>);
        let same = requests.filter(|request| {
            let request = request.as_ref().expect("it's our own log");
            request.title == title && request.step == step
        });
        same.count() as u32
    }

    /// Roughly how many tokens a real model would count.
    fn count(&self, history: &[Arc<Message>]) -> u64 {
        if !self.log.with_file_name(COUNTS).exists() {
            return 1_000;
        }
        let bytes: usize = history.iter().map(|message| text_of(message).len()).sum();
        1_000 + bytes as u64 / 4
    }
}

#[async_trait]
impl ModelProvider for ScriptedModel {
    async fn models(&self) -> Result<Vec<ModelInfo>, ModelError> {
        if self.is_other {
            if let Ok(problem) = fs::read_to_string(self.log.with_file_name(OTHER_FAILS)) {
                let kind = match problem.contains("key") {
                    true => ModelErrorKind::SignInNeeded,
                    false => ModelErrorKind::Connection,
                };
                return Err(error(kind, problem));
            }
        } else {
            asks_github(&self.log, "models");
        }
        let is_refused =
            !self.is_other && std::env::var_os(SIGN_IN_FIRST).is_some() && !is_signed_in();
        // By the time the answer arrives, it may be out of date.
        if let Ok(delay) = std::env::var(DELAY) {
            sleep(Duration::from_millis(delay.parse().expect("a number"))).await;
        }
        while self.log.with_file_name(LATE).exists() {
            sleep(Duration::from_millis(10)).await;
        }
        if is_refused {
            return Err(error(ModelErrorKind::SignInNeeded, "Sign in first."));
        }
        let once = fs::remove_file(self.log.with_file_name(CRASH));
        assert!(once.is_err(), "the test wants the list of models to crash");
        // Every token costs twice as much then.
        let step = PriceStep {
            tokens: 100_000,
            input: 2.0,
            output: 2.0,
        };
        let forgets = self.log.with_file_name(SHORT_CACHE).exists();
        let has_prices = self.log.with_file_name(CACHE_PRICES).exists();
        let price = |nanos| price(nanos, self.is_other);
        let cache_prices = has_prices.then_some(CachePrices {
            found: price(20_000),
            forgotten: price(800_000),
        });
        let model = |id: &str, name: &str, efforts: &[&str], price_step| ModelInfo {
            id: match self.is_other {
                true => format!("{}/{id}", OTHER.0),
                false => id.into(),
            },
            name: name.into(),
            vendor: "Sepulkit's tests".into(),
            max_input_tokens: 200_000,
            max_output_tokens: 20_000,
            max_request_bytes: None,
            efforts: efforts.iter().map(ToString::to_string).collect(),
            accepts_images: true,
            // Only one of them, like among the real ones.
            accepts_audio: id == "scripted-large" && !self.is_other,
            price_step,
            cache_minutes: Some(if forgets { 3 } else { 60 }),
            cache_minutes_from_start: None,
            cache_renews: true,
            short_cache_minutes: Some(if forgets { 1 } else { 5 }),
            new_effort_price: (!efforts.is_empty()).then_some(price(1_000)),
            cache_prices,
            token_prices: None,
        };
        let mut models = vec![
            model(
                "scripted-large",
                "Scripted large",
                &["low", "high"],
                Some(step),
            ),
            model("scripted-small", "Scripted small", &[], None),
        ];
        if self.log.with_file_name(FEWER).exists() {
            models.truncate(1);
        }
        Ok(models)
    }

    async fn reply(&self, request: ModelRequest, way: MakeWay) -> Result<ReplyStream, ModelError> {
        let at = micros_now();
        let (title, script, step) = find_script(&request.history);
        let line = json!(Request {
            at,
            model: request.model.clone(),
            effort: request.effort.clone(),
            title: title.clone(),
            step,
            most: request.max_output_tokens,
            short_cache: request.short_cache,
        });
        let log = OpenOptions::new().create(true).append(true).open(&self.log);
        let written = log.and_then(|mut log| log.write_all(format!("{line}\n").as_bytes()));
        written.expect("the log of requests can be written");
        if self.is_misunderstood {
            let problem = "Nobody understands this request.";
            return Err(error(ModelErrorKind::Rejected, problem));
        }

        let steps = script.map_err(|problem| error(ModelErrorKind::Rejected, problem))?;
        let mut current = steps.get(step).cloned().unwrap_or_else(|| say("Done."));
        assert!(!current.crash, "the script wants the model to crash");
        if current.repeat_result {
            current.say = last_result(&request.history);
        }
        if current.repeat_system {
            current.say = request.system.to_string();
        }
        if current.tokens == 0 {
            current.tokens = self.count(&request.history);
        }
        if let Some(leak) = &self.leak {
            current.think.push_str(&leak.ballast());
        }
        let fails = current.error.clone().unwrap_or(Failure::Connection);
        let breaks_off = current.fail > 0 && self.requests(&title, step) <= current.fail;
        if current.error.is_some() && (current.fail == 0 || breaks_off) {
            return Err(match fails {
                Failure::Connection => error(ModelErrorKind::Connection, "No connection."),
                Failure::Rejected(message) => error(ModelErrorKind::Rejected, message),
                Failure::SignInNeeded => error(ModelErrorKind::SignInNeeded, "Sign in first."),
            });
        }
        let number = {
            let mut count = self.count.lock().unwrap();
            *count += 1;
            *count
        };
        // A single token comes at once.
        let is_single = request.max_output_tokens == Some(1);
        let held = current.held.as_ref().filter(|_| !is_single);
        let held = held.map(|name| self.log.with_file_name(format!("{name}.hold")));
        let name = format!("call-{number}-{step}");
        let (makes_way, tokens) = (current.makes_way, current.tokens);
        let parts = parts_of(&current, &name);
        let model = request.model.clone();
        let reply = write(request.model, current, parts.clone(), breaks_off, held);
        Ok(match makes_way {
            true => make_way(reply, way, model, parts, tokens),
            false => reply,
        })
    }
}

/// So many billionths of a credit, or what the other source takes for that.
fn price(nanos: u64, is_other: bool) -> Cost {
    Cost {
        in_dollars: if is_other { nanos } else { 0 },
        ..Cost::credits(nanos)
    }
}

/// The same for a model.
fn price_of(model: &str, nanos: u64) -> Cost {
    price(nanos, model.starts_with(OTHER.0))
}

fn parts_of(step: &Step, name: &str) -> Vec<AssistantPart> {
    let mut parts = Vec::new();
    if !step.think.is_empty() {
        parts.push(AssistantPart::Thinking(step.think.clone()));
    }
    if !step.say.is_empty() {
        parts.push(AssistantPart::Text(step.say.clone()));
    }
    let calls = step.calls.iter().zip(0..).map(|(call, index)| ToolCall {
        id: format!("{name}-{index}"),
        name: call.tool.clone(),
        arguments: call.arguments.to_string(),
    });
    parts.extend(calls.map(AssistantPart::ToolCall));
    parts
}

/// The same reply, but it ends after one of these parts as soon as somebody wants that.
fn make_way(
    reply: ReplyStream,
    way: MakeWay,
    model: String,
    parts: Vec<AssistantPart>,
    tokens: u64,
) -> ReplyStream {
    let end = move |parts: Vec<AssistantPart>| {
        let body = serde_json::value::to_raw_value(&parts).expect("it's JSON");
        ReplyEvent::Finished(Box::new(AssistantMessage {
            model: model.clone(),
            parts,
            native: Some(NativeReply {
                api: "scripted".into(),
                body: body.into(),
            }),
            stop: StopReason::made_way(),
            usage: Some(Usage {
                input: tokens,
                cache_read: tokens - 100,
                output: 5,
                cost: Some(Cost {
                    is_estimate: true,
                    ..price_of(&model, 10_000_000)
                }),
                ..Usage::default()
            }),
        }))
    };
    let start = (Some(reply), Vec::new());
    let reply = stream::unfold(start, move |(reply, mut arrived)| {
        let (way, parts, end) = (way.clone(), parts.clone(), end.clone());
        async move {
            let mut reply = reply?;
            let is_finished = !arrived.is_empty() && parts.starts_with(&arrived);
            select! {
                biased;
                () = is_wanted(&way), if is_finished => Some((Ok(end(arrived)), (None, Vec::new()))),
                event = reply.next() => {
                    let event = event?;
                    if let Ok(event) = &event {
                        add(&mut arrived, event);
                    }
                    Some((event, (Some(reply), arrived)))
                }
            }
        }
    });
    reply.boxed()
}

async fn is_wanted(way: &MakeWay) {
    if !way.is_wanted() {
        way.changes_from(false).await;
    }
}

fn add(parts: &mut Vec<AssistantPart>, event: &ReplyEvent) {
    match (event, parts.last_mut()) {
        (ReplyEvent::Text(piece), Some(AssistantPart::Text(text))) => text.push_str(piece),
        (ReplyEvent::ToolCallArguments { json, .. }, Some(AssistantPart::ToolCall(call))) => {
            call.arguments.push_str(json);
        }
        (ReplyEvent::Text(piece), _) => parts.push(AssistantPart::Text(piece.clone())),
        (ReplyEvent::Thinking(text), _) => parts.push(AssistantPart::Thinking(text.clone())),
        (ReplyEvent::ToolCallStarted { id, name }, _) => {
            parts.push(AssistantPart::ToolCall(ToolCall {
                id: id.clone(),
                name: name.clone(),
                arguments: String::new(),
            }));
        }
        _ => {}
    }
}

fn error(kind: ModelErrorKind, message: impl Into<String>) -> ModelError {
    ModelError {
        kind,
        message: message.into(),
        retry_after: None,
    }
}

/// The reply, piece by piece. If it `breaks_off`, only the first half comes. As long as the file `held`
/// exists, its end is missing, or more than that if it can make way.
fn write(
    model: String,
    step: Step,
    parts: Vec<AssistantPart>,
    breaks_off: bool,
    held: Option<PathBuf>,
) -> ReplyStream {
    let mut events = Vec::new();
    for part in &parts {
        match part {
            AssistantPart::Thinking(text) => events.push(ReplyEvent::Thinking(text.clone())),
            AssistantPart::Text(text) => {
                events.extend(split(text, step.pieces).into_iter().map(ReplyEvent::Text));
            }
            AssistantPart::ToolCall(call) => {
                let (id, name) = (call.id.clone(), call.name.clone());
                events.push(ReplyEvent::ToolCallStarted { id, name });
                for json in split(&call.arguments, 2) {
                    let id = call.id.clone();
                    events.push(ReplyEvent::ToolCallArguments { id, json });
                }
            }
        }
    }
    let is_text = |event: &ReplyEvent| matches!(event, ReplyEvent::Text(_));
    let last_text = match step.makes_way {
        true => events.iter().rposition(is_text),
        false => None,
    };
    let mut end = Vec::new();
    if breaks_off {
        events.truncate(events.len().div_ceil(2));
        end.push(Err(error(ModelErrorKind::Connection, "It broke off.")));
    } else if !step.hang {
        let stop = match step.calls.is_empty() {
            _ if step.refuses => StopReason::Refusal,
            true => StopReason::EndTurn,
            false => StopReason::ToolCalls,
        };
        let nanos = match step.credits {
            0 => 20_000_000,
            credits => credits * 1_000_000_000,
        };
        end.push(Ok(ReplyEvent::Finished(Box::new(AssistantMessage {
            parts,
            native: None,
            stop,
            usage: Some(Usage {
                input: step.tokens,
                cache_read: step.tokens - 100,
                output: 10,
                cost: Some(price_of(&model, nanos)),
                ..Usage::default()
            }),
            model,
        }))));
    }
    let rest = events.split_off(last_text.map_or(events.len(), |at| at.min(events.len())));
    let pause = Duration::from_millis(step.pause);
    let slowly = move |events: Vec<ReplyEvent>| {
        stream::iter(events).then(move |event| async move {
            if !pause.is_zero() {
                sleep(pause).await;
            }
            Ok(event)
        })
    };
    let rest = stream::once(async move {
        while held.as_ref().is_some_and(|file| file.exists()) {
            sleep(Duration::from_millis(10)).await;
        }
        slowly(rest).chain(stream::iter(end))
    });
    let pieces = slowly(events).chain(rest.flatten());
    match step.hang {
        true => pieces.chain(stream::pending()).boxed(),
        false => pieces.boxed(),
    }
}

fn split(text: &str, pieces: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    let size = chars.len().div_ceil(pieces.max(1));
    chars.chunks(size).map(|it| it.iter().collect()).collect()
}

/// The title and the script of the last prompt, and the number of the step that's next.
fn find_script(history: &[Arc<Message>]) -> (String, Result<Vec<Step>, String>, usize) {
    let is_prompt = |message: &&Arc<Message>| matches!(&***message, Message::User(user) if user.author == Author::User);
    let before = history.iter().rev().take_while(|it| !is_prompt(it));
    let replies = before.filter_map(|it| match &**it {
        Message::Assistant(reply) => Some(reply),
        _ => None,
    });
    // A summary may have taken the place of some replies, so counting them isn't enough.
    let last = replies.clone().next().and_then(step_of);
    let step = last.map_or_else(|| replies.count(), |last| last + 1);
    let at = history.iter().rposition(|message| is_prompt(&message));
    let Some(at) = at else {
        return (String::new(), Ok(Vec::new()), step);
    };
    let text = text_of(&history[at]);
    let title = text.lines().next().unwrap_or_default().to_owned();
    let script = match text.split_once(START) {
        Some((_, rest)) => {
            let script = rest.split_once(END).map_or(rest, |(script, _)| script);
            serde_json::from_str(script).map_err(|error| format!("a bad script: {error}"))
        }
        None => match directives(&text) {
            Some((version, lines)) => conformance(version, &lines, &history[..at]),
            None => Ok(vec![say(&format!("Deterministic echo: {text}"))]),
        },
    };
    (title, script, step)
}

/// Which step this was, if there were calls in it.
fn step_of(reply: &AssistantMessage) -> Option<usize> {
    let call = reply.parts.iter().find_map(|part| match part {
        AssistantPart::ToolCall(call) => Some(call),
        _ => None,
    })?;
    call.id.split('-').nth(2)?.parse().ok()
}

fn text_of(message: &Message) -> String {
    let parts = match message {
        Message::User(user) => &user.parts,
        Message::ToolResult(result) => &result.parts,
        Message::Assistant(reply) => {
            let texts = reply.parts.iter().filter_map(|part| match part {
                AssistantPart::Text(text) => Some(text.as_str()),
                _ => None,
            });
            return texts.collect();
        }
    };
    let texts = parts.iter().filter_map(|part| match part {
        Part::Text(text) => Some(text.clone()),
        Part::Image { .. } => None,
        Part::File { media_type, .. } => Some(format!("<{media_type}>")),
    });
    texts.collect::<Vec<_>>().join("\n")
}

fn last_result(history: &[Arc<Message>]) -> String {
    let results = history.iter().rev();
    let mut results = results.filter(|it| matches!(&***it, Message::ToolResult(_)));
    results.next().map(|it| text_of(it)).unwrap_or_default()
}

/// The lines of an `[AHP-TEST]` block and its version.
fn directives(text: &str) -> Option<(char, Vec<&str>)> {
    let mut lines = text.lines().map(str::trim);
    let version = lines.find_map(|line| {
        let version = line.strip_prefix("[AHP-TEST v")?.strip_suffix(']')?;
        version.chars().next()
    })?;
    let lines = lines.take_while(|line| *line != "[/AHP-TEST]");
    Some((version, lines.filter(|line| !line.is_empty()).collect()))
}

/// The same as the suite's own model server does, see `crates/deterministic-openai` there.
fn conformance(
    version: char,
    lines: &[&str],
    before: &[Arc<Message>],
) -> Result<Vec<Step>, String> {
    let text = |line: &str, start: &str| -> Option<Result<String, String>> {
        let rest = line.strip_prefix(start)?.trim_end_matches('.');
        Some(serde_json::from_str(rest).map_err(|error| error.to_string()))
    };
    let number = |line: &str| -> Option<u64> { line.split(' ').find_map(|it| it.parse().ok()) };
    let mut steps = Vec::new();
    let (mut pieces, mut pause) = (0, 0);
    for line in lines {
        if let Some(text) = text(line, "Respond exactly with JSON: ") {
            steps.push(say(&text?));
        } else if let Some(text) = text(line, "Respond exactly after tools with JSON: ") {
            steps.push(say(&text?));
        } else if line.starts_with("Stream in exactly ") {
            pieces = number(line).unwrap_or(1) as usize;
        } else if line.starts_with("Wait ") {
            pause = number(line).unwrap_or(0);
        } else if line.starts_with("Return upstream HTTP ") {
            let message = line
                .split_once("message: ")
                .map_or("", |(_, message)| message);
            steps.push(Step {
                error: Some(Failure::Rejected(message.trim_matches(['"', '.']).into())),
                ..Step::default()
            });
        } else if let Some(rest) = line.strip_prefix("Call tool ") {
            let (tool, arguments) = rest.split_once(" with JSON: ").ok_or("no arguments")?;
            let arguments = serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            steps.push(call(tool, arguments));
        } else if version == '3' {
            let mut replies = before.iter().rev();
            let last = replies.find(|it| matches!(&***it, Message::Assistant(_)));
            steps.push(say(&last
                .map(|it| text_of(it))
                .ok_or("no earlier reply")?));
        } else if line.starts_with("Recall ") {
            let phrases = before.iter().flat_map(|message| {
                let text = text_of(message);
                let lines = text.lines().map(str::to_owned);
                lines.collect::<Vec<_>>()
            });
            let mut phrase = phrases.filter_map(|line| text(&line, "Remember this phrase: "));
            steps.push(say(&phrase.next_back().ok_or("nothing to recall")??));
        } else if let Some(rest) = line.strip_prefix("Read the file at JSON path: ") {
            let (path, _) = rest.split_once(" with an available").ok_or("no path")?;
            let path: String = serde_json::from_str(path).map_err(|error| error.to_string())?;
            steps.push(call("read", json!({ "path": path })));
            steps.push(Step {
                repeat_result: true,
                ..Step::default()
            });
        } else if let Some(rest) = line.strip_prefix("Create the file at JSON path: ") {
            let (path, rest) = rest
                .split_once(" containing JSON text: ")
                .ok_or("no path")?;
            let (content, _) = rest.rsplit_once(" with an available").ok_or("no text")?;
            let read = |text: &str| -> Result<String, String> {
                serde_json::from_str(text).map_err(|error| error.to_string())
            };
            let arguments = json!({ "path": read(path)?, "content": read(content)? });
            steps.push(call("write", arguments));
            steps.push(say("done"));
        } else {
            return Err(format!("an unknown directive: {line}"));
        }
    }
    for step in &mut steps {
        (step.pieces, step.pause) = (pieces, pause);
    }
    Ok(steps)
}
