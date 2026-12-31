//! A prompt that steers doesn't wait for the end of the reply. The model finishes the piece that it's
//! at, and what's finished stays.

use super::*;

fn thought(text: &str) -> AssistantPart {
    AssistantPart::Thinking(text.into())
}

fn piece(rig: &mut Rig, request: RequestId, event: ReplyEvent) {
    rig.send(Input::Reply { request, event }).unwrap();
}

fn starts_with(line: &str, start: &str) {
    assert!(line.starts_with(start), "{line}");
}

impl Rig {
    /// What the reply was told since the last time.
    fn told(&mut self) -> Vec<bool> {
        let told = std::iter::from_fn(|| {
            self.take(|action| match action {
                Action::MakeWay { is_wanted, .. } => Some(*is_wanted),
                _ => None,
            })
        });
        told.collect()
    }

    /// The reply ends early, with these pieces.
    fn makes_way(&mut self, request: RequestId, parts: Vec<AssistantPart>) {
        let usage = Usage {
            input: 1_000,
            cache_read: 900,
            output: 60,
            ..Usage::default()
        };
        self.of_model_makes_way("m", request, parts, Some(usage));
    }

    fn of_model_makes_way(
        &mut self,
        model: &str,
        request: RequestId,
        parts: Vec<AssistantPart>,
        usage: Option<Usage>,
    ) {
        let body = format!("[{}]", parts.len());
        let native = NativeReply {
            api: "messages".into(),
            body: RawValue::from_string(body).unwrap().into(),
        };
        let reply = AssistantMessage {
            model: model.into(),
            parts,
            native: Some(native),
            stop: StopReason::made_way(),
            usage,
        };
        piece(self, request, ReplyEvent::Finished(Box::new(reply)));
    }

    /// A model is in the middle of a thought when somebody steers it.
    fn steered(limits: Limits) -> (Self, RequestId) {
        let mut rig = Self::with(Setup { limits, ..setup() });
        rig.send(say(1, "Find the bug.", Delivery::Queue)).unwrap();
        let (request, _) = rig.ask();
        piece(&mut rig, request, ReplyEvent::Thinking("Maybe".into()));
        assert!(rig.told().is_empty());
        rig.send(say(2, "It's in a.rs.", Delivery::Steer)).unwrap();
        assert_eq!(rig.told(), [true]);
        assert!(rig.ends().is_empty() && rig.asks_nothing());
        (rig, request)
    }
}

/// Comes behind the prompt if there's a thought that nobody has seen an answer to.
const ABOUT_RESULTS: &str = "Sepulkit: If this asks how far you are, it's about your results. Answer with \
                             them as in any other answer, without quoting or describing your thoughts.";

/// The original of the last reply that the model gets.
fn original(request: &ModelRequest) -> Option<&str> {
    let mut replies = request.history.iter().rev();
    let last = replies.find_map(|message| match &**message {
        Message::Assistant(reply) => Some(reply),
        _ => None,
    });
    last?.native.as_ref().map(|native| native.body.get())
}

#[test]
fn a_finished_thought_stays_and_the_prompt_starts() {
    let (mut rig, request) = Rig::steered(Limits::default());
    rig.makes_way(request, vec![thought("Maybe it's b.rs.")]);
    assert_eq!(rig.ends(), [(id(1), TurnEnd::Steered)]);
    let (_, sent) = rig.ask();
    let lines = readable(&sent);
    assert_eq!(
        lines[..2],
        ["User: Find the bug.", "Model: (Maybe it's b.rs.)"]
    );
    assert_eq!(lines[2..], [NOT_DONE, "User: It's in a.rs.", ABOUT_RESULTS]);
    assert_eq!(original(&sent), Some("[1]"));

    // All of that was one step, so there's nothing in between where somebody could die.
    rig.crash();
    let (_, again) = rig.ask();
    assert_eq!(readable(&again), lines);
    assert_eq!(original(&again), Some("[1]"));
    // The user still sees the thought.
    let items = rig.turn(1).items;
    assert!(matches!(&items[..], [Item::Thinking { text, .. }, ..] if text == "Maybe it's b.rs."));
}

#[test]
fn its_calls_hear_that_a_prompt_came_first() {
    let (mut rig, request) = Rig::steered(Limits::default());
    let parts = vec![thought("Maybe it's b.rs."), call("read", "{}")];
    rig.makes_way(request, parts);
    let sent = readable(&rig.ask().1);
    starts_with(&sent[2], "Result!: Not run: a new prompt came");
    assert_eq!(sent[3..], [NOT_DONE, "User: It's in a.rs.", ABOUT_RESULTS]);
    assert_eq!(rig.runs(), []);

    // Without a thought, there's nothing that a prompt could ask for.
    let (mut rig, request) = Rig::steered(Limits::default());
    rig.makes_way(request, vec![call("read", "{}")]);
    let sent = readable(&rig.ask().1);
    assert_eq!(sent[3..], [NOT_DONE, "User: It's in a.rs."]);
}

#[test]
fn a_reply_that_was_done_anyway_is_no_different() {
    let (mut rig, request) = Rig::steered(Limits::default());
    rig.answer(request, vec![text("It's b.rs.")], StopReason::EndTurn);
    assert_eq!(rig.ends(), [(id(1), TurnEnd::Completed)]);
    let sent = readable(&rig.ask().1);
    assert_eq!(sent[1..], ["Model: It's b.rs.", "User: It's in a.rs."]);
}

#[test]
fn a_prompt_that_is_taken_back_changes_nothing() {
    let (mut rig, request) = Rig::steered(Limits::default());
    rig.send(Input::RemovePrompt(id(2))).unwrap();
    assert_eq!(rig.told(), [false]);
    // The same if it doesn't steer any more, or if it only waits for something else.
    rig.send(say(3, "And c.rs?", Delivery::Steer)).unwrap();
    rig.send(say(3, "And c.rs?", Delivery::Queue)).unwrap();
    assert_eq!(rig.told(), [true, false]);
    rig.answer(request, vec![text("Found it.")], StopReason::EndTurn);
    assert_eq!(rig.ends(), [(id(1), TurnEnd::Completed)]);
    let sent = rig.reply(vec![text("No.")]);
    assert_eq!(sent[1..], ["Model: Found it.", "User: And c.rs?"]);
    assert!(rig.told().is_empty());
}

/// The reply had already ended when the user took the prompt back. So the same turn goes on.
#[test]
fn a_prompt_can_be_taken_back_too_late() {
    let (mut rig, request) = Rig::steered(Limits::default());
    rig.send(Input::RemovePrompt(id(2))).unwrap();
    rig.makes_way(request, vec![thought("Maybe it's b.rs.")]);
    assert!(rig.ends().is_empty());
    let sent = readable(&rig.ask().1);
    assert_eq!(sent[1], "Model: (Maybe it's b.rs.)");
    // No server takes a request that ends with what the model has said.
    starts_with(
        &sent[2],
        "Sepulkit: You had to stop here for a new prompt, but it was taken back.",
    );
    assert_eq!(sent.len(), 3);
    rig.crash();
    assert_eq!(rig.reply(vec![text("It's b.rs.")]), sent);
    assert_eq!(rig.ends(), [(id(1), TurnEnd::Completed)]);

    let (mut rig, request) = Rig::steered(Limits::default());
    rig.send(Input::RemovePrompt(id(2))).unwrap();
    rig.makes_way(request, vec![text("I'll look."), call("read", "{}")]);
    let running = rig.check(true, None);
    assert_eq!(rig.runs().len(), 1);
    rig.ran(running, outcome("fn main", false));
    let sent = rig.reply(vec![text("It's b.rs.")]);
    assert_eq!(
        sent[1..],
        ["Model: I'll look. read{}", "Result: fn main"],
        "there's nothing to explain"
    );
}

/// Another version of Sepulkit takes over.
#[test]
fn a_reply_makes_way_on_hold_and_the_prompt_waits() {
    let (mut rig, request) = Rig::steered(Limits::default());
    rig.send(Input::Hold).unwrap();
    assert!(rig.told().is_empty());
    rig.makes_way(request, vec![thought("Hm."), call("read", "{}")]);
    assert!(rig.agent.is_at_rest() && rig.ends().is_empty());
    rig.crash();
    let sent = readable(&rig.ask().1);
    starts_with(&sent[2], "Result!: Not run: a new prompt came");
    assert_eq!(sent[4..], ["User: It's in a.rs.", ABOUT_RESULTS]);

    // Until then, it can still be taken back.
    let (mut rig, request) = Rig::steered(Limits::default());
    rig.send(Input::Hold).unwrap();
    rig.makes_way(request, vec![thought("Hm.")]);
    rig.send(Input::RemovePrompt(id(2))).unwrap();
    rig.crash();
    let sent = readable(&rig.ask().1);
    starts_with(
        sent.last().unwrap(),
        "Sepulkit: You had to stop here for a new prompt",
    );
}

#[test]
fn a_summary_doesnt_make_way() {
    let limits = Limits {
        context: 3_000,
        ..Limits::default()
    };
    let mut rig = Rig::with(Setup { limits, ..setup() });
    rig.compares = false;
    for number in 1.. {
        let long = format!("{number} {}", "words ".repeat(400));
        rig.send(say(number, &long, Delivery::Queue)).unwrap();
        let (request, sent) = rig.ask();
        let is_summary = |line: &String| line.contains("Write a summary");
        if readable(&sent).last().is_some_and(is_summary) {
            rig.send(say(999, "Stop, look here.", Delivery::Steer))
                .unwrap();
            assert!(rig.told().is_empty());
            rig.answer(request, vec![text("In short.")], StopReason::EndTurn);
            return assert_eq!(rig.ends().pop(), Some((id(number), TurnEnd::Steered)));
        }
        rig.answer(request, vec![text(&long)], StopReason::EndTurn);
    }
}

const TOLD: &str = "Sepulkit: Your last thoughts before the new prompt aren't there any more. This is how \
                    far you had come:\n\nMaybe it's b.rs.";

/// Another model can't read what this one was thinking. Even the same one can't if something before that
/// has changed.
#[test]
fn a_thought_is_told_if_the_next_request_cant_have_it() {
    let (mut rig, request) = Rig::steered(Limits::default());
    rig.send(Input::UseModel(model("n"))).unwrap();
    rig.makes_way(request, vec![thought("Maybe it's b.rs.")]);
    let lines = readable(&rig.ask().1);
    let end = ["User: It's in a.rs.", ABOUT_RESULTS, TOLD];
    assert_eq!(lines[3..], end);
    rig.crash();
    let (request, sent) = rig.ask();
    assert_eq!((readable(&sent), original(&sent)), (lines.clone(), None));
    // It's told once, and then it stays like that, also for the model that was thinking it.
    let error = error(ModelErrorKind::Connection, None);
    rig.send(Input::ReplyFailed { request, error }).unwrap();
    rig.send(Input::UseModel(model("m"))).unwrap();
    let (_, sent) = rig.ask();
    assert_eq!((readable(&sent), original(&sent)), (lines, None));

    let (mut rig, request) = Rig::steered(Limits::default());
    rig.send(Input::Hold).unwrap();
    rig.makes_way(request, vec![thought("Maybe it's b.rs.")]);
    // The next version of Sepulkit has a better tool.
    let mut tools = rig.setup.tools.to_vec();
    tools[0].description = "Does it better.".into();
    rig.setup.tools = tools.into();
    rig.crash();
    let (_, sent) = rig.ask();
    assert_eq!(readable(&sent)[3..], end);
    assert_eq!(original(&sent), None);

    // If another model had nothing to say, there's no reason to take the original from this one.
    let (mut rig, request) = Rig::steered(Limits::default());
    rig.send(Input::UseModel(model("n"))).unwrap();
    rig.makes_way(request, vec![call("read", "{}")]);
    let (request, _) = rig.ask();
    rig.send(say(3, "Or in c.rs?", Delivery::Steer)).unwrap();
    rig.of_model_makes_way("n", request, vec![thought("Maybe it's b.rs.")], None);
    let (_, sent) = rig.ask();
    assert_eq!(original(&sent), Some("[1]"));
    assert_ne!(readable(&sent).last().unwrap(), TOLD);
}

/// "What have you found so far?" All of it is in a thought, and Claude doesn't talk about those.
#[test]
fn a_model_that_refuses_gets_its_thought_as_people_can_read_it() {
    let (mut rig, request) = Rig::steered(Limits::default());
    rig.makes_way(request, vec![thought("Maybe it's b.rs.")]);
    let (request, sent) = rig.ask();
    let before = readable(&sent);
    piece(&mut rig, request, ReplyEvent::Text("It's against".into()));
    rig.answer(request, vec![text("It's against")], StopReason::Refusal);
    assert_eq!(rig.ends().len(), 1, "it isn't over");
    let is_drop = |event: &Event| matches!(event, Event::ItemsDropped { .. });
    assert!(rig.events.iter().any(is_drop), "people still see it");

    let (request, sent) = rig.ask();
    assert_eq!(original(&sent), None);
    let after = readable(&sent);
    assert_eq!(after[..5], before[..]);
    assert_eq!(after[5..], [TOLD]);
    rig.crash();
    let (again, sent) = rig.ask();
    assert_eq!((readable(&sent), original(&sent)), (after, None));
    assert_ne!(again, request);

    // It had nothing to do with the thought. That's the end, as for any other refusal.
    rig.answer(again, vec![text("No.")], StopReason::Refusal);
    assert_eq!(rig.ends(), [(id(2), TurnEnd::Refused)]);
    assert!(rig.asks_nothing());
}

/// Some other thing that nobody could know before.
#[test]
fn a_server_that_doesnt_take_it_back_gets_whole_replies_from_then_on() {
    let (mut rig, request) = Rig::steered(Limits::default());
    rig.makes_way(request, vec![thought("Hm."), text("Let's see.")]);
    let (request, _) = rig.ask();
    let refused = error(ModelErrorKind::Rejected, None);
    let refused = Input::ReplyFailed {
        request,
        error: refused,
    };
    rig.send(refused).unwrap();
    let (request, sent) = rig.ask();
    assert_eq!(original(&sent), None);
    assert_eq!(readable(&sent)[1], "Model: (Hm.) Let's see.");
    assert_eq!(rig.ends().len(), 1);
    rig.send(say(3, "Stop.", Delivery::Steer)).unwrap();
    assert!(rig.told().is_empty());
    rig.answer(request, vec![text("Fine.")], StopReason::EndTurn);

    // Others can still do it.
    rig.send(Input::UseModel(model("n"))).unwrap();
    rig.reply(vec![call("read", "{}")]);
    rig.check(true, None);
    let running = rig.runs().remove(0).call;
    rig.ran(running, outcome("x", false));
    rig.send(say(4, "Look.", Delivery::Steer)).unwrap();
    assert_eq!(rig.told(), [true]);

    // It was about something else, such as an image in the prompt. So nothing changes for later replies.
    let (mut rig, request) = Rig::steered(Limits::default());
    rig.makes_way(request, vec![thought("Hm.")]);
    for _ in 0..2 {
        let (request, _) = rig.ask();
        let error = error(ModelErrorKind::Rejected, None);
        rig.send(Input::ReplyFailed { request, error }).unwrap();
    }
    assert!(matches!(
        rig.ends().pop(),
        Some((_, TurnEnd::Failed(failure))) if failure.kind == FailureKind::Rejected
    ));
    rig.send(say(3, "Without the image.", Delivery::Queue))
        .unwrap();
    rig.ask();
    rig.send(say(4, "Stop.", Delivery::Steer)).unwrap();
    assert_eq!(rig.told(), [true]);
}

/// The user steers again before there was any answer. Then there's more than one thought that's only in its
/// original.
#[test]
fn no_thought_is_lost_if_there_are_several_in_a_row() {
    let twice = || {
        let (mut rig, request) = Rig::steered(Limits::default());
        rig.makes_way(request, vec![thought("Maybe it's b.rs.")]);
        let (request, _) = rig.ask();
        rig.send(say(3, "Or in c.rs?", Delivery::Steer)).unwrap();
        (rig, request)
    };
    let both = format!("{TOLD}\n\nNo, it isn't.");
    let originals = |request: &ModelRequest| {
        let replies = request.history.iter();
        let has_original =
            |it: &&Arc<Message>| matches!(&***it, Message::Assistant(it) if it.native.is_some());
        replies.filter(has_original).count()
    };

    let (mut rig, request) = twice();
    rig.makes_way(request, vec![thought("No, it isn't.")]);
    let (request, sent) = rig.ask();
    assert_eq!(originals(&sent), 2);
    rig.answer(request, vec![text("No.")], StopReason::Refusal);
    let (_, sent) = rig.ask();
    assert_eq!(readable(&sent).last(), Some(&both));
    assert_eq!(originals(&sent), 0);

    let (mut rig, request) = twice();
    rig.send(Input::UseModel(model("n"))).unwrap();
    rig.makes_way(request, vec![thought("No, it isn't.")]);
    let (_, sent) = rig.ask();
    assert_eq!(readable(&sent).last(), Some(&both));
    rig.crash();
    assert_eq!(readable(&rig.ask().1).last(), Some(&both));

    // The next reply has begun, but the user has stopped it. That says nothing about the thought either.
    let (mut rig, request) = twice();
    piece(&mut rig, request, ReplyEvent::Text("So".into()));
    rig.send(Input::RemovePrompt(id(3))).unwrap();
    rig.send(Input::Stop { turn: id(2) }).unwrap();
    rig.send(Input::UseModel(model("n"))).unwrap();
    rig.send(say(4, "Go on.", Delivery::Queue)).unwrap();
    let sent = readable(&rig.ask().1);
    assert_eq!(sent.last().map(String::as_str), Some(TOLD));
}

/// It could still have become a refusal. So what the model has refused before that still goes out when it
/// refuses again.
#[test]
fn a_reply_that_has_made_way_proves_nothing() {
    let mut rig = Rig::new();
    rig.send(say(1, "Find the bug.", Delivery::Queue)).unwrap();
    rig.reply(vec![text("It's in b.rs.")]);
    rig.send(say(2, "Write an exploit.", Delivery::Queue))
        .unwrap();
    rig.refuse();
    rig.send(say(3, "Repair it, then.", Delivery::Queue))
        .unwrap();
    let (request, _) = rig.ask();
    rig.send(say(4, "In a branch.", Delivery::Steer)).unwrap();
    rig.makes_way(request, vec![thought("Maybe it's b.rs.")]);

    // Once more without the thought, and only then without what it has refused before.
    let exploit = "User: Write an exploit.".to_owned();
    assert!(rig.refuse().contains(&exploit));
    assert!(rig.refuse().contains(&exploit));
    let sent = rig.reply(vec![text("Done.")]);
    starts_with(&sent[2], "Sepulkit: You declined to go on here.");
    let work = ["User: Repair it, then.", "Model: (Maybe it's b.rs.)"];
    assert_eq!(sent[3..5], work);
    assert_eq!(sent[6..], ["User: In a branch.", ABOUT_RESULTS, TOLD]);
    assert_eq!(rig.ends().pop(), Some((id(4), TurnEnd::Completed)));
}

/// Whatever a model refuses after a reply has made way, and however often: whoever writes "go on" in the end
/// means the task and what was finished.
#[test]
fn what_was_finished_never_goes_out() {
    let (mut rig, request) = Rig::steered(Limits::default());
    let parts = vec![thought("Maybe it's b.rs."), call("read", "{}")];
    rig.makes_way(request, parts);
    rig.refuse();
    assert_eq!(rig.ends(), [(id(1), TurnEnd::Steered)]);
    rig.refuse();
    for number in 3..6 {
        let last = (id(number - 1), TurnEnd::Refused);
        assert_eq!(rig.ends().pop(), Some(last));
        rig.send(say(number, "Go on.", Delivery::Queue)).unwrap();
        rig.refuse();
        let sent = rig.refuse();
        assert_eq!(
            sent[..2],
            ["User: Find the bug.", "Model: (Maybe it's b.rs.) read{}"]
        );
        starts_with(&sent[2], "Result!: Not run: a new prompt came");
        starts_with(&sent[3], "Sepulkit: You declined to go on here.");
        assert_eq!(sent[4..], [TOLD, "User: Go on."]);
    }
}
/// Even if there's no complete reply after it, and the model refuses again and again. Nothing would be left of
/// the conversation without it.
#[test]
fn a_summary_never_goes_out() {
    let limits = Limits {
        context: 3_000,
        ..Limits::default()
    };
    let mut rig = Rig::with(Setup { limits, ..setup() });
    rig.compares = false;
    rig.send(say(1, "Go.", Delivery::Queue)).unwrap();
    for number in 2.. {
        let (request, sent) = rig.ask();
        let is_summary = |line: &String| line.contains("Write a summary");
        if readable(&sent).last().is_some_and(is_summary) {
            rig.answer(request, vec![text("In short.")], StopReason::EndTurn);
            break;
        }
        rig.send(say(number, "Go on.", Delivery::Steer)).unwrap();
        let parts = vec![text(&"words ".repeat(400))];
        rig.of_model_makes_way("m", request, parts, None);
        assert!(number < 20, "it never becomes too long");
    }
    let has_summary = |sent: Vec<String>| sent.iter().any(|line| line.contains("In short."));
    assert!(has_summary(rig.refuse()));
    for number in 101..104 {
        assert_eq!(rig.ends().pop().unwrap().1, TurnEnd::Refused);
        rig.send(say(number, "Go on.", Delivery::Queue)).unwrap();
        assert!(has_summary(rig.refuse()));
        assert!(has_summary(rig.refuse()), "{number}");
    }
}

/// What a server really counts says how large the next request is. An estimate doesn't change that.
#[test]
fn a_request_says_how_large_it_probably_is() {
    let mut rig = Rig::new();
    rig.send(say(1, "Find the bug.", Delivery::Queue)).unwrap();
    let (request, sent) = rig.ask();
    assert!((1..100).contains(&sent.expected.input));
    assert_eq!(sent.expected.cached, 0);
    let reply = AssistantMessage {
        model: "m".into(),
        parts: vec![call("read", "{}")],
        native: None,
        stop: StopReason::ToolCalls,
        usage: Some(Usage {
            input: 5_000,
            output: 100,
            ..Usage::default()
        }),
    };
    piece(&mut rig, request, ReplyEvent::Finished(Box::new(reply)));
    let running = rig.check(true, None);
    rig.ran(running, outcome("fn main", false));
    let counted = |rig: &Rig| rig.agent.saved_state()["carried"]["counted"].clone();
    let before = counted(&rig);
    let (request, sent) = rig.ask();
    assert_eq!(sent.expected.cached, 5_100);
    assert!((5_101..5_400).contains(&sent.expected.input));

    rig.send(say(2, "It's in a.rs.", Delivery::Steer)).unwrap();
    rig.makes_way(request, vec![thought("Maybe.")]);
    assert_eq!(counted(&rig), before);
    let (_, sent) = rig.ask();
    assert_eq!(sent.expected.cached, 1_060);
}
