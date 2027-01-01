//! Real tasks with real models. They cost about 10 of your AI credits, nearly all of it for
//! Gemini, so they only run when asked for:
//!
//! ```sh
//! cargo test -p sepulkit-models --test live -- --ignored --nocapture --test-threads 1
//! ```
//!
//! `SEPULKIT_LIVE_MODELS` takes other models, for example `claude-opus-5.6:high,gemini-4-neon:low`.

#[path = "shared/logs.rs"]
mod logs;

use std::{
    env, io,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use base64::{Engine, prelude::BASE64_STANDARD};
use bytes::Bytes;
use futures_util::StreamExt;
use sepulkit_core::{
    blob::{BlobId, Blobs},
    message::{
        AssistantMessage, AssistantPart, Author, Message, Part, StopReason, ToolCall, ToolResult,
        UserMessage,
    },
    model::{
        Asked, Expected, MakeWay, ModelError, ModelErrorKind, ModelProvider, ModelRequest,
        ReplyEvent,
    },
    tool::ToolSpec,
};
use sepulkit_models::{
    Provider,
    copilot::{Copilot, Search},
};
use serde_json::{Value, json};

/// Cheap ones for each API.
const MODELS: &str = "claude-haiku-5.5:high,gpt-6-luna:high,gemini-4-neon:low";

const TASK: &str = "Find the code word. First list the files. Then read start.txt and every file \
                    it leads to, one at a time. In the end, answer with only the code word.";

const FILES: [(&str, &str); 5] = [
    ("start.txt", "The first clue is in cellar.txt."),
    ("attic.txt", "Somebody wrote on the wall: garden.txt."),
    ("cellar.txt", "Only dust in here. Better look at attic.txt."),
    ("garden.txt", "The code word is \"heron\"."),
    ("kitchen.txt", "Nothing to see here."),
];

fn answer(name: &str, arguments: &str) -> Result<String, String> {
    if name == "list" {
        return Ok(FILES.map(|(name, _)| name).join("\n"));
    }
    let arguments: Value = serde_json::from_str(arguments).map_err(|reason| reason.to_string())?;
    let file = FILES.iter().find(|(name, _)| arguments["path"] == *name);
    file.map(|(_, text)| (*text).to_owned())
        .ok_or_else(|| "No such file.".to_owned())
}

fn tools() -> Arc<[ToolSpec]> {
    let tool = |name: &str, description: &str, properties: Value| {
        let required: Vec<_> = properties.as_object().unwrap().keys().cloned().collect();
        ToolSpec {
            name: name.into(),
            description: description.into(),
            parameters: json!({
                "type": "object", "properties": properties, "required": required,
                "additionalProperties": false,
            }),
        }
    };
    Arc::new([
        tool("list", "Returns the names of all files.", json!({})),
        tool(
            "read",
            "Returns the text of a file.",
            json!({"path": {"type": "string"}}),
        ),
    ])
}

/// With 240 entries, it's long enough to be cached by every model. Each run has another one.
fn system(run: &str, entries: usize) -> Arc<str> {
    let entry = |number| {
        format!(
            "Entry {number}: a grey boat left at noon with {number} crates and came back empty."
        )
    };
    let log = (1..=entries).map(entry).collect::<Vec<_>>().join("\n");
    format!("You work with files. Your archive {run} isn't needed for the task:\n{log}").into()
}

struct Choice {
    model: String,
    effort: Option<String>,
}

fn choices() -> Vec<Choice> {
    choices_in(&env::var("SEPULKIT_LIVE_MODELS").unwrap_or_else(|_| MODELS.into()))
}

fn choices_in(models: &str) -> Vec<Choice> {
    let choice = |text: &str| {
        let (model, effort) = text.split_once(':').unwrap_or((text, ""));
        Choice {
            model: model.into(),
            effort: (!effort.is_empty()).then(|| effort.into()),
        }
    };
    models.split(',').map(choice).collect()
}

fn says(text: &str) -> Arc<Message> {
    Arc::new(Message::User(UserMessage {
        author: Author::User,
        parts: vec![Part::Text(text.into())],
    }))
}

struct Task {
    provider: Provider<Copilot>,
    run: String,
    system: Arc<str>,
    history: Vec<Arc<Message>>,
    /// What the agent loop would say.
    asked: Vec<Asked>,
    replies: Vec<AssistantMessage>,
    /// Somebody has something new to say, so a reply only comes until the end of its first piece.
    makes_way: bool,
}

impl Task {
    /// The strict mode makes sure that nobody loses earlier thinking.
    fn new(prompt: &str) -> Self {
        let folder = env::temp_dir().join("sepulkit-live");
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap();
        let run = format!("live-{}", now.as_nanos());
        Self {
            provider: Provider::new(Copilot::new(folder), Arc::new(Pictures))
                .unwrap()
                .strict(),
            system: system(&run, 240),
            run,
            history: vec![says(prompt)],
            asked: Vec::new(),
            replies: Vec::new(),
            makes_way: false,
        }
    }

    async fn ask(&self, choice: &Choice) -> Result<AssistantMessage, ModelError> {
        // As if another process went on with the session.
        let saved = serde_json::to_string(&self.history).unwrap();
        let request = ModelRequest {
            model: choice.model.clone(),
            effort: choice.effort.clone(),
            asked: self.asked.clone(),
            system: self.system.clone(),
            tools: tools(),
            history: serde_json::from_str(&saved).unwrap(),
            started_with: 0,
            cache_key: self.run.clone(),
            max_output_tokens: None,
            once: false,
            short_cache: false,
            expected: Expected::default(),
        };
        let start = Instant::now();
        let way = MakeWay::default();
        way.set(self.makes_way);
        let mut stream = self.provider.reply(request, way).await?;
        let mut first = Duration::ZERO;
        loop {
            let event = stream.next().await.unwrap()?;
            if first.is_zero() {
                first = start.elapsed();
            }
            if let ReplyEvent::Finished(reply) = event {
                show(&choice.model, &reply, first, start.elapsed());
                return Ok(*reply);
            }
        }
    }

    /// Sends one request and answers its calls. Returns the text if there are none.
    async fn step(&mut self, choice: &Choice) -> Option<String> {
        let is_reply = |message: &Arc<Message>| matches!(**message, Message::Assistant(_));
        let last_reply = self.history.iter().rposition(is_reply);
        let asked = Asked {
            from: last_reply.map_or(0, |reply| reply + 1),
            model: choice.model.clone(),
            effort: choice.effort.clone(),
        };
        let last = self.asked.last();
        if last.is_none_or(|last| last.model != asked.model || last.effort != asked.effort) {
            self.asked.push(asked);
        }
        let reply = self.ask(choice).await.unwrap();
        self.replies.push(reply.clone());
        self.history
            .push(Arc::new(Message::Assistant(reply.clone())));
        let mut text = Some(String::new());
        for part in reply.parts {
            match (part, &mut text) {
                (AssistantPart::ToolCall(call), _) => {
                    text = None;
                    let result = answer(&call.name, &call.arguments);
                    self.history.push(Arc::new(Message::ToolResult(ToolResult {
                        call_id: call.id,
                        is_error: result.is_err(),
                        parts: vec![Part::Text(result.unwrap_or_else(|reason| reason))],
                        execution: None,
                    })));
                }
                (AssistantPart::Text(piece), Some(text)) => text.push_str(&piece),
                _ => {}
            }
        }
        text
    }

    /// Asks one model after another until one of them gives the answer.
    async fn run(&mut self, choices: impl IntoIterator<Item = &Choice>) {
        for choice in choices.into_iter().take(15) {
            if let Some(text) = self.step(choice).await {
                assert!(text.contains("heron"), "{text}");
                assert!(self.replies.len() >= 5, "it guessed");
                return;
            }
        }
        panic!("no answer");
    }
}

fn show(model: &str, reply: &AssistantMessage, first: Duration, all: Duration) {
    let thinks = reply
        .parts
        .iter()
        .any(|part| matches!(part, AssistantPart::Thinking(_)));
    let usage = reply.usage.unwrap();
    println!(
        "{model}: {} in, {} cached, {} written, {} out{}, {:.3} credits, {:.1} s, {:.1} s",
        usage.input,
        usage.cache_read,
        usage.cache_write,
        usage.output,
        if thinks { " with thinking" } else { "" },
        usage.cost.map_or(0, |cost| cost.nanos) as f64 / 1e9,
        first.as_secs_f64(),
        all.as_secs_f64(),
    );
}

/// GitHub doesn't document its search, so this shows whether it's still as Sepulkit expects it. It costs
/// nothing.
#[tokio::test]
#[ignore = "needs a Copilot sign-in"]
async fn the_web_can_be_searched() {
    let copilot = Copilot::new(env::temp_dir().join("sepulkit-live"));
    let search = Search::new(copilot).unwrap();
    for question in ["What does tokio::select! do?", "What is new in Rust?"] {
        let start = Instant::now();
        let found = search.find(question).await.unwrap();
        println!("{question} {:.1} s", start.elapsed().as_secs_f64());
        for page in &found.pages {
            println!("{page:#?}");
            assert!(!page.title.is_empty() && page.address.starts_with("https://"));
            assert!(page.seen.is_some() && !page.text.is_empty());
        }
        assert!(!found.pages.is_empty() && found.other.is_none());
    }
}

#[tokio::test]
#[ignore = "costs AI credits"]
async fn every_model_in_the_list_answers() {
    let mut task = Task::new("Reply with the word ok.");
    task.system = "Answer briefly.".into();
    for model in task.provider.models().await.unwrap() {
        let choice = Choice {
            model: model.id,
            effort: None,
        };
        task.ask(&choice).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "costs AI credits"]
async fn every_model_finishes_a_task_with_its_cache() {
    for choice in choices() {
        let mut task = Task::new(TASK);
        task.run(std::iter::repeat(&choice)).await;
        for (number, reply) in task.replies.iter().enumerate().skip(1) {
            let usage = reply.usage.unwrap();
            assert!(
                usage.cache_read > 0,
                "{}: request {number} was not cached",
                choice.model
            );
        }
    }
}

/// Models that can do everything that the next three tests need. Not those from before Claude 5.5 and
/// GPT-6, and neither MAI, Grok nor Gemini.
fn newer_choices() -> Vec<Choice> {
    let models = env::var("SEPULKIT_LIVE_MODELS");
    choices_in(models.as_deref().unwrap_or("claude-haiku-5.5,gpt-6-luna"))
}

/// Makes sure that each request found everything that the one before had.
fn check_cache(model: &str, replies: &[AssistantMessage]) {
    let usages = replies.iter().map(|reply| reply.usage.unwrap());
    for (number, (last, now)) in usages.clone().zip(usages.skip(1)).enumerate() {
        // A note about a new effort only gets into the cache with the next request.
        let is_there = now.cache_read + 200 > last.input;
        assert!(is_there, "{model} had to read request {number} again");
    }
}

/// In the middle of the task and with a new prompt.
#[tokio::test]
#[ignore = "costs AI credits"]
async fn a_new_effort_keeps_the_cache() {
    for Choice { model, .. } in newer_choices() {
        let with = |effort: &str| Choice {
            model: model.clone(),
            effort: Some(effort.into()),
        };
        let mut task = Task::new(TASK);
        // Cheap enough for the large models, too.
        task.system = system(&task.run, 60);
        let choices = ["low", "low", "high", "max", "low"].map(with);
        task.run(choices.iter().cycle()).await;
        task.history.push(says("Thanks. Which file was it in?"));

        let text = task.step(&with("medium")).await.unwrap();

        assert!(text.contains("garden.txt"), "{text}");
        check_cache(&model, &task.replies);
    }
}

#[tokio::test]
#[ignore = "costs AI credits"]
async fn another_model_in_between_keeps_the_cache() {
    for choice in newer_choices() {
        let mut task = Task::new(TASK);
        task.system = system(&task.run, 60);
        task.step(&choice).await;
        task.step(&choice).await;
        // By itself, no server looks back this far.
        for number in 0..25 {
            let id = format!("other_{number}");
            let call = AssistantPart::ToolCall(ToolCall {
                id: id.clone(),
                name: "list".into(),
                arguments: "{}".into(),
            });
            task.history
                .push(Arc::new(Message::Assistant(AssistantMessage {
                    model: "another".into(),
                    parts: vec![AssistantPart::Text("I look again.".into()), call],
                    native: None,
                    stop: StopReason::ToolCalls,
                    usage: None,
                })));
            task.history.push(Arc::new(Message::ToolResult(ToolResult {
                call_id: id,
                parts: vec![Part::Text("Nothing new.".into())],
                is_error: false,
                execution: None,
            })));
        }

        task.step(&choice).await;

        check_cache(&choice.model, &task.replies);
    }
}

/// The strict mode notices if the next request loses what the model has thought until then.
#[tokio::test]
#[ignore = "costs AI credits"]
async fn a_reply_makes_way_for_a_new_prompt() {
    // A short text could be complete before the reply has to end, and then it stays.
    let question = "Which numbers from 40 to 90 are the product of exactly two different primes? \
                    Check every number first. Then write 50 words about each of those that are.";
    for mut choice in newer_choices() {
        choice.effort.get_or_insert_with(|| "high".into());
        let mut task = Task::new(question);
        task.system = "Answer briefly.".into();
        task.makes_way = true;
        task.step(&choice).await;
        let reply = &task.replies[0];
        println!("{}: {:?}", choice.model, reply.usage);
        assert!(
            reply.stop.is_made_way(),
            "{}: {:?}",
            choice.model,
            reply.stop
        );
        let is_thought = |part: &AssistantPart| matches!(part, AssistantPart::Thinking(_));
        assert!(reply.parts.iter().all(is_thought), "{:?}", reply.parts);
        assert!(reply.usage.unwrap().cost.unwrap().is_estimate);

        task.makes_way = false;
        let new = "Wait, only the numbers up to 50 matter. Which of those is it?";
        task.history.push(says(new));
        let text = task.step(&choice).await.unwrap();

        println!("{}: {text}", choice.model);
        assert!(text.contains("46"), "{text}");
        assert_eq!(task.replies[1].stop, StopReason::EndTurn);
    }
}

#[tokio::test]
#[ignore = "costs AI credits"]
async fn a_task_can_go_from_model_to_model() {
    let mut task = Task::new(TASK);
    task.run(choices().iter().cycle()).await;
}

/// Otherwise the strict mode of the other tests would mean nothing.
#[tokio::test]
#[ignore = "costs AI credits"]
async fn the_strict_mode_notices_a_changed_history() {
    let question = "Ann, Ben and Cid pay 97 coins together. Ann pays 3 more than twice what Ben \
                    pays, and Cid pays 5 less than Ann. How much does Ben pay?";
    // Older models don't care.
    for choice in choices_in("claude-haiku-5.5:high,gpt-6.2-sol:medium") {
        let mut task = Task::new(question);
        task.system = "Answer in one sentence.".into();
        task.step(&choice).await.unwrap();
        task.history.push(says("Thanks. What does Ann pay?"));
        assert!(task.ask(&choice).await.is_ok());

        task.history[0] = says(&question.replace("97", "98"));
        let reason = task.ask(&choice).await.err();

        let reason = reason.unwrap_or_else(|| panic!("{} didn't notice", choice.model));
        println!("{}: {reason}", choice.model);
        assert_eq!(reason.kind, ModelErrorKind::Rejected);
        // Claude's server says it in its own words.
        let reason = reason.message;
        assert!(reason.contains("differs from when") || reason.contains("Lost thoughts"));
    }
}

/// Pictures from the user and from a tool that has failed, a reply whose original is gone, and a note
/// that the user didn't write. Also makes sure that no library ever logs the token.
#[tokio::test]
#[ignore = "costs AI credits"]
async fn every_model_understands_pictures_and_notes() {
    let picture = |blob: &str| Part::Image {
        blob: BlobId(blob.into()),
        media_type: "image/png".into(),
    };
    let text = |text: &str| Part::Text(text.into());
    let user = |author, parts| Arc::new(Message::User(UserMessage { author, parts }));
    let history = [
        user(
            Author::User,
            vec![text("Remember this picture."), picture(RED)],
        ),
        Arc::new(Message::Assistant(AssistantMessage {
            model: "another".into(),
            parts: vec![AssistantPart::ToolCall(ToolCall {
                id: "an:odd/id".into(),
                name: "read".into(),
                arguments: r#"{"path": "second.png"}"#.into(),
            })],
            native: None,
            stop: StopReason::ToolCalls,
            usage: None,
        })),
        Arc::new(Message::ToolResult(ToolResult {
            call_id: "an:odd/id".into(),
            parts: vec![
                text("The file is broken, but there's a second picture:"),
                picture(BLUE),
            ],
            is_error: true,
            execution: None,
        })),
        user(
            Author::Sepulkit,
            vec![text("The extension \"clock\" was rolled back.")],
        ),
        says(
            "Answer with three words: the colour of the first picture, the colour of the second \
             picture, and yes or no: did I write the note about the clock?",
        ),
    ];
    logs::watch();
    for choice in choices() {
        let mut task = Task::new("");
        task.system = "Answer briefly.".into();
        task.history = history.to_vec();

        let answer = task.step(&choice).await.unwrap().to_lowercase();

        println!("{}: {answer}", choice.model);
        assert!(answer.contains("red") && answer.contains("blue") && answer.contains("no"));
    }
    assert!(logs::lines() > 100, "the logs aren't complete");
}

/// The second one is low, and the others are high.
fn beeps() -> Vec<u8> {
    const RATE: usize = 16_000;
    let beep = |tone: f64| {
        (0..RATE / 2).map(move |at| {
            let wave = (at as f64 / RATE as f64 * tone * std::f64::consts::TAU).sin();
            // The second half of the time is silent.
            if at < RATE / 4 {
                (wave * 12_000.0) as i16
            } else {
                0
            }
        })
    };
    let sound: Vec<u8> = [1_200.0, 200.0, 1_200.0, 1_200.0]
        .into_iter()
        .flat_map(beep)
        .flat_map(i16::to_le_bytes)
        .collect();
    let size = sound.len() as u32;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + size).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend((RATE as u32).to_le_bytes());
    wav.extend((RATE as u32 * 2).to_le_bytes());
    wav.extend(b"\x02\0\x10\0data");
    wav.extend(size.to_le_bytes());
    wav.extend(sound);
    wav
}

/// The user goes to a model that can't hear, and back. Copilot doesn't say which ones can, so this also shows
/// whether that has changed.
#[tokio::test]
#[ignore = "costs AI credits"]
async fn a_recording_is_heard_by_the_model_that_can() {
    let user = |parts| {
        Arc::new(Message::User(UserMessage {
            author: Author::User,
            parts,
        }))
    };
    let text = |text: &str| Part::Text(text.into());
    let recording = Part::File {
        blob: BlobId(BASE64_STANDARD.encode(beeps())),
        media_type: "audio/wav".into(),
        millis: Some(2_000),
    };
    let call = Arc::new(Message::Assistant(AssistantMessage {
        model: "another".into(),
        parts: vec![AssistantPart::ToolCall(ToolCall {
            id: "call-1".into(),
            name: "read".into(),
            arguments: r#"{"path": "beeps.wav"}"#.into(),
        })],
        native: None,
        stop: StopReason::ToolCalls,
        usage: None,
    }));
    let result = Arc::new(Message::ToolResult(ToolResult {
        call_id: "call-1".into(),
        parts: vec![
            text("Recording, 0:02 min, mono, 16 kHz, WAV"),
            recording.clone(),
        ],
        is_error: false,
        execution: None,
    }));
    let question = "There are four beeps. Which one is the low one: the first, second, third or fourth? \
                    Answer with that word only, or \"deaf\" if you can't hear it.";
    for history in [
        vec![user(vec![text(question), recording])],
        vec![says(question), call, result],
    ] {
        let mut task = Task::new("");
        task.system = "Answer briefly.".into();
        task.history = history;
        for (model, expected) in [
            ("gpt-6.3-astra:low", "second"),
            ("claude-haiku-5.5:low", "deaf"),
            ("gpt-6.3-astra:low", "second"),
        ] {
            let answer = task
                .step(&choices_in(model)[0])
                .await
                .unwrap()
                .to_lowercase();
            println!("{model}: {answer}");
            assert!(answer.contains(expected), "{answer}");
            task.history.push(says("And now you: the same question."));
        }
    }
}

/// Small pictures in one colour each.
const RED: &str = "iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAIAAAAlC+aJAAAAT0lEQVR42u3PQQkAAAgEsAtx/ZMZxgi+hcEKLNO+FgEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQGBywKqxUDxqh7TUQAAAABJRU5ErkJggg==";
const BLUE: &str = "iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAIAAAAlC+aJAAAAUElEQVR42u3PQQkAAAgEsAthCPvnMYwRfAuDFViq57UICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICFwWbcSBAMU++S8AAAAASUVORK5CYII=";

/// The ID of a picture is the picture itself.
struct Pictures;

impl Blobs for Pictures {
    fn read(&self, id: &BlobId) -> io::Result<Bytes> {
        let picture = BASE64_STANDARD.decode(&id.0).map_err(io::Error::other)?;
        Ok(picture.into())
    }

    fn write(&self, _: &[u8]) -> io::Result<BlobId> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
