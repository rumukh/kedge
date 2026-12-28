//! Real tasks with real models. They cost about 10 of your AI credits, nearly all of it for
//! Gemini, so they only run when asked for:
//!
//! ```sh
//! cargo test -p kedge-models --test live -- --ignored --nocapture --test-threads 1
//! ```
//!
//! `KEDGE_LIVE_MODELS` takes other models, for example `claude-opus-5.6:high,gemini-4-neon:low`.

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
use kedge_core::{
    blob::{BlobId, Blobs},
    message::{
        AssistantMessage, AssistantPart, Author, Message, Part, StopReason, ToolCall, ToolResult,
        UserMessage,
    },
    model::{ModelError, ModelErrorKind, ModelProvider, ModelRequest, ReplyEvent},
    tool::ToolSpec,
};
use kedge_models::{Provider, copilot::Copilot};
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

/// Long enough to be cached by every model. Each run has another one.
fn system(run: &str) -> Arc<str> {
    let entry = |number| {
        format!(
            "Entry {number}: a grey boat left at noon with {number} crates and came back empty."
        )
    };
    let log = (1..=240).map(entry).collect::<Vec<_>>().join("\n");
    format!("You work with files. Your archive {run} isn't needed for the task:\n{log}").into()
}

struct Choice {
    model: String,
    effort: Option<String>,
}

fn choices() -> Vec<Choice> {
    choices_in(&env::var("KEDGE_LIVE_MODELS").unwrap_or_else(|_| MODELS.into()))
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
    replies: Vec<AssistantMessage>,
}

impl Task {
    /// The strict mode makes sure that nobody loses earlier thinking.
    fn new(prompt: &str) -> Self {
        let folder = env::temp_dir().join("kedge-live");
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap();
        let run = format!("live-{}", now.as_nanos());
        Self {
            provider: Provider::new(Copilot::new(folder), Arc::new(Pictures))
                .unwrap()
                .strict(),
            system: system(&run),
            run,
            history: vec![says(prompt)],
            replies: Vec::new(),
        }
    }

    async fn ask(&self, choice: &Choice) -> Result<AssistantMessage, ModelError> {
        // As if another process went on with the session.
        let saved = serde_json::to_string(&self.history).unwrap();
        let request = ModelRequest {
            model: choice.model.clone(),
            effort: choice.effort.clone(),
            effort_changes: Vec::new(),
            system: self.system.clone(),
            tools: tools(),
            history: serde_json::from_str(&saved).unwrap(),
            cache_key: self.run.clone(),
            max_output_tokens: None,
        };
        let start = Instant::now();
        let mut stream = self.provider.reply(request).await?;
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
/// Pictures from the user and from a tool, a reply whose original is gone, and a note that the
/// user didn't write. Also makes sure that no library ever logs the token.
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
            parts: vec![text("The second picture:"), picture(BLUE)],
            is_error: false,
        })),
        user(
            Author::Kedge,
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
