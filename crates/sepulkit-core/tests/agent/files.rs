//! Images and recordings: which model gets them, and what happens if a server doesn't take one.

use super::*;

fn image(id: &str) -> Part {
    Part::Image {
        blob: BlobId(id.into()),
        media_type: "image/png".into(),
    }
}

fn recording(millis: Option<u64>) -> Part {
    Part::File {
        blob: BlobId("6fa1b2c3d4e5f6a7b8c9".into()),
        media_type: "audio/ogg".into(),
        millis,
    }
}

fn hearing(name: &str) -> ModelChoice {
    ModelChoice {
        accepts_audio: true,
        ..model(name)
    }
}

fn with(text: &str, parts: Vec<Part>) -> ToolOutcome {
    let mut outcome = outcome(text, false);
    outcome.parts.extend(parts);
    outcome
}

impl Rig {
    fn fail(&mut self, kind: ModelErrorKind) -> Vec<String> {
        let (request, sent) = self.ask();
        let error = error(kind, None);
        self.send(Input::ReplyFailed { request, error }).unwrap();
        readable(&sent)
    }
}

#[test]
fn a_model_that_cant_hear_is_told_how_to_ask_one_that_can() {
    let mut rig = Rig::new();
    rig.send(Input::UseModel(hearing("m"))).unwrap();
    rig.send(say(1, "What is it?", Delivery::Queue)).unwrap();
    rig.step("{}", with("a.ogg", vec![recording(Some(156_400))]));
    let sent = rig.reply(vec![text("A bell.")]);
    assert_eq!(sent[2], "Result: a.ogg (recording)");

    rig.send(Input::UseModel(model("deaf"))).unwrap();
    rig.send(say(2, "And now?", Delivery::Queue)).unwrap();
    let sent = rig.reply(vec![text("I can't tell.")]);
    assert_eq!(
        sent[2],
        "Result: a.ogg [A recording, 2:36 min. You can't hear it, but other models can. To ask a model \
         about it, run `sepulkit ask --attach 6fa1b2c3d4e5 'QUESTION'` in your shell.]"
    );

    // It's still there for the first one, also after a restart.
    rig.crash();
    rig.send(Input::UseModel(hearing("m"))).unwrap();
    rig.send(say(3, "Again?", Delivery::Queue)).unwrap();
    assert_eq!(
        rig.reply(vec![text("Yes.")])[2],
        "Result: a.ogg (recording)"
    );
}

/// A newer version may know more kinds.
#[test]
fn nobody_gets_a_file_of_an_unknown_kind() {
    let mut rig = Rig::new();
    rig.send(Input::UseModel(hearing("m"))).unwrap();
    rig.send(say(1, "Read it.", Delivery::Queue)).unwrap();
    let paper = Part::File {
        blob: BlobId("00".into()),
        media_type: "application/pdf".into(),
        millis: None,
    };
    rig.step("{}", with("a.pdf", vec![paper]));
    let sent = rig.reply(vec![text("Hm.")]);
    assert_eq!(
        sent[2],
        "Result: a.pdf [A file. This version of Sepulkit can't give it to you.]"
    );
}

#[test]
fn recordings_count_only_where_they_are_heard() {
    let hour = 3_600_000;
    let used = |model: ModelChoice| {
        let mut rig = Rig::new();
        rig.send(Input::UseModel(model)).unwrap();
        rig.send(say(1, "What is it?", Delivery::Queue)).unwrap();
        rig.step("{}", with("a.ogg", vec![recording(Some(hour))]));
        rig.agent.context().used
    };
    let heard = used(hearing("m")) - used(model("m"));
    assert_eq!(heard, 20 * 3_600);
}

/// `read` and the app had nothing against it, but the server has. That mustn't end the work, and the agent
/// has to know why.
#[test]
fn what_a_server_rejects_goes_out_and_the_agent_hears_why() {
    let mut rig = Rig::new();
    rig.send(say(1, "Look.", Delivery::Queue)).unwrap();
    rig.step("{\"a\":1}", with("old", vec![image("01")]));
    rig.step("{\"a\":2}", with("new", vec![image("02")]));
    let sent = rig.fail(ModelErrorKind::Rejected);
    assert_eq!(
        [&*sent[2], &*sent[4]],
        ["Result: old (image)", "Result: new (image)"]
    );

    let (request, again) = rig.ask();
    let lines = readable(&again);
    // A server has already taken the old one.
    assert_eq!(lines[..4], sent[..4]);
    assert_eq!(lines[4], "Result: new");
    assert!(
        lines[5].starts_with("Sepulkit: The server of your model has rejected the last request.")
            && lines[5].contains("This is what happened: Rejected If"),
        "{}",
        lines[5]
    );
    assert_eq!(lines.len(), 6);
    // A crash changes nothing about that.
    rig.crash();
    assert_eq!(readable(&rig.ask().1), lines);
    rig.answer(request, vec![text("late")], StopReason::EndTurn);

    // The user sees both.
    let items = rig.turn(1).items;
    let is_note =
        |item: &Item| matches!(item, Item::Note { why, .. } if *why == NoteReason::WentOut);
    assert_eq!(items.iter().filter(|item| is_note(item)).count(), 1);
}

/// The first model never got the recording, and had nothing against the image.
#[test]
fn another_server_may_mind_what_is_old() {
    let mut rig = Rig::new();
    rig.send(say(1, "Look.", Delivery::Queue)).unwrap();
    rig.step("{}", with("old", vec![image("01"), recording(None)]));
    rig.reply(vec![text("A cat.")]);
    rig.send(Input::UseModel(hearing("other"))).unwrap();
    rig.send(say(2, "And what does it say?", Delivery::Queue))
        .unwrap();
    let sent = rig.fail(ModelErrorKind::Rejected);
    assert_eq!(sent[2], "Result: old (image) (recording)");
    let sent = rig.reply(vec![text("I don't know.")]);
    assert_eq!(sent[2], "Result: old");
    assert!(sent[5].starts_with("Sepulkit: The server of your model has rejected"));
}

/// Before the first one has said that, the user has chosen another model. That one gets its chance.
#[test]
fn what_a_model_rejects_says_nothing_about_the_next_one() {
    for kind in [
        ModelErrorKind::Rejected,
        ModelErrorKind::NotAllowed,
        ModelErrorKind::NoModel,
        ModelErrorKind::TooManyBytes,
        ModelErrorKind::InputTooLong,
        ModelErrorKind::Unavailable,
        ModelErrorKind::Protocol,
    ] {
        let mut rig = Rig::new();
        rig.send(say(1, "Look.", Delivery::Queue)).unwrap();
        rig.step("{}", with("new", vec![image("01")]));
        rig.send(Input::UseModel(model("other"))).unwrap();
        let sent = rig.fail(kind);
        assert_eq!(rig.ends(), []);
        let (_, again) = rig.ask();
        assert_eq!((again.model.as_str(), readable(&again)), ("other", sent));
    }
}

#[test]
fn a_message_without_anything_else_still_says_something() {
    let mut rig = Rig::new();
    let Input::Prompt(mut prompt) = say(1, "", Delivery::Queue) else {
        unreachable!("it's a prompt");
    };
    prompt.message.parts = vec![image("01")];
    rig.send(Input::Prompt(prompt)).unwrap();
    assert_eq!(rig.fail(ModelErrorKind::Rejected), ["User: (image)"]);
    let sent = rig.fail(ModelErrorKind::Rejected);
    assert_eq!(
        sent[0],
        "User: [What was here was rejected by the server of the model.]"
    );

    // Then it wasn't about that, and everything is as it always was.
    let failure = Failure {
        kind: FailureKind::Rejected,
        message: "Rejected".into(),
    };
    assert_eq!(rig.ends(), [(id(1), TurnEnd::Failed(failure))]);
    rig.send(Input::Resume { turn: id(1) }).unwrap();
    rig.reply(vec![text("Ah.")]);
    let items = rig.turn(1).items;
    let is_repaired = |item: &Item| matches!(item, Item::FreshStretch { why, .. } if *why == StretchReason::Repair);
    assert!(items.iter().any(is_repaired), "{items:?}");
}

/// The model only had a text in its place, so that can't be the reason.
#[test]
fn what_a_model_never_got_isnt_the_reason() {
    let mut rig = Rig::new();
    rig.send(say(1, "What is it?", Delivery::Queue)).unwrap();
    rig.step("{}", with("a.ogg", vec![recording(None)]));
    let sent = rig.fail(ModelErrorKind::Rejected);
    assert!(sent[2].starts_with("Result: a.ogg [A recording. You can't hear it"));
    assert_eq!(rig.ends().len(), 1);
}

#[test]
fn what_a_command_has_asked_counts_for_the_turn() {
    let used = |output| Usage {
        output,
        ..Usage::default()
    };
    let spend = |rig: &mut Rig, output| {
        let (call, model) = (None, "gpt-6.3-astra".into());
        let usage = used(output);
        rig.send(Input::Spent { call, model, usage }).unwrap();
    };
    let shown = |rig: &Rig| {
        let shown = rig.events.iter().filter_map(|event| match event {
            Event::UsageChanged { usage, .. } => Some(usage.output),
            _ => None,
        });
        shown.collect::<Vec<_>>()
    };
    let mut rig = Rig::new();
    rig.send(say(1, "go", Delivery::Queue)).unwrap();
    rig.reply(vec![call("shell", "{}")]);
    let call = rig.check(false, None);
    spend(&mut rig, 5);
    rig.ran(call, outcome("a bell", false));
    assert_eq!(shown(&rig), [5]);
    let (request, sent) = rig.ask();
    // The conversation only has what the command has said.
    assert_eq!(readable(&sent)[2..], ["Result: a bell"]);
    let error = error(ModelErrorKind::SignInNeeded, None);
    rig.send(Input::ReplyFailed { request, error }).unwrap();

    // Something in the background can ask when no turn is running. If the turn goes on, it still knows.
    spend(&mut rig, 7);
    assert_eq!(rig.turn(1).head.usage, used(12));
    rig.crash();
    rig.send(Input::Resume { turn: id(1) }).unwrap();
    spend(&mut rig, 1);
    assert_eq!(shown(&rig), [13]);
    assert_eq!(rig.turn(1).head.usage, used(13));
}
