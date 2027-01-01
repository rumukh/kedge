//! How long a conversation gets, and what happens then.

use super::*;

/// As the models are at the moment.
fn claude() -> ModelChoice {
    model("claude-opus-5.6")
}

fn gpt(long_context: Option<bool>) -> ModelChoice {
    ModelChoice {
        max_input_tokens: 872_000,
        price_step: Some(272_000),
        long_context,
        ..ModelChoice::unknown("gpt-6-sol")
    }
}

/// A token for every 2.3 bytes with Claude, and for every 3.6 with GPT. With base64, it's a lot more.
/// That's `#` here.
fn count(request: &ModelRequest) -> u64 {
    let length = |text: &str| text.len() + 2 * text.matches('#').count();
    let parts = |parts: &[Part]| -> usize {
        let sizes = parts.iter().map(|part| match part {
            Part::Text(text) => length(text),
            Part::Image { .. } | Part::File { .. } => 4_000,
        });
        sizes.sum()
    };
    let tools = serde_json::to_string(&*request.tools).unwrap();
    let mut bytes = request.system.len() + tools.len();
    for message in &request.history {
        bytes += match &**message {
            Message::User(message) => parts(&message.parts),
            Message::ToolResult(result) => parts(&result.parts),
            Message::Assistant(reply) => {
                let sizes = reply.parts.iter().map(|part| match part {
                    AssistantPart::Text(text) => length(text),
                    AssistantPart::ToolCall(call) => call.arguments.len(),
                    AssistantPart::Thinking(_) => 0,
                });
                sizes.sum()
            }
        };
    }
    let bytes_for_ten = if request.model.starts_with("claude") {
        23
    } else {
        36
    };
    bytes as u64 * 10 / bytes_for_ten
}

fn wants_summary(request: &ModelRequest) -> bool {
    let last = readable(request).pop().unwrap();
    last.contains("Write a summary that replaces everything")
}

/// A request, and how large it is for the server.
struct Asked {
    id: RequestId,
    request: ModelRequest,
    size: u64,
}

/// The next try may come after a minute.
fn fail(rig: &mut Rig, asked: &Asked, kind: ModelErrorKind) {
    let error = error(kind, Some(60));
    let request = asked.id;
    rig.send(Input::ReplyFailed { request, error }).unwrap();
}

impl Rig {
    /// With this model and a prompt.
    fn at_work(model: ModelChoice) -> Self {
        let mut rig = Self::new();
        rig.compares = false;
        rig.send(Input::UseModel(model)).unwrap();
        rig.send(say(1, "Find the bug.", Delivery::Queue)).unwrap();
        rig
    }

    fn asked(&mut self) -> Asked {
        let (id, request) = self.ask();
        let size = count(&request);
        Asked { id, request, size }
    }

    fn reply_to(&mut self, asked: &Asked, parts: Vec<AssistantPart>) {
        self.think_and_reply(asked, parts, 0);
    }

    /// Our estimate thinks that this much thinking counts, but the server doesn't.
    fn think_and_reply(&mut self, asked: &Asked, parts: Vec<AssistantPart>, thinking: usize) {
        let body = format!("\"{}\"", "t".repeat(thinking));
        let native = (thinking > 0).then(|| NativeReply {
            api: "x".into(),
            body: Arc::from(RawValue::from_string(body).unwrap()),
        });
        let is_call = |part: &AssistantPart| matches!(part, AssistantPart::ToolCall(_));
        let stop = match parts.iter().any(is_call) {
            true => StopReason::ToolCalls,
            false => StopReason::EndTurn,
        };
        let reply = AssistantMessage {
            model: asked.request.model.clone(),
            parts,
            native,
            stop,
            usage: Some(Usage {
                input: asked.size,
                output: 100,
                ..Usage::default()
            }),
        };
        let event = ReplyEvent::Finished(Box::new(reply));
        let request = asked.id;
        self.send(Input::Reply { request, event }).unwrap();
    }

    /// The only command of the last reply.
    fn runs_with(&mut self, output: ToolOutcome) {
        let running = self.check(false, None);
        self.ran(running, output);
    }

    /// One command with this output. Returns how large the request was.
    fn run(&mut self, number: u64, output: &str) -> u64 {
        let asked = self.asked();
        let arguments = format!("{{\"n\":{number}}}");
        self.reply_to(&asked, vec![call("shell", &arguments)]);
        self.runs_with(outcome(output, false));
        asked.size
    }

    /// Goes on until the conversation has this many tokens.
    fn fill(&mut self, tokens: u64, output: &str) {
        for number in 0.. {
            if self.run(number, output) >= tokens {
                return;
            }
        }
    }

    /// The user stops the agent and goes on with this model, of which no request may have more
    /// tokens than this. Returns the first request that isn't for a summary, and whether there was
    /// one for a summary before.
    fn go_on_with(&mut self, next: &ModelChoice, most: u64) -> (Asked, bool) {
        let turn = self.agent.turn().unwrap();
        self.send(Input::Stop { turn }).unwrap();
        self.actions.clear();
        assert_eq!(self.stretches(), []);

        self.send(Input::UseModel(next.clone())).unwrap();
        self.send(say(2, "Go on, please.", Delivery::Queue))
            .unwrap();
        let mut is_summarised = false;
        loop {
            let asked = self.asked();
            assert!(asked.size <= most, "{} for {next:?}", asked.size);
            if !wants_summary(&asked.request) {
                return (asked, is_summarised);
            }
            assert!(!is_summarised, "one summary is enough");
            is_summarised = true;
            let messages = asked.request.history.len();
            assert_eq!(messages, 1, "it doesn't get everything again");
            assert_eq!(asked.request.asked, [], "that's another conversation");
            self.reply_to(&asked, vec![text("Nearly done.")]);
        }
    }

    /// All but the first one. Images and recordings are counted together.
    pub fn stretches(&self) -> Vec<(StretchReason, u32, u32, bool)> {
        let items = self.events.iter().filter_map(|event| match event {
            Event::ItemAdded {
                item:
                    Item::FreshStretch {
                        why,
                        cleared,
                        images,
                        recordings,
                        summarised,
                    },
                ..
            } => Some((*why, *cleared, images + recordings, *summarised)),
            _ => None,
        });
        items.collect()
    }
}

#[test]
fn how_long_a_conversation_gets_depends_on_the_model() {
    let limit = |max_input_tokens, price_step, long_context| {
        let choice = ModelChoice {
            max_input_tokens,
            price_step,
            long_context,
            ..ModelChoice::unknown("m")
        };
        (choice.context_limit(), choice.has_long_context())
    };
    // 80% if long requests don't cost more.
    assert_eq!(limit(1_000_000, None, None), (800_000, false));
    assert_eq!(limit(1_000_000, None, Some(true)), (800_000, false));
    assert_eq!(limit(136_000, None, None), (108_800, false));
    // Otherwise it stays below the step, unless the user wants something else.
    assert_eq!(limit(872_000, Some(272_000), None), (244_800, true));
    assert_eq!(limit(872_000, Some(272_000), Some(false)), (244_800, true));
    assert_eq!(limit(872_000, Some(272_000), Some(true)), (697_600, true));
    assert_eq!(limit(936_000, Some(100_000), None), (90_000, true));
    // Here, both are the same.
    assert_eq!(limit(272_000, Some(272_000), None), (217_600, false));
    assert_eq!(limit(0, None, None), (200_000, false));
}

/// It once happened after 45 calls, because the limit was 200,000 tokens for every model.
#[test]
fn a_large_model_gets_everything_for_a_long_time() {
    let mut rig = Rig::at_work(claude());
    let output = "x".repeat(10_350); // 4,500 tokens
    for number in 0..45 {
        rig.run(number, &output);
    }
    assert_eq!(rig.stretches(), []);
    assert_eq!(rig.agent.context().limit, 800_000);

    let mut before = 0;
    let mut steps = 45;
    while rig.stretches().is_empty() {
        steps += 1;
        before = rig.run(steps, &output);
    }
    assert!((780_000..=800_000).contains(&before), "{before}");
    let next = rig.asked();
    // Outputs were all there was to clear.
    let [(why, cleared, 0, false)] = rig.stretches()[..] else {
        panic!("{:?}", rig.stretches());
    };
    assert_eq!(why, StretchReason::Full);
    // All of it has to be paid for once more, so it isn't much. But it's more than a few steps.
    assert!((100_000..=130_000).contains(&next.size), "{}", next.size);
    let kept = readable(&next.request)
        .iter()
        .filter(|it| it.len() > 10_000)
        .count() as u64;
    assert!((20..=30).contains(&kept), "{kept}");
    assert_eq!(u64::from(cleared), steps - kept);

    // Its provider can tell what's older than that.
    let older = next.request.history.len();
    assert_eq!(next.request.started_with, older);
    rig.reply_to(&next, vec![call("shell", "{}")]);
    rig.runs_with(outcome("fine", false));
    let next = rig.asked().request;
    assert_eq!((next.started_with, next.history.len()), (older, older + 2));
}

#[test]
fn requests_only_cost_more_if_the_user_wants_a_long_context() {
    let haiku = |long_context| ModelChoice {
        max_input_tokens: 936_000,
        price_step: Some(100_000),
        long_context,
        ..ModelChoice::unknown("claude-haiku-5.5")
    };
    let output = "x".repeat(36_000); // 10,000 tokens for GPT, and 15,650 for Claude
    for (choice, expected) in [
        (gpt(None), 230_000..=272_000),
        (gpt(Some(false)), 230_000..=272_000),
        (gpt(Some(true)), 670_000..=697_600),
        (haiku(None), 70_000..=100_000),
        (haiku(Some(true)), 720_000..=748_800),
    ] {
        let mut rig = Rig::at_work(choice.clone());
        let (mut largest, mut last) = (0, 0);
        for number in 0..80 {
            let size = rig.run(number, &output);
            // In a long context, too, a fresh stretch starts at the normal price.
            let has_grown = size > last;
            let is_normal = size <= choice.price_step.unwrap();
            assert!(has_grown || is_normal, "{size} for {choice:?}");
            largest = largest.max(size);
            last = size;
        }
        assert!(expected.contains(&largest), "{largest} for {choice:?}");
    }

    // When the user changes it back, the next request is at the normal price again.
    let mut rig = Rig::at_work(gpt(Some(true)));
    rig.fill(500_000, &output);
    rig.send(Input::UseModel(gpt(Some(false)))).unwrap();
    // This one is still in a long context.
    let running = rig.asked();
    assert!(running.size > 500_000);
    rig.reply_to(&running, vec![call("shell", "{}")]);
    rig.runs_with(outcome("ok", false));
    let size = rig.asked().size;
    assert!(size < 272_000, "{size}");
}

/// The user goes on with a smaller model, and at once it has to work.
#[test]
fn a_smaller_model_can_take_over_a_long_conversation() {
    let small = |name: &str, max_input_tokens, price_step| ModelChoice {
        max_input_tokens,
        price_step,
        ..ModelChoice::unknown(name)
    };
    let output = "x".repeat(40_000);
    // The arguments can't be cut, because they're the model's own words.
    let huge = format!("{{\"content\":\"{}\"}}", "y".repeat(300_000));
    for (next, most, why) in [
        (gpt(None), 272_000, StretchReason::Full),
        (
            small("grok-4.7", 372_000, Some(200_000)),
            200_000,
            StretchReason::TooLong,
        ),
        (
            small("claude-haiku-5.5", 936_000, Some(100_000)),
            100_000,
            StretchReason::Full,
        ),
        (
            small("claude-haiku-4.5", 136_000, None),
            136_000,
            StretchReason::TooLong,
        ),
    ] {
        let short = "{\"n\":0}";
        for (said, last_call) in [(1_500, short), (8_000, short), (8_000, huge.as_str())] {
            let mut rig = Rig::at_work(claude());
            for number in 0..200 {
                let asked = rig.asked();
                let text = text(&format!("Step {number}. {}", "z".repeat(said)));
                let is_last = asked.size > 700_000;
                let arguments = if is_last { last_call } else { short };
                rig.reply_to(&asked, vec![text, call("shell", arguments)]);
                let output = format!("{number} {output}");
                rig.runs_with(outcome(&output, number % 2 == 0));
                if is_last {
                    break;
                }
            }
            let (asked, is_summarised) = rig.go_on_with(&next, most);
            let sent = readable(&asked.request);
            // If it has said a lot, clearing the outputs isn't enough.
            assert!(is_summarised || said < 8_000);
            let knows = sent.iter().any(|line| line.contains("Nearly done."));
            assert_eq!(knows, is_summarised);
            assert_eq!(sent.last().unwrap(), "User: Go on, please.");
            let [(reason, _, _, summarised)] = rig.stretches()[..] else {
                panic!("{:?}", rig.stretches());
            };
            assert_eq!((reason, summarised), (why, is_summarised));

            // It isn't too large again right after that.
            rig.reply_to(&asked, vec![call("shell", "{}")]);
            rig.runs_with(outcome("ok", false));
            assert!(!wants_summary(&rig.asked().request));
            assert_eq!(rig.stretches().len(), 1);
        }
    }
}

/// The server has counted little, because most of what it got was thinking that didn't count. But the
/// text does, and that's all that the next model gets.
#[test]
fn thinking_that_didnt_count_doesnt_make_the_rest_smaller() {
    let mut rig = Rig::at_work(claude());
    let output = "x".repeat(11_500); // 5,000 tokens
    let mut is_last = false;
    while !is_last {
        let asked = rig.asked();
        is_last = asked.size > 700_000;
        let parts = vec![text(&"z".repeat(4_000)), call("shell", "{\"n\":1}")];
        rig.think_and_reply(&asked, parts, 60_000);
        let is_error = rig.log.len() % 2 == 0;
        rig.runs_with(outcome(&output, is_error));
    }
    let small = ModelChoice {
        max_input_tokens: 136_000,
        ..ModelChoice::unknown("claude-haiku-4.5")
    };
    let (_, is_summarised) = rig.go_on_with(&small, 136_000);
    assert!(is_summarised);
}

/// The next model has never counted anything, but what counts a lot for one of them does so for all.
#[test]
fn text_that_counts_more_does_so_for_every_model() {
    let mut rig = Rig::at_work(claude());
    while rig.agent.context().used < 700_000 {
        let asked = rig.asked();
        let parts = vec![text(&"#".repeat(4_000)), call("shell", "{\"n\":1}")];
        rig.reply_to(&asked, parts);
        let is_error = rig.log.len() % 2 == 0;
        rig.runs_with(outcome(&"#".repeat(4_000), is_error));
    }
    let next = ModelChoice {
        max_input_tokens: 272_000,
        ..ModelChoice::unknown("gpt-5.3-codex")
    };
    let (_, is_summarised) = rig.go_on_with(&next, 272_000);
    assert!(is_summarised);
}

/// Nobody knows how a server counts the system prompt and the tools, and there's hardly more in the
/// first request.
#[test]
fn a_small_request_doesnt_show_how_a_model_counts() {
    let small = ModelChoice {
        max_input_tokens: 136_000,
        ..ModelChoice::unknown("claude-haiku-4.5")
    };
    let mut rig = Rig::at_work(small.clone());
    let mut asked = rig.asked();
    asked.size /= 5;
    rig.reply_to(&asked, vec![call("shell", "{}")]);
    rig.send(Input::UseModel(gpt(None))).unwrap();
    rig.runs_with(outcome("ok", false));
    // For Claude, that's half as many again.
    rig.fill(100_000, &"x".repeat(9_000));
    let (asked, _) = rig.go_on_with(&small, 136_000);
    assert!(asked.size < 80_000, "{}", asked.size);
}

/// Whatever was small enough for one model may be too much for the next one, also if there's nothing
/// else that's new.
#[test]
fn a_smaller_model_can_take_over_right_after_a_fresh_stretch() {
    let mut rig = Rig::at_work(claude());
    rig.fill(300_000, &"x".repeat(40_000));
    let mut tools = rig.setup.tools.to_vec();
    tools[0].description = "Does it better.".into();
    rig.setup.tools = tools.into();
    rig.crash();
    let asked = rig.asked();
    assert!(asked.size > 300_000);
    assert_eq!(rig.stretches()[0].0, StretchReason::NewTools);

    // It has no answer yet, and there's nothing else that's new.
    fail(&mut rig, &asked, ModelErrorKind::RateLimited);
    let small = ModelChoice {
        max_input_tokens: 136_000,
        ..ModelChoice::unknown("claude-haiku-4.5")
    };
    rig.send(Input::UseModel(small)).unwrap();
    let asked = rig.asked();
    assert!(asked.size < 136_000, "{}", asked.size);
    assert_eq!(rig.stretches()[1].0, StretchReason::TooLong);

    // The same after one that was made as small as the large model needs it.
    let mut rig = Rig::at_work(claude());
    while rig.stretches().is_empty() {
        rig.run(0, &"x".repeat(10_350));
    }
    let asked = rig.asked();
    assert!(asked.size > 100_000);
    fail(&mut rig, &asked, ModelErrorKind::RateLimited);
    let tiny = ModelChoice {
        max_input_tokens: 100_000,
        ..ModelChoice::unknown("claude-tiny")
    };
    rig.send(Input::UseModel(tiny)).unwrap();
    let asked = rig.asked();
    assert!(asked.size < 100_000, "{}", asked.size);
}

/// Every update of Sepulkit can bring new tools. Until a server has counted what follows, the size is
/// only an estimate, and that's too high for GPT.
#[test]
fn new_tools_are_no_reason_to_clear_anything() {
    for (choice, tokens) in [(claude(), 780_000), (gpt(None), 225_000)] {
        let mut rig = Rig::at_work(choice);
        rig.fill(tokens, &"x".repeat(23_000));
        let mut tools = rig.setup.tools.to_vec();
        tools[0].description = "Does it better.".into();
        rig.setup.tools = tools.into();
        rig.crash();
        let asked = rig.asked();
        let everything = readable(&asked.request);
        assert!(asked.size > tokens);

        // There's something new before the first answer.
        fail(&mut rig, &asked, ModelErrorKind::RateLimited);
        rig.send(say(2, "And this?", Delivery::Steer)).unwrap();
        rig.wait(Duration::from_secs(70));
        let sent = readable(&rig.asked().request);
        assert_eq!(sent[..everything.len()], everything);
        assert_eq!(rig.stretches(), [(StretchReason::NewTools, 0, 0, false)]);
    }
}

/// A fresh stretch costs as much as the whole conversation once more. A tool that can do more than before isn't worth
/// that, as long as everything that the model knows about it still holds.
#[test]
fn a_session_goes_on_with_what_it_knows_about_its_tools() {
    let before = setup().tools.to_vec();
    let better = |place: usize| ToolSpec {
        description: "Does it better.".into(),
        ..before[place].clone()
    };
    let now = vec![before[0].clone(), before[1].clone(), better(2)];
    let without_one = now[1..].to_vec();
    let another = ToolSpec {
        name: "write".into(),
        ..before[0].clone()
    };
    let with_another = [&now[..], &[another]].concat();
    let in_another_order = vec![before[1].clone(), before[0].clone(), better(2)];
    for (tools, earlier, goes_on) in [
        (now.clone(), before[2..].to_vec(), true),
        (now, Vec::new(), false),
        (
            vec![better(0), before[1].clone(), better(2)],
            before[2..].to_vec(),
            false,
        ),
        (without_one, before.clone(), false),
        (with_another, before.clone(), false),
        (in_another_order, before.clone(), false),
    ] {
        let mut rig = Rig::at_work(claude());
        rig.run(1, "ok");
        rig.setup.tools = tools.clone().into();
        rig.setup.earlier = earlier.into();
        rig.crash();
        let known = if goes_on { &before } else { &tools };
        assert_eq!(rig.asked().request.tools.to_vec(), *known);
        let fresh = [(StretchReason::NewTools, 0, 0, false)];
        assert_eq!(rig.stretches(), fresh[usize::from(goes_on)..]);
    }
}

/// Whoever changes their mind about a folder has decided whether its instructions count.
#[test]
fn a_change_of_trust_counts_with_the_next_request() {
    let setup = |is_trusted, rules: &str| Setup {
        system: rules.into(),
        trust: [("/work".into(), is_trusted), ("/other".into(), true)].into(),
        ..setup()
    };
    let decide = |rig: &mut Rig, setup: Setup| {
        rig.setup = setup.clone();
        rig.agent.set_setup(setup);
    };
    let mut rig = Rig::with(setup(false, "Nothing in there counts."));
    rig.send(say(1, "Fix it.", Delivery::Queue)).unwrap();
    let mut history = rig.step(
        "{}",
        ToolOutcome {
            state: Some(json!({ "folder": "src" })),
            ..outcome("ok", false)
        },
    );
    let (request, sent) = rig.ask();
    assert_eq!(&*sent.system, "Nothing in there counts.");
    rig.answer(request, vec![call("shell", "{}")], StopReason::ToolCalls);

    // In the middle of a turn, for example when the agent has asked something. The conversation
    // goes on as it was, and so do the tools.
    let running = rig.check(false, Some("The user doesn't trust the folder."));
    decide(&mut rig, setup(true, "Use tabs."));
    let decision = Decision::Approve;
    let approval = Input::Decide {
        call: running,
        decision,
    };
    rig.send(approval).unwrap();
    assert_eq!(rig.runs()[0].state, Some(json!({ "folder": "src" })));
    rig.ran(running, outcome("fixed", false));
    let (request, sent) = rig.ask();
    assert_eq!(&*sent.system, "Use tabs.");
    history.extend(["Model: shell{}", "Result: ok"].map(str::to_owned));
    history.extend(["Model: shell{}", "Result: fixed"].map(str::to_owned));
    assert_eq!(readable(&sent), history);
    assert_eq!(rig.stretches(), [(StretchReason::NewTrust, 0, 0, false)]);
    rig.answer(request, vec![text("Fixed.")], StopReason::EndTurn);

    // Nobody asks the model just because of that, and whatever else is new still waits.
    decide(&mut rig, setup(true, "Use spaces."));
    rig.send(say(2, "And this?", Delivery::Queue)).unwrap();
    let (request, sent) = rig.ask();
    assert_eq!(&*sent.system, "Use tabs.");
    rig.answer(request, vec![text("That, too.")], StopReason::EndTurn);
    decide(&mut rig, setup(false, "Nothing in there counts any more."));
    rig.send(Input::Wake).unwrap();
    assert!(rig.asks_nothing());

    // It also counts if somebody has restarted Sepulkit in the meantime.
    rig.crash();
    assert!(rig.asks_nothing());
    rig.send(say(3, "Go on.", Delivery::Queue)).unwrap();
    let (request, sent) = rig.ask();
    assert_eq!(&*sent.system, "Nothing in there counts any more.");
    assert_eq!(readable(&sent).len(), history.len() + 4);
    rig.answer(request, vec![text("Done.")], StopReason::EndTurn);

    // These say nothing about the folders that the instructions are from.
    let mut others = setup(false, "Something new.");
    others.trust.remove("/other");
    others.trust.insert("/linked".into(), true);
    decide(&mut rig, others);
    rig.send(say(4, "Go on.", Delivery::Queue)).unwrap();
    assert_eq!(&*rig.ask().1.system, "Nothing in there counts any more.");
}

/// Earlier versions didn't save what the user trusted. After an update, that's no reason to lose the
/// server's cache.
#[test]
fn a_stretch_from_an_earlier_version_goes_on() {
    let setup = |is_trusted, rules: &str| Setup {
        system: rules.into(),
        trust: [("/work".into(), is_trusted)].into(),
        ..setup()
    };
    let mut rig = Rig::new();
    rig.send(say(1, "Fix it.", Delivery::Queue)).unwrap();
    rig.step("{}", outcome("ok", false));
    assert!(!rig.log.concat().contains("\"trust\""));

    let (agent, _) = rig.restored(Vec::new());
    rig.agent = agent;
    rig.agent.set_setup(setup(true, "Use tabs."));
    rig.compares = false;
    rig.actions.clear();
    rig.send(Input::Release).unwrap();
    let (request, sent) = rig.ask();
    assert_eq!(&*sent.system, "You are Sepulkit.");
    rig.answer(request, vec![text("Fixed.")], StopReason::EndTurn);

    // But from then on, the user can change their mind.
    rig.agent.set_setup(setup(false, "Nothing counts."));
    rig.send(say(2, "Go on.", Delivery::Queue)).unwrap();
    assert_eq!(&*rig.ask().1.system, "Nothing counts.");
}

/// The server knows how large a conversation is, and no estimate can be better.
#[test]
fn what_was_counted_isnt_questioned_because_of_new_tools() {
    let mut rig = Rig::at_work(claude());
    let output = "x".repeat(23_000); // 10,000 tokens
    while rig.agent.context().used < 780_000 {
        let asked = rig.asked();
        rig.think_and_reply(&asked, vec![call("shell", "{\"n\":1}")], 60_000);
        let is_error = rig.log.len() % 2 == 0;
        rig.runs_with(outcome(&output, is_error));
    }
    let mut tools = rig.setup.tools.to_vec();
    tools[0].description = "Does it better.".into();
    rig.setup.tools = tools.into();
    rig.crash();
    assert!(rig.asked().size > 760_000);
    assert_eq!(rig.stretches(), [(StretchReason::NewTools, 0, 0, false)]);
}

/// A fresh stretch with new tools is as large as the conversation was. If there's no answer before the computer
/// falls asleep, all of it costs the full price again.
#[test]
fn a_long_break_also_counts_before_the_first_answer_of_a_stretch() {
    let mut rig = Rig::at_work(claude());
    rig.fill(700_000, &"x".repeat(23_000));
    let mut tools = rig.setup.tools.to_vec();
    tools[0].description = "Does it better.".into();
    rig.setup.tools = tools.into();
    rig.crash();
    assert_eq!(rig.stretches(), [(StretchReason::NewTools, 0, 0, false)]);
    rig.wait(Duration::from_secs(3_660));
    rig.crash();
    let [(StretchReason::Break, cleared, 0, false)] = rig.stretches()[..] else {
        panic!("{:?}", rig.stretches());
    };
    assert!(cleared > 10);
    assert!(rig.asked().size < 200_000);
    // That's as small as it gets.
    rig.wait(Duration::from_secs(3_660));
    rig.crash();
    assert_eq!(rig.stretches(), []);
}

/// An hour after the last request, no server has anything of a conversation in its cache any more, so
/// all of it costs the full price again. That's the best moment to make it smaller.
#[test]
fn a_long_conversation_gets_smaller_after_a_long_break() {
    let minutes = |count: u64| Duration::from_secs(count * 60);
    let output = "x".repeat(23_000); // 10,000 tokens
    for (tokens, writes, pause, is_smaller) in [
        (700_000, 0, 59, false),
        (700_000, 0, 60, true),
        // The hour begins with the request, not with the end of the reply.
        (700_000, 20, 39, false),
        (700_000, 20, 41, true),
        (210_000, 0, 24 * 60, true),
        // Here, it isn't worth it.
        (180_000, 0, 24 * 60, false),
    ] {
        for is_moved in [false, true] {
            let mut rig = Rig::at_work(claude());
            rig.fill(tokens, &output);
            let asked = rig.asked();
            let before = readable(&asked.request);
            rig.wait(minutes(writes));
            rig.reply_to(&asked, vec![text("Done.")]);
            rig.wait(minutes(pause));
            if is_moved {
                // Whatever happens before the user goes on, the break stays a break.
                let (from, to) = ("old".into(), "new".into());
                rig.send(Input::Moved { from, to }).unwrap();
                rig.crash();
            }
            rig.send(say(2, "Go on, please.", Delivery::Queue)).unwrap();

            let next = rig.asked();
            let sent = readable(&next.request);
            assert!(sent.contains(&"User: Go on, please.".to_owned()));
            assert_eq!(rig.agent.context().limit, 800_000);
            if !is_smaller {
                assert_eq!(sent[..before.len()], before);
                assert_eq!(rig.stretches(), []);
                continue;
            }
            let [(StretchReason::Break, cleared, 0, false)] = rig.stretches()[..] else {
                panic!("{:?}", rig.stretches());
            };
            assert!(cleared > 0);
            // It keeps as much as any other fresh stretch.
            assert!((100_000..150_000).contains(&next.size), "{}", next.size);
        }
    }
}

/// If somebody sets the clock back while the model replies, the request seems to come later than the
/// reply.
#[test]
fn a_wrong_clock_doesnt_hide_a_long_break() {
    let mut rig = Rig::at_work(claude());
    rig.fill(300_000, &"x".repeat(23_000));
    let asked = rig.asked();
    rig.now.0 -= 10 * 60 * 1_000;
    rig.reply_to(&asked, vec![text("Done.")]);
    rig.wait(Duration::from_secs(60 * 60));
    rig.send(say(2, "Go on, please.", Delivery::Queue)).unwrap();
    assert!(rig.asked().size < 150_000);
    assert_eq!(rig.stretches()[0].0, StretchReason::Break);
}

/// The server has read everything for it, so it has everything in its cache again.
#[test]
fn a_stopped_reply_ends_a_break() {
    let mut rig = Rig::at_work(claude());
    rig.fill(300_000, &"x".repeat(23_000));
    let asked = rig.asked();
    rig.reply_to(&asked, vec![text("Done.")]);
    let break_ = Duration::from_secs(40 * 60);
    rig.wait(break_);
    rig.send(say(2, "Go on, please.", Delivery::Queue)).unwrap();
    let request = rig.asked().id;
    let event = ReplyEvent::Text("Well".into());
    rig.send(Input::Reply { request, event }).unwrap();
    rig.send(Input::Stop { turn: id(2) }).unwrap();
    rig.wait(break_);
    rig.send(say(3, "Go on after all.", Delivery::Queue))
        .unwrap();
    assert!(rig.asked().size > 300_000);
    assert_eq!(rig.stretches(), []);
}

/// How long that is depends on the server. But nobody wants to lose anything after a lunch break.
#[test]
fn a_long_break_is_longer_than_the_cache_lasts() {
    for (cache_minutes, pause, is_smaller) in [
        (None, 61, true),
        (Some(30), 45, false),
        (Some(30), 61, true),
        (Some(12 * 60), 11 * 60, false),
        (Some(12 * 60), 13 * 60, true),
    ] {
        let choice = ModelChoice {
            cache_minutes,
            ..claude()
        };
        let mut rig = Rig::at_work(choice);
        rig.fill(300_000, &"x".repeat(23_000));
        let asked = rig.asked();
        rig.reply_to(&asked, vec![text("Done.")]);
        rig.wait(Duration::from_secs(pause * 60));
        rig.send(say(2, "Go on, please.", Delivery::Queue)).unwrap();
        let size = rig.asked().size;
        assert_eq!(size < 200_000, is_smaller, "{cache_minutes:?} {pause}");
    }
}

/// GPT's servers promise 12 hours, but those begin with the first request. So whoever goes on in the
/// next morning may find nothing in the cache any more, although the last request was only a few
/// hours ago.
#[test]
fn some_servers_count_from_the_start_of_a_conversation() {
    let choice = ModelChoice {
        cache_minutes: Some(30),
        cache_minutes_from_start: Some(12 * 60),
        ..claude()
    };
    let other = ModelChoice {
        model: "claude-sonnet-5.6".into(),
        ..choice.clone()
    };
    let at_leisure = || {
        let mut rig = Rig::at_work(choice.clone());
        rig.fill(300_000, &"x".repeat(23_000));
        let asked = rig.asked();
        rig.reply_to(&asked, vec![text("Done.")]);
        rig
    };
    let is_smaller = |rig: &mut Rig, prompt: u128, pause: u64| {
        rig.wait(Duration::from_secs(pause * 60));
        let next = say(prompt, "Go on, please.", Delivery::Queue);
        rig.send(next).unwrap();
        let asked = rig.asked();
        rig.reply_to(&asked, vec![text("Done.")]);
        asked.size < 200_000
    };
    let mut rig = at_leisure();
    assert!(!is_smaller(&mut rig, 2, 8 * 60));
    assert!(!is_smaller(&mut rig, 3, 3 * 60 + 30));
    // The 12 hours are over, but the last request is still there.
    assert!(!is_smaller(&mut rig, 4, 50));
    assert!(is_smaller(&mut rig, 5, 70));

    // Another model's server has never seen it.
    let mut rig = at_leisure();
    rig.send(Input::UseModel(other.clone())).unwrap();
    assert!(is_smaller(&mut rig, 2, 70));

    // Neither has the first one if a fresh stretch has started since its last reply.
    let mut rig = at_leisure();
    rig.setup.tools = rig.setup.tools[..2].iter().cloned().collect();
    rig.agent.set_setup(rig.setup.clone());
    rig.send(Input::UseModel(other)).unwrap();
    assert!(!is_smaller(&mut rig, 2, 10));
    rig.send(Input::UseModel(choice.clone())).unwrap();
    assert!(is_smaller(&mut rig, 3, 70));
}

/// What others have said before the model could see it goes into the next stretch, however old it is.
/// But no server has had that one for as long.
#[test]
fn a_promise_begins_with_the_stretch() {
    let mut rig = Rig::new();
    rig.compares = false;
    rig.agent.consults(true);
    let choice = ModelChoice {
        cache_minutes_from_start: Some(12 * 60),
        ..claude()
    };
    rig.send(Input::UseModel(choice)).unwrap();
    rig.send(say(1, "Find the bug.", Delivery::Queue)).unwrap();
    rig.advise(&[]);
    rig.advise(&["There's news."]);
    let asked = rig.asked();
    fail(&mut rig, &asked, ModelErrorKind::SignInNeeded);

    rig.wait(Duration::from_secs(13 * 60 * 60));
    rig.setup.tools = rig.setup.tools[..2].iter().cloned().collect();
    rig.agent.set_setup(rig.setup.clone());
    rig.send(say(2, "Try again.", Delivery::Queue)).unwrap();
    rig.advise(&[]);
    rig.agent.consults(false);
    rig.fill(300_000, &"x".repeat(23_000));
    let asked = rig.asked();
    rig.reply_to(&asked, vec![text("Done.")]);
    rig.wait(Duration::from_secs(70 * 60));
    rig.send(say(3, "Go on, please.", Delivery::Queue)).unwrap();
    assert!(rig.asked().size > 300_000);
}

/// It isn't always the user who is away.
#[test]
fn a_command_that_takes_hours_is_a_long_break_too() {
    let mut rig = Rig::at_work(claude());
    rig.fill(300_000, &"x".repeat(23_000));
    let asked = rig.asked();
    rig.reply_to(&asked, vec![call("shell", "{\"n\":1}")]);
    let running = rig.check(false, None);
    rig.wait(Duration::from_secs(2 * 60 * 60));
    rig.ran(running, outcome("All tests pass.", false));
    let sent = readable(&rig.asked().request);
    assert_eq!(sent.last().unwrap(), "Result: All tests pass.");
    assert_eq!(rig.stretches()[0].0, StretchReason::Break);
}

/// Sending all of it once more, only for a summary, would cost as much as going on without one.
#[test]
fn after_a_long_break_the_model_is_only_told_what_to_summarise() {
    let small = ModelChoice {
        max_input_tokens: 136_000,
        ..ModelChoice::unknown("claude-haiku-4.5")
    };
    let long = "y".repeat(40_000);
    for (next, most, why) in [
        // The model is the same, but its server has forgotten everything.
        (claude(), 360_000, StretchReason::Break),
        (gpt(None), 272_000, StretchReason::Break),
        // Here, the user has to know another reason.
        (small, 136_000, StretchReason::TooLong),
    ] {
        let mut rig = Rig::at_work(claude());
        while rig.agent.context().used < 600_000 {
            let asked = rig.asked();
            rig.reply_to(&asked, vec![text(&long), call("shell", "{\"n\":1}")]);
            let is_error = rig.log.len() % 2 == 0;
            rig.runs_with(outcome("ok", is_error));
        }
        rig.wait(Duration::from_secs(2 * 60 * 60));
        let (asked, is_summarised) = rig.go_on_with(&next, most);
        assert!(is_summarised && asked.size < 240_000, "{}", asked.size);
        assert_eq!(rig.stretches(), [(why, 0, 0, true)]);
    }
}

/// What's left after a break can still be long.
#[test]
fn one_break_makes_it_smaller_only_once() {
    let mut rig = Rig::at_work(claude());
    // These are too short to be cleared.
    rig.fill(100_000, &"o".repeat(900));
    rig.fill(400_000, &"x".repeat(23_000));
    let asked = rig.asked();
    rig.reply_to(&asked, vec![text("Done.")]);
    rig.wait(Duration::from_secs(5 * 60 * 60));
    rig.send(say(2, "Go on, please.", Delivery::Queue)).unwrap();
    let asked = rig.asked();
    let sent = readable(&asked.request);
    assert!((200_000..240_000).contains(&asked.size), "{}", asked.size);

    // There's something new before the first answer.
    fail(&mut rig, &asked, ModelErrorKind::RateLimited);
    rig.send(say(3, "And this?", Delivery::Steer)).unwrap();
    rig.wait(Duration::from_secs(70));
    assert_eq!(readable(&rig.asked().request)[..sent.len()], sent);
    assert_eq!(rig.stretches().len(), 1);
}

/// How GPT counts isn't forgotten while the user works with another model.
#[test]
fn a_conversation_can_come_back_to_its_first_model() {
    let mut rig = Rig::at_work(gpt(None));
    let output = "x".repeat(36_000); // 10,000 tokens for GPT, and 15,650 for Claude
    rig.fill(150_000, &output);
    rig.send(Input::UseModel(claude())).unwrap();
    for number in 0..3 {
        rig.run(number, &output);
    }
    rig.send(Input::UseModel(gpt(None))).unwrap();
    for number in 0..3 {
        rig.run(number, &output);
    }
    let asked = rig.asked();
    assert!((210_000..230_000).contains(&asked.size), "{}", asked.size);
    assert_eq!(rig.stretches(), []);
}

/// The server minds something in it, and at the same time the user wants it to cost less.
#[test]
fn a_repaired_conversation_has_to_be_small_enough_too() {
    let mut rig = Rig::at_work(gpt(Some(true)));
    rig.fill(500_000, &"x".repeat(36_000));
    let asked = rig.asked();
    fail(&mut rig, &asked, ModelErrorKind::Rejected);
    rig.send(Input::UseModel(gpt(Some(false)))).unwrap();
    rig.send(Input::Resume { turn: id(1) }).unwrap();
    let asked = rig.asked();
    assert!(asked.size < 272_000, "{}", asked.size);
    let reasons = rig.stretches().into_iter().map(|(why, ..)| why);
    let expected = [StretchReason::Repair, StretchReason::Full];
    assert_eq!(reasons.collect::<Vec<_>>(), expected);
}

/// The server still has the last request in its cache, so the same model gets that. A new effort
/// only counts for what comes after it.
#[test]
fn whoever_knows_the_conversation_gets_it_again_for_the_summary() {
    let mut rig = Rig::at_work(claude());
    let long = "y".repeat(40_000);
    let (mut before, mut asked_before) = (Vec::new(), Vec::new());
    for number in 0.. {
        let asked = rig.asked();
        let sent = readable(&asked.request);
        if wants_summary(&asked.request) {
            assert_eq!(sent[..sent.len() - 1], before);
            assert!(asked.size > 780_000);
            let (now, earlier) = asked.request.asked.split_last().unwrap();
            assert_eq!(earlier, asked_before);
            assert_eq!(now.from, sent.len() - 1);
            break;
        }
        (before, asked_before) = (sent, asked.request.asked.clone());
        let effort = Some(format!("{}", number % 2));
        let next = ModelChoice { effort, ..claude() };
        rig.send(Input::UseModel(next)).unwrap();
        let arguments = format!("{{\"n\":{number}}}");
        rig.reply_to(&asked, vec![text(&long), call("shell", &arguments)]);
        rig.runs_with(outcome("ok", false));
    }
}

#[test]
fn a_model_that_takes_over_is_told_what_has_happened() {
    let mut rig = Rig::at_work(claude());
    let asked = rig.asked();
    let parts = vec![
        text("I'll look."),
        call("read", "{\"path\":\"a.rs\"}"),
        call(
            "shell",
            &format!("{{\"command\":\"{}\"}}", "echo ".repeat(100)),
        ),
    ];
    rig.reply_to(&asked, parts);
    let first = rig.check(false, None);
    rig.ran(
        first,
        outcome(&format!("begin{}end", "-".repeat(5_000)), false),
    );
    let second = rig.check(false, None);
    let mut picture = outcome("no such file", true);
    picture.parts.push(Part::Image {
        blob: BlobId("00".into()),
        media_type: "image/png".into(),
    });
    rig.ran(second, picture);
    // It can't do without a summary, because this can't be cleared.
    let asked = rig.asked();
    let long = text(&"z".repeat(1_000_000));
    rig.reply_to(&asked, vec![long, call("shell", "{\"n\":0}")]);
    rig.runs_with(outcome("ok", false));

    let small = |name: &str, max_input_tokens| ModelChoice {
        max_input_tokens,
        ..ModelChoice::unknown(name)
    };
    let take_over = |rig: &mut Rig, choice: ModelChoice| {
        // This one is still for the other model.
        let running = rig.asked();
        rig.send(Input::UseModel(choice)).unwrap();
        rig.reply_to(&running, vec![text("Wait."), call("shell", "{}")]);
        rig.runs_with(outcome("ok", false));
        let asked = rig.asked();
        assert!(wants_summary(&asked.request));
        let told = readable(&asked.request).pop().unwrap();
        (asked, told)
    };
    let (asked, told) = take_over(&mut rig, small("gpt-5.3-codex", 272_000));
    let order = [
        "The user wrote:\nFind the bug.\n\nYou wrote:\nI'll look.\n\nYou called `read` with \
         {\"path\":\"a.rs\"}. It returned:\nbegin---",
        "---end\n\nYou called `shell` with {\"command\":\"echo ",
        "}. It failed:\nno such file\n[An image.]\n\nYou wrote:\nzzz",
        "zzz\n\nYou called `shell` with {\"n\":0}. It returned:\nok\n\nYou wrote:\nWait.",
        "You wrote:\nWait.\n\nYou called `shell` with {}. It returned:\nok\n</conversation>",
    ];
    let places = order.map(|part| told.find(part).unwrap_or_else(|| panic!("no {part}")));
    assert!(places.is_sorted());
    // The first output, the arguments and the long text.
    assert_eq!(told.matches("left out to save space").count(), 3);
    rig.reply_to(&asked, vec![text("The bug is in a.rs.")]);

    // Before anything goes out, the outputs get shorter. These are too short to be cleared.
    for number in 0..150 {
        rig.run(number, &"o".repeat(900));
    }
    let (asked, told) = take_over(&mut rig, small("o4-mini", 60_000));
    assert_eq!(
        told.matches("[What else has happened up to here is missing")
            .count(),
        0
    );
    assert_eq!(told.matches("You called `shell` with {\"n\":").count(), 150);
    let output = told
        .split("You called `shell` with {\"n\":75}")
        .nth(1)
        .unwrap();
    let output = output.split("You called").next().unwrap();
    let length = output.matches('o').count();
    assert!((150..250).contains(&length), "{length}");
    rig.reply_to(&asked, vec![text("The bug is in b.rs.")]);

    // The next one takes so little that something has to be missing, but not the summary.
    for number in 0..500 {
        rig.run(number, "ok");
    }
    let (_, told) = take_over(&mut rig, small("tiny", 8_000));
    assert_eq!(
        told.matches("[What else has happened up to here is missing")
            .count(),
        1
    );
    let summary = told.find("The bug is in b.rs.").unwrap();
    let gap = told
        .find("[What else has happened up to here is missing")
        .unwrap();
    let newest = told.find("You wrote:\nWait.").unwrap();
    assert!(summary < gap && gap < newest);
}

/// For example because nobody may use it any more. Each try would be rejected, and there'd be no end to it.
#[test]
fn a_model_that_rejects_what_it_was_told_isnt_asked_again() {
    for goes_back in [false, true] {
        let mut rig = Rig::at_work(claude());
        let asked = rig.asked();
        let long = text(&"z".repeat(1_000_000));
        rig.reply_to(&asked, vec![long, call("shell", "{\"n\":0}")]);
        rig.runs_with(outcome("ok", false));
        let asked = rig.asked();
        let next = ModelChoice {
            max_input_tokens: 272_000,
            ..ModelChoice::unknown("gpt-5.3-codex")
        };
        rig.send(Input::UseModel(next)).unwrap();
        rig.reply_to(&asked, vec![text("Wait."), call("shell", "{}")]);
        rig.runs_with(outcome("ok", false));

        let asked = rig.asked();
        assert!(wants_summary(&asked.request));
        assert_eq!(asked.request.history.len(), 1);
        if goes_back {
            rig.send(Input::UseModel(claude())).unwrap();
        }
        fail(&mut rig, &asked, ModelErrorKind::Rejected);
        if goes_back {
            // The first one has never rejected anything, so it gets everything as it was.
            assert_eq!(rig.asked().request.history.len(), 5);
            assert_eq!(rig.stretches(), []);
            continue;
        }
        assert!(rig.asks_nothing());
        assert!(matches!(rig.ends()[..], [(_, TurnEnd::Failed(_))]));
    }
}

#[test]
fn old_thinking_goes_out_with_the_outputs() {
    let mut rig = Rig::at_work(claude());
    let think = |rig: &mut Rig, model: &str| {
        let asked = rig.asked();
        let reply = AssistantMessage {
            model: model.into(),
            parts: vec![call("shell", "{}")],
            native: Some(NativeReply {
                api: "x".into(),
                body: Arc::from(RawValue::from_string("\"hm\"".into()).unwrap()),
            }),
            stop: StopReason::ToolCalls,
            usage: Some(Usage {
                input: asked.size,
                ..Usage::default()
            }),
        };
        let event = ReplyEvent::Finished(Box::new(reply));
        let request = asked.id;
        rig.send(Input::Reply { request, event }).unwrap();
        rig.runs_with(outcome("ok", false));
    };
    think(&mut rig, "claude-opus-5.6");
    // An output with two images and a recording, and the last ones are recent.
    let asked = rig.asked();
    rig.reply_to(&asked, vec![call("shell", "{}")]);
    let mut pictures = outcome(&"x".repeat(2_000), false);
    let image = Part::Image {
        blob: BlobId("00".into()),
        media_type: "image/png".into(),
    };
    let recording = Part::File {
        blob: BlobId("01".into()),
        media_type: "audio/ogg".into(),
        millis: Some(2_000),
    };
    pictures.parts.extend([image.clone(), image, recording]);
    rig.runs_with(pictures);
    rig.fill(700_000, &"x".repeat(100_000));
    think(&mut rig, "claude-opus-5.6");
    think(&mut rig, "claude-sonnet-5.6");
    while rig.stretches().is_empty() {
        rig.run(0, &"x".repeat(23_000));
    }

    let request = rig.asked().request;
    let thoughts = request
        .history
        .iter()
        .filter_map(|message| match &**message {
            Message::Assistant(reply) if reply.native.is_some() => Some(reply.model.as_str()),
            _ => None,
        });
    // No other model can use the thoughts of Sonnet.
    assert_eq!(thoughts.collect::<Vec<_>>(), ["claude-opus-5.6"]);
    let [(StretchReason::Full, cleared, others, false)] = rig.stretches()[..] else {
        panic!("{:?}", rig.stretches());
    };
    assert!(cleared > 10);
    assert_eq!(others, 3);
    let lines = readable(&request);
    let is_named = |line: &&String| {
        line.contains(" and 2 images and a recording of old output cleared. To see it: ")
    };
    assert_eq!(lines.iter().filter(is_named).count(), 1);
}

/// So earlier versions can read them.
#[test]
fn choices_that_know_nothing_more_look_like_before() {
    let json = r#"{"model":"m","effort":null,"max_input_tokens":1000000,"accepts_images":true}"#;
    assert_eq!(serde_json::to_string(&model("m")).unwrap(), json);
    assert_eq!(
        serde_json::from_str::<ModelChoice>(json).unwrap(),
        model("m")
    );
}
