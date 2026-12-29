//! Going on with a conversation that another program has recorded.

use std::{collections::BTreeMap, ops::ControlFlow, sync::Arc};

use kedge_core::{
    agent::{
        Action, Adoption, Agent, CallEnd, CallEnded, Delivery, Entry, Failure, FailureKind, Input,
        LeftOut, Limits, ModelChoice, NoteReason, Prompt, Record, Saved, Setup, Stretch,
        StretchReason, TurnEnd,
    },
    blob::BlobId,
    id::{ExecutionId, PromptId, RequestId, SessionId},
    message::{
        AssistantMessage, AssistantPart, Author, Message, Part, StopReason, ToolCall, UserMessage,
    },
    model::ModelRequest,
    time::Timestamp,
    tool::ToolSpec,
};
use serde_json::Value;
use uuid::Uuid;

const NOW: Timestamp = Timestamp(1_000_000);

fn model(max_input_tokens: u64) -> ModelChoice {
    ModelChoice {
        max_input_tokens,
        ..ModelChoice::unknown("m")
    }
}

fn user(text: &str) -> UserMessage {
    UserMessage {
        author: Author::User,
        parts: vec![Part::Text(text.into())],
    }
}

fn image() -> Part {
    Part::Image {
        blob: BlobId("0".repeat(64)),
        media_type: "image/png".into(),
    }
}

fn small_images(_: &BlobId) -> Option<u64> {
    Some(1_000)
}

/// What another program has recorded.
#[derive(Default)]
struct Recording {
    records: Vec<Record>,
    count: u128,
}

impl Recording {
    fn id(&mut self) -> Uuid {
        self.count += 1;
        Uuid::from_u128(self.count)
    }

    fn turn(&mut self, message: UserMessage) -> PromptId {
        let turn = PromptId(self.id());
        self.records.push(Record::TurnStarted {
            turn,
            message,
            model: "m".into(),
            effort: None,
            extra: Value::Null,
        });
        turn
    }

    fn end(&mut self, turn: PromptId, end: TurnEnd) {
        self.records.push(Record::TurnEnded { turn, end });
    }

    /// A reply with a call for each of these results.
    fn reply(&mut self, text: &str, results: Vec<(Vec<Part>, bool)>) {
        let calls: Vec<_> = results.iter().map(|_| ExecutionId(self.id())).collect();
        let mut parts = vec![AssistantPart::Thinking("Hm.".into())];
        if !text.is_empty() {
            parts.push(AssistantPart::Text(text.into()));
        }
        parts.extend(calls.iter().map(|call| {
            AssistantPart::ToolCall(ToolCall {
                id: format!("their-{call}"),
                name: "their_tool".into(),
                arguments: r#"{"path":"a.txt"}"#.into(),
            })
        }));
        let request = RequestId(self.id());
        self.records.push(Record::Replied {
            request,
            reply: AssistantMessage {
                model: "m".into(),
                parts,
                native: None,
                stop: StopReason::ToolCalls,
                usage: None,
            },
            calls: calls.clone(),
            thinking: BTreeMap::new(),
            pictures: BTreeMap::new(),
        });
        for (call, (parts, is_error)) in calls.into_iter().zip(results) {
            self.records.push(Record::CallStarted {
                call,
                title: "Read a.txt".into(),
                read_only: true,
            });
            self.records.push(Record::CallEnded(CallEnded {
                call,
                end: CallEnd::Finished,
                is_error,
                parts,
                details: Value::Null,
                pictures: Vec::new(),
                state: None,
                by: None,
                left_out: LeftOut::default(),
            }));
        }
    }

    fn adopt(&self, mut adoption: Adoption) -> Stretch {
        let mut prompts = Vec::new();
        let mut is_full = false;
        for record in self.records.iter().rev().cloned() {
            if is_full {
                if let Record::TurnStarted { message, .. } = record {
                    prompts.push(message);
                }
                continue;
            }
            is_full = adoption.add(Entry { at: NOW, record }).is_break();
        }
        let mut prompts = prompts.into_iter();
        while prompts
            .next()
            .is_some_and(|prompt| adoption.add_older_prompt(prompt) == ControlFlow::Continue(()))
        {
        }
        adoption.finish(None)
    }
}

/// Each message as `who: text`, with `+` for every image.
fn readable(history: &[Arc<Message>]) -> Vec<String> {
    let line = |message: &Arc<Message>| match &**message {
        Message::User(UserMessage { author, parts }) => {
            let texts = parts.iter().map(|part| match part {
                Part::Text(text) => text.as_str(),
                Part::Image { .. } => "+",
            });
            format!("{author:?}: {}", texts.collect::<Vec<_>>().join(" "))
        }
        Message::Assistant(reply) => {
            let texts = reply.parts.iter().map(|part| match part {
                AssistantPart::Text(text) => text.as_str(),
                part => panic!("the model gets {part:?}"),
            });
            format!("Assistant: {}", texts.collect::<Vec<_>>().join(" "))
        }
        Message::ToolResult(result) => panic!("the model gets {result:?}"),
    };
    history.iter().map(line).collect()
}

fn output(text: &str) -> (Vec<Part>, bool) {
    (vec![Part::Text(text.into())], false)
}

#[test]
fn the_model_gets_notes_instead_of_calls() {
    let mut recording = Recording::default();
    let turn = recording.turn(user("Read it."));
    recording.reply("I'll look.", vec![output("abc"), (vec![], true)]);
    recording.reply("", vec![(vec![Part::Text("def".into()), image()], false)]);
    recording.reply("It says abc.", vec![]);
    recording.end(turn, TurnEnd::Completed);
    let turn = recording.turn(user("And b?"));
    recording.end(turn, TurnEnd::Stopped);
    let turn = recording.turn(user("Well?"));
    let failure = Failure {
        kind: FailureKind::Other,
        message: "No power.".into(),
    };
    recording.end(turn, TurnEnd::Failed(failure));

    let adoption = Adoption::new("Theirs", model(0), &Limits::default(), &small_images);
    let adoption = adoption.with_files("/theirs/1", &["plan.md", "research"]);
    let stretch = recording.adopt(adoption);
    let sent = readable(&stretch.history);
    assert!(sent[0].starts_with("Kedge: This conversation began in Theirs"));
    assert!(sent[0].contains("/theirs/1: plan.md, research."));
    assert_eq!(sent[1..3], ["User: Read it.", "Assistant: I'll look."]);
    let call = "- Read a.txt\n`their_tool` with {\"path\":\"a.txt\"}\n";
    assert_eq!(
        sent[3],
        format!(
            "Kedge: What the tools of Theirs did next:\n\n{call}It returned:\nabc\n\n{call}It \
             failed.\n\n{call}It returned:\ndef\n[An image. It's attached.] +"
        )
    );
    assert_eq!(sent[4..6], ["Assistant: It says abc.", "User: And b?"]);
    assert!(sent[6].starts_with("Kedge: "), "{}", sent[6]);
    assert_eq!(sent[7], "User: Well?");
    assert!(sent[8].contains("No power."), "{}", sent[8]);
    assert_eq!(sent.len(), 9);

    // The agent goes on with its own instructions and tools.
    let tool = ToolSpec {
        name: "read".into(),
        description: "Reads a file.".into(),
        parameters: Value::Null,
    };
    for tools in [vec![], vec![tool]] {
        let setup = Setup {
            system: "You are Kedge.".into(),
            tools: Arc::from(tools),
            limits: Limits::default(),
        };
        let request = go_on(stretch.clone(), &setup);
        assert_eq!(request.system, setup.system);
        assert_eq!(request.tools, setup.tools);
        let history = readable(&request.history);
        assert_eq!(history[..9], sent);
        assert_eq!(history[9..], ["User: Go on."]);
    }
}

/// The other program was still at work. The model must not believe that something has failed, or
/// that the user wanted it to stop.
#[test]
fn the_model_knows_what_is_unfinished() {
    let mut recording = Recording::default();
    let turn = recording.turn(user("Build it."));
    recording.reply(
        "",
        vec![(vec![Part::Text("It's still running.".into())], true)],
    );
    let Some(Record::CallEnded(ended)) = recording.records.last_mut() else {
        panic!();
    };
    ended.end = CallEnd::Unfinished;
    recording.records.push(Record::Noted {
        prompt: None,
        message: UserMessage {
            author: Author::Kedge,
            parts: vec![Part::Text("There's more of this elsewhere.".into())],
        },
        why: NoteReason::Unfinished,
    });
    recording.end(turn, TurnEnd::Unfinished);

    let limits = Limits::default();
    let adoption = Adoption::new("Theirs", model(0), &limits, &small_images);
    let sent = readable(&recording.adopt(adoption).history);
    let expected = [
        "User: Build it.",
        "Kedge: What the tools of Theirs did next:\n\n- Read a.txt\n`their_tool` with \
         {\"path\":\"a.txt\"}\nIt's still running.",
        "Kedge: There's more of this elsewhere.",
    ];
    assert_eq!(sent[1..], expected);
}

/// The first request of an agent that has adopted this, a day later.
fn go_on(stretch: Stretch, setup: &Setup) -> ModelRequest {
    let (reasons, request) = go_on_with(stretch, setup, None);
    // It gets the instructions and tools of the agent, and nothing else changes.
    assert_eq!(reasons, [StretchReason::NewTools]);
    request
}

/// The same with another model, and why there were fresh stretches.
fn go_on_with(
    stretch: Stretch,
    setup: &Setup,
    model: Option<ModelChoice>,
) -> (Vec<StretchReason>, ModelRequest) {
    let saved = Saved {
        prompts: Vec::new(),
        entries: vec![Entry {
            at: NOW,
            record: Record::StretchStarted(Box::new(stretch)),
        }],
    };
    let session = SessionId(Uuid::from_u128(1));
    let now = Timestamp(NOW.0 + 24 * 60 * 60 * 1_000);
    let (mut agent, _) = Agent::restore(session, saved, setup.clone(), 7, now).unwrap();
    let _ = agent.handle(now, Input::Release);
    let prompt = Prompt {
        id: PromptId(Uuid::from_u128(100)),
        message: user("Go on."),
        delivery: Delivery::Queue,
        model,
        extra: Value::Null,
        by: None,
    };
    let step = agent.handle(now, Input::Prompt(prompt));
    let requests = step
        .output
        .actions
        .iter()
        .filter_map(|action| match action {
            Action::Ask { request, .. } => Some(request.clone()),
            _ => None,
        });
    let requests: Vec<ModelRequest> = requests.collect();
    assert_eq!(requests.len(), 1);
    let reasons = step.records.iter().filter_map(|entry| match &entry.record {
        Record::StretchStarted(stretch) => Some(stretch.why),
        _ => None,
    });
    (reasons.collect(), requests[0].clone())
}

#[test]
fn everything_fits_in_the_budget() {
    for max_input_tokens in [64_000, 128_000, 1_000_000] {
        let mut recording = Recording::default();
        for number in 0..1_000 {
            let turn = recording.turn(user(&format!("Prompt {number}. {}", "please ".repeat(30))));
            for step in 0..5 {
                let text = format!("{number}/{step} {}", "line\n".repeat(900));
                let parts = vec![Part::Text(text), image()];
                recording.reply("Next.", vec![(parts, false)]);
            }
            recording.end(turn, TurnEnd::Completed);
        }
        let limits = Limits::default();
        let model = model(max_input_tokens);
        // A large model could take more, but all of it has to be paid for once more.
        let most = (model.context_limit() / 10 * 9).min(240_000);
        let stretch = recording.adopt(Adoption::new("Theirs", model, &limits, &small_images));
        let share = stretch.size() * 100 / most;
        assert!((33..=100).contains(&share), "{share}% of {most}");

        let sent = readable(&stretch.history);
        let images = |line: &str| line.matches(" +").count();
        assert!(sent.iter().map(|line| images(line)).sum::<usize>() <= 8);
        assert!(sent.last().unwrap().contains("999/4"), "the newest output");
        let about = sent
            .iter()
            .position(|line| line.contains("began in Theirs"));
        let about = about.unwrap();
        assert!(sent[about].contains("too long"));
        assert!(about > 0, "some older prompts");
        assert!(
            sent[..about]
                .iter()
                .all(|line| line.starts_with("User: Prompt"))
        );
        // What's in between only has the titles of the calls.
        let old = "Kedge: What the tools of Theirs did next:\n\n- Read a.txt";
        assert!(sent.iter().any(|line| line == old));
    }
}

/// It was put together for a model that takes much more. Even its first request has to fit.
#[test]
fn a_smaller_model_can_go_on_with_it() {
    let mut recording = Recording::default();
    for number in 0..100 {
        let turn = recording.turn(user(&format!("Prompt {number}")));
        for _ in 0..5 {
            recording.reply(&"words ".repeat(300), vec![output(&"line\n".repeat(900))]);
        }
        recording.end(turn, TurnEnd::Completed);
    }
    let limits = Limits::default();
    let large = Adoption::new("Theirs", model(1_000_000), &limits, &small_images);
    let stretch = recording.adopt(large);
    assert!(stretch.size() > 136_000);

    let setup = Setup {
        system: "You are Kedge.".into(),
        tools: Arc::from([]),
        limits,
    };
    let (_, request) = go_on_with(stretch, &setup, Some(model(136_000)));
    let bytes: usize = readable(&request.history).iter().map(String::len).sum();
    // Claude has a token for every 2.3 bytes.
    assert!(bytes * 10 / 23 < 136_000, "{bytes} bytes");
    assert!(bytes > 100_000, "{bytes} bytes");
}

/// It has just been made small, so it doesn't matter how old it is.
#[test]
fn it_stays_as_it_is_after_a_long_break() {
    let mut recording = Recording::default();
    for number in 0..100 {
        let turn = recording.turn(user(&format!("Prompt {number}")));
        recording.reply(&"words ".repeat(1_500), vec![output("ok")]);
        recording.end(turn, TurnEnd::Completed);
    }
    let limits = Limits::default();
    let adoption = Adoption::new("Theirs", model(1_000_000), &limits, &small_images);
    let stretch = recording.adopt(adoption);
    assert!(stretch.size() > limits.after_break);
    let sent = readable(&stretch.history);
    let setup = Setup {
        system: "You are Kedge.".into(),
        tools: Arc::from([]),
        limits,
    };
    let request = go_on(stretch, &setup);
    assert_eq!(readable(&request.history)[..sent.len()], sent);
}

#[test]
fn a_summary_stands_for_what_is_older() {
    let mut recording = Recording::default();
    recording.turn(user("Now the tests."));
    recording.reply("Done.", vec![]);
    let limits = Limits::default();
    let adoption = || Adoption::new("Theirs", model(0), &limits, &small_images);
    let stretch = recording.adopt(adoption().with_summary("  The code is written. "));
    let sent = readable(&stretch.history);
    assert!(sent[0].contains("\n\nThe code is written.\n\n"));
    assert_eq!(sent[1..], ["User: Now the tests.", "Assistant: Done."]);
    assert_eq!(stretch.summary_at, Some(0));

    // However long it is, there's room for the rest.
    let long = "word ".repeat(2_000_000);
    let stretch = recording.adopt(adoption().with_summary(&long));
    assert!(stretch.size() <= model(0).context_limit() / 10 * 9);
    let sent = readable(&stretch.history);
    assert_eq!(sent[1..], ["User: Now the tests.", "Assistant: Done."]);
}
