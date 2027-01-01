//! Going on with a conversation that another program has recorded.

use std::{collections::BTreeMap, sync::Arc};

use sepulkit_core::{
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
            work: None,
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
                background: None,
                instructions: Vec::new(),
                left_out: LeftOut::default(),
            }));
        }
    }

    /// A call of a tool that asks the user something.
    fn ask(&mut self, question: &str, answer: &str) {
        self.reply("Let me ask.", vec![output(answer)]);
        let Some(Record::Replied { reply, .. }) = self.records.iter_mut().nth_back(2) else {
            panic!("two records follow after it");
        };
        let Some(AssistantPart::ToolCall(call)) = reply.parts.last_mut() else {
            panic!("it has a call");
        };
        call.name = "ask".into();
        call.arguments = question.into();
    }

    fn adopt(&self, mut adoption: Adoption) -> Stretch {
        for record in self.records.iter().rev().cloned() {
            adoption.add(Entry { at: NOW, record });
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
                Part::Image { .. } | Part::File { .. } => "+",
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
    assert!(sent[0].starts_with("Sepulkit: This conversation began in Theirs"));
    assert!(sent[0].contains("/theirs/1: plan.md, research."));
    assert_eq!(sent[1..3], ["User: Read it.", "Assistant: I'll look."]);
    let call = "- Read a.txt\n`their_tool` with {\"path\":\"a.txt\"}\n";
    assert_eq!(
        sent[3],
        format!(
            "Sepulkit: What the tools of Theirs did next:\n\n{call}It returned:\nabc\n\n{call}It \
             failed.\n\n{call}It returned:\ndef\n[An image. It's attached.] +"
        )
    );
    assert_eq!(sent[4..6], ["Assistant: It says abc.", "User: And b?"]);
    assert!(sent[6].starts_with("Sepulkit: "), "{}", sent[6]);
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
            system: "You are Sepulkit.".into(),
            trust: Default::default(),
            tools: Arc::from(tools),
            earlier: Arc::default(),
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
            author: Author::Sepulkit,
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
        "Sepulkit: What the tools of Theirs did next:\n\n- Read a.txt\n`their_tool` with \
         {\"path\":\"a.txt\"}\nIt's still running.",
        "Sepulkit: There's more of this elsewhere.",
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
        alive: Vec::new(),
    };
    let session = SessionId(Uuid::from_u128(1));
    let now = Timestamp(NOW.0 + 24 * 60 * 60 * 1_000);
    let (mut agent, _) = Agent::restore(session, saved, setup.clone(), 7, now).unwrap();
    let _ = agent.handle(now, Input::Release);
    let prompt = Prompt {
        id: PromptId(Uuid::from_u128(100)),
        message: user("Go on."),
        delivery: Delivery::Queue,
        ended: None,
        silent: None,
        missing: None,
        model,
        extra: Value::Null,
        work: None,
        from_agent: false,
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
        let (prompts, notes): (Vec<_>, Vec<_>) = sent[..about]
            .iter()
            .partition(|line| line.starts_with("User: Prompt"));
        assert!(prompts[0].starts_with("User: Prompt 0."));
        assert!(prompts.len() > 40, "{}", prompts.len());
        // There are too many, so only the first ones and the last ones are there. But a large model has at least
        // the beginning of each one.
        let there = sent.iter().filter(|line| line.starts_with("User: Prompt"));
        let expected = match 1_000 - there.count() {
            0 => "Some of the user's next prompts are cut.".to_owned(),
            missing => format!(" {missing} others are missing."),
        };
        assert!(
            notes.len() == 1 && notes[0].contains(&expected),
            "{notes:?}{expected}"
        );
        assert_eq!(expected.contains("cut"), max_input_tokens == 1_000_000);
        // What's in between only has the titles of the calls.
        let old = "Sepulkit: What the tools of Theirs did next:\n\n- Read a.txt";
        assert!(sent.iter().any(|line| line == old));
    }
}

/// This is what most conversations are. Nobody writes a summary of them before the agent goes on, so
/// what's missing here is gone for good.
#[test]
fn what_the_user_has_said_is_never_too_old() {
    const RULE: &str = "Use UTC for all charts.";
    let limits = Limits::default();
    let long = "lorem ipsum ".repeat(390); // 2,000 tokens
    for is_long_reply in [false, true] {
        // A log that somebody pastes long ago, or at the very end.
        for (paste, place) in [(0, 0), (1_000_000, 100), (1_000_000, 399)] {
            let mut recording = Recording::default();
            for number in 0..400 {
                let mut prompt = match number {
                    0 => RULE.to_owned(),
                    _ => format!("Now chart number {number}."),
                };
                if number == place && paste > 0 {
                    prompt += &format!("\n{}", "2026-12-29 ERROR\n".repeat(paste / 17));
                }
                let turn = recording.turn(user(&prompt));
                let (reply, result) = match is_long_reply {
                    true => (long.as_str(), "ok"),
                    false => ("Done.", long.as_str()),
                };
                recording.reply(reply, vec![output(result)]);
                recording.end(turn, TurnEnd::Completed);
            }
            let adoption = Adoption::new("Theirs", model(0), &limits, &small_images);
            let stretch = recording.adopt(adoption);
            assert!(stretch.size() <= 180_000, "{}", stretch.size());
            let sent = readable(&stretch.history);
            let prompts = sent.iter().filter(|line| line.starts_with("User: "));
            assert_eq!(prompts.count(), 400);
            assert!(sent.contains(&format!("User: {RULE}")));
            for number in 1..400 {
                let start = format!("User: Now chart number {number}.");
                assert!(sent.iter().any(|line| line.starts_with(&start)), "{start}");
            }
        }
    }
}

/// The last steps have everything, even if that's more than there's room for. But then, only they get
/// shorter.
#[test]
fn large_last_steps_leave_the_prompts_alone() {
    let mut recording = Recording::default();
    for number in 0..100 {
        let turn = recording.turn(user(&format!("Now chart number {number}.")));
        recording.reply("Done.", vec![output("ok")]);
        recording.end(turn, TurnEnd::Completed);
    }
    let turn = recording.turn(user("Read everything."));
    for _ in 0..2 {
        let results = (0..14).map(|_| output(&"line\n".repeat(4_000)));
        recording.reply("I'll look.", results.collect());
    }
    recording.end(turn, TurnEnd::Completed);
    let (limits, model) = (Limits::default(), model(136_000));
    let most = model.context_limit() / 10 * 9;
    let stretch = recording.adopt(Adoption::new("Theirs", model, &limits, &small_images));
    assert!(stretch.size() <= most, "{}", stretch.size());
    let sent = readable(&stretch.history);
    let prompts = sent.iter().filter(|line| line.starts_with("User: "));
    assert_eq!(prompts.count(), 101);
}

/// What somebody has pasted long ago only gets what's free, and never takes room from the last steps.
#[test]
fn old_pastes_leave_the_last_steps_alone() {
    let limits = Limits::default();
    for length in 0..40 {
        let mut recording = Recording::default();
        for number in 0..300 {
            let mut prompt = format!("Now chart number {number}.");
            if number < 2 {
                prompt += &"2026-12-29 ERROR\n".repeat(5_000);
            }
            let turn = recording.turn(user(&prompt));
            recording.reply(&"words ".repeat(300 + 5 * length), vec![output("ok")]);
            recording.end(turn, TurnEnd::Completed);
        }
        let turn = recording.turn(user("Read everything."));
        // Together, that's nearly as much as the part that has everything may have.
        for _ in 0..34 {
            recording.reply("", vec![output(&"line\n".repeat(1_600))]);
        }
        recording.end(turn, TurnEnd::Completed);
        let large = model(1_000_000);
        let stretch = recording.adopt(Adoption::new("Theirs", large, &limits, &small_images));
        assert!(stretch.size() <= 240_000, "{}", stretch.size());
        let sent = readable(&stretch.history);
        assert!(sent.last().unwrap().len() > 34 * 8_000);
        let is_shorter =
            |line: &&String| line.contains(" left out. To read it, run `sepulkit said ");
        let shorter = sent.iter().filter(is_shorter);
        assert_eq!(shorter.count(), 2, "only what was pasted");
    }
}

/// A decision isn't always a sentence of its own. All of these are from before everything that's still
/// there, except for the last ones.
#[test]
fn what_the_user_has_said_keeps_its_meaning() {
    let mut recording = Recording::default();
    let lines = |lines: &[&str]| {
        let long = "lorem ipsum ".repeat(390); // 2,000 tokens
        format!("{long}\n{}", lines.join("\n"))
    };
    for block in ["old", "new"] {
        // A question, and a short answer to it in the next turn.
        let turn = recording.turn(user(&format!("Draw the {block} charts.")));
        let asked = lines(&["There are two time zones.", "Should I use UTC?"]);
        recording.reply(&asked, vec![]);
        recording.reply("", vec![output("ok")]);
        recording.end(turn, TurnEnd::Completed);
        let turn = recording.turn(user("Yes."));
        recording.reply(&lines(&["Done."]), vec![]);
        recording.end(turn, TurnEnd::Completed);
        // There's no question here.
        let turn = recording.turn(user("And larger."));
        recording.end(turn, TurnEnd::Completed);
        // The agent goes on after its question, until the user stops it to answer.
        let turn = recording.turn(user("And the title?"));
        recording.reply(&lines(&["Should it be bold?"]), vec![output("ok")]);
        recording.end(turn, TurnEnd::Stopped);
        let turn = recording.turn(user("Not bold."));
        // The user has a choice in the middle of a turn, and says more than a word.
        let which = "Which format?\n- PNG\n- SVG";
        let answer = format!("SVG, because of {}", "this and that and ".repeat(20));
        recording.ask(which, &format!("Answer: {answer}"));
        // Nobody has answered this one.
        recording.ask("Which color?", "No answer.");
        recording.reply(&lines(&["Done."]), vec![]);
        recording.end(turn, TurnEnd::Completed);
        let turn = recording.turn(user("Now rewrite everything in C."));
        recording.reply("I'll begin.", vec![output("ok")]);
        recording.end(turn, TurnEnd::Stopped);
        if block == "old" {
            for number in 0..200 {
                let turn = recording.turn(user(&format!("Now chart number {number}.")));
                recording.reply(&lines(&["Done."]), vec![output("ok")]);
                recording.end(turn, TurnEnd::Completed);
            }
        }
    }
    let answered = |call: &ToolCall, result: &str| {
        let answer = result.strip_prefix("Answer: ")?;
        (call.name == "ask").then(|| (call.arguments.clone(), answer.to_owned()))
    };
    let limits = Limits::default();
    let adoption = Adoption::new("Theirs", model(0), &limits, &small_images);
    let stretch = recording.adopt(adoption.with_questions(&answered));
    let sent = readable(&stretch.history);

    let asked = "Sepulkit: Before the user's next prompt, you had asked:\n";
    let answer = format!("User: SVG, because of {}", "this and that and ".repeat(20));
    let old = [
        "User: Draw the old charts.",
        &format!("{asked}There are two time zones.\nShould I use UTC?"),
        "User: Yes.",
        "User: And larger.",
        "User: And the title?",
        "Sepulkit: The user stopped you here. Don't go on with this unless they ask for it.",
        &format!("{asked}Should it be bold?"),
        "User: Not bold.",
        &format!("{asked}Which format?\n- PNG\n- SVG"),
        &answer,
        "User: Now rewrite everything in C.",
        "Sepulkit: The user stopped you here. Don't go on with this unless they ask for it.",
        "User: Now chart number 0.",
    ];
    assert_eq!(sent[..old.len()], old, "\n{}", sent[..old.len()].join("\n"));

    // An agent can look up what's missing later. For that, all of it has to know its turn, also an answer.
    let (mut said, mut turn) = (Vec::new(), None);
    for record in &recording.records {
        match record {
            Record::TurnStarted {
                turn: this,
                message,
                ..
            } => {
                turn = Some(*this);
                said.push((message.parts.clone(), *this));
            }
            Record::CallEnded(ended) => {
                if let [Part::Text(text)] = &*ended.parts
                    && let Some(answer) = text.strip_prefix("Answer: ")
                {
                    said.push((vec![Part::Text(answer.into())], turn.unwrap()));
                }
            }
            _ => {}
        }
    }
    let of_user = stretch.history.iter().enumerate();
    let of_user = of_user.filter_map(|(place, message)| match &**message {
        Message::User(message) if message.author == Author::User => Some((place, &message.parts)),
        _ => None,
    });
    let of_user: Vec<_> = of_user.collect();
    assert_eq!(of_user.len(), stretch.sayings.len());
    for ((place, parts), saying) in of_user.iter().zip(&stretch.sayings) {
        assert_eq!(*place, saying.place);
        let is_it = said.contains(&((*parts).clone(), saying.origin.turn));
        assert!(is_it, "{parts:?} is from another turn");
    }
    let numbers = stretch.sayings.iter().map(|saying| saying.origin.number);
    assert!(numbers.is_sorted());

    // In the part that's still there, everything is in its place.
    let start = |line: &String| line.chars().take(60).collect::<String>();
    let new = sent
        .iter()
        .position(|line| line == "User: Draw the new charts.");
    let new: Vec<String> = sent[new.unwrap() + 1..].iter().map(start).collect();
    let call = "Sepulkit: What the tools of Theirs did next:\n\n- Read a.txt\n`";
    let expected = [
        "Assistant: lorem ipsum lorem ipsum lorem ipsum lorem ipsum l",
        call,
        "User: Yes.",
        "Assistant: lorem ipsum lorem ipsum lorem ipsum lorem ipsum l",
        "User: And larger.",
        "User: And the title?",
        "Assistant: lorem ipsum lorem ipsum lorem ipsum lorem ipsum l",
        call,
        "Sepulkit: The user stopped you here. Don't go on with this u",
        "User: Not bold.",
        "Assistant: Let me ask.",
        "Sepulkit: Before the user's next prompt, you had asked:\nWhic",
        "User: SVG, because of this and that and this and that and th",
        "Assistant: Let me ask.",
        "Sepulkit: What the tools of Theirs did next:\n\n- Read a.txt\n`",
        "Assistant: lorem ipsum lorem ipsum lorem ipsum lorem ipsum l",
        "User: Now rewrite everything in C.",
        "Assistant: I'll begin.",
        call,
        "Sepulkit: The user stopped you here. Don't go on with this u",
    ];
    assert_eq!(new, expected, "\n{}", new.join("\n"));
}

/// Where the part begins that has all steps depends on sizes. If that's between a question and its
/// answer, a note says what the question was.
#[test]
fn an_answer_is_never_without_its_question() {
    let limits = Limits::default();
    let mut noted = 0;
    for length in 1..=40 {
        let mut recording = Recording::default();
        for number in 0..200 {
            let turn = recording.turn(user(&format!("Yes, {number}.")));
            let words = "lorem ipsum ".repeat(300 + length);
            recording.reply(&format!("{words}\nReally, {number}?"), vec![output("ok")]);
            recording.end(turn, TurnEnd::Completed);
        }
        let stretch = recording.adopt(Adoption::new("Theirs", model(0), &limits, &small_images));
        let sent = readable(&stretch.history);
        for number in 1..200 {
            let answer = sent
                .iter()
                .position(|line| *line == format!("User: Yes, {number}."));
            let mut before = sent[..answer.unwrap()].iter().rev();
            let question = format!("\nReally, {}?", number - 1);
            let is_note = |line: &&String| line.starts_with("Sepulkit: What the tools");
            let before = before.find(|line| !is_note(line)).unwrap();
            assert!(before.ends_with(&question), "{number}: {before}");
        }
        let about = sent
            .iter()
            .position(|line| line.starts_with("Sepulkit: This"));
        let recent = sent[about.unwrap()..].iter();
        noted += recent
            .filter(|line| line.contains("you had asked:"))
            .count();
    }
    assert!((1..=40).contains(&noted), "{noted}");
}

/// The oldest steps make room for what the user has said. Only their titles are lost.
#[test]
fn prompts_that_say_a_lot_get_more_room() {
    let limits = Limits::default();
    let adopt = |length: usize| {
        let mut recording = Recording::default();
        for number in 0..150 {
            let text = format!("{number}: {}", "please ".repeat(length / 7));
            let turn = recording.turn(user(&text));
            for _ in 0..4 {
                recording.reply(&"words ".repeat(300), vec![output("ok")]);
            }
            recording.end(turn, TurnEnd::Completed);
        }
        let stretch = recording.adopt(Adoption::new("Theirs", model(0), &limits, &small_images));
        assert!(stretch.size() <= 180_000, "{}", stretch.size());
        readable(&stretch.history)
    };
    let whole = |sent: &[String]| {
        let is_whole = |line: &&String| line.starts_with("User: ") && !line.contains("left out");
        sent.iter().filter(is_whole).count()
    };
    let sent = adopt(500);
    assert_eq!(whole(&sent), 150);
    let about = |sent: &[String]| {
        sent.iter()
            .position(|line| line.starts_with("Sepulkit: This"))
    };
    assert!(
        about(&sent) > Some(50),
        "most of them are from before the rest"
    );
    // Now they're too long, and all of the same length. So each of the older ones is cut.
    let sent = adopt(3_000);
    let older = &sent[..about(&sent).unwrap()];
    assert!((100..150).contains(&older.len()), "{}", older.len());
    assert_eq!(whole(older), 0);
    let prompts = older.iter().filter(|line| line.starts_with("User: "));
    let shortest = prompts.map(String::len).min();
    assert!(shortest > Some(600), "{shortest:?}");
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
        system: "You are Sepulkit.".into(),
        trust: Default::default(),
        tools: Arc::from([]),
        earlier: Arc::default(),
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
        system: "You are Sepulkit.".into(),
        trust: Default::default(),
        tools: Arc::from([]),
        earlier: Arc::default(),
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
