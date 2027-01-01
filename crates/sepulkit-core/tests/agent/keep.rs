//! Keeping a conversation in the server's cache while nobody asks anything.

use sepulkit_core::tool::Background;

use super::*;

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);

fn claude() -> ModelChoice {
    ModelChoice {
        cache_minutes: Some(60),
        cache_renews: true,
        ..model("claude-opus-5.6")
    }
}

/// The last request once more.
struct Refresh {
    id: RequestId,
    request: ModelRequest,
    until: Timestamp,
}

/// What it uses if the server still has everything.
fn found(tokens: u64) -> Usage {
    Usage {
        input: tokens,
        cache_read: tokens - 4,
        output: 1,
        ..Usage::default()
    }
}

impl Rig {
    /// The agent has done its work in a conversation of this size, and nobody asks anything.
    fn at_leisure(choice: ModelChoice, tokens: u64) -> Self {
        let mut rig = Self::kept(choice);
        rig.work_and_rest(tokens);
        rig
    }

    /// With this model and a prompt.
    fn kept(choice: ModelChoice) -> Self {
        let mut rig = Self::new();
        rig.agent.keeps_cache(true);
        rig.send(Input::UseModel(choice)).unwrap();
        rig.send(say(1, "Find the bug.", Delivery::Queue)).unwrap();
        rig
    }

    fn work_and_rest(&mut self, tokens: u64) {
        self.reply_with(vec![call("shell", "{}")], tokens - 1_000);
        let running = self.check(false, None);
        self.ran(running, outcome("It's in line 7.", false));
        self.reply_with(vec![text("Fixed.")], tokens);
        self.events.clear();
    }

    /// Answers the request that was just made. The server says how large it was.
    fn reply_with(&mut self, parts: Vec<AssistantPart>, tokens: u64) -> ModelRequest {
        let (request, sent) = self.ask();
        let is_call = |part: &AssistantPart| matches!(part, AssistantPart::ToolCall(_));
        let stop = match parts.iter().any(is_call) {
            true => StopReason::ToolCalls,
            false => StopReason::EndTurn,
        };
        let reply = AssistantMessage {
            model: sent.model.clone(),
            parts,
            native: None,
            stop,
            usage: Some(found(tokens)),
        };
        let event = ReplyEvent::Finished(Box::new(reply));
        self.send(Input::Reply { request, event }).unwrap();
        sent
    }

    /// If it was sent just now.
    fn refresh(&mut self) -> Option<Refresh> {
        self.take(|action| match action {
            Action::Refresh { id, request, until } => Some(Refresh {
                id: *id,
                request: request.clone(),
                until: *until,
            }),
            _ => None,
        })
    }

    /// Lets this time pass. A good host wakes the agent whenever it wants that.
    fn sit_through(&mut self, time: Duration) -> usize {
        let end = self.now + time;
        let mut count = 0;
        while let Some(at) = self.wanted_wake() {
            if at > end {
                self.actions.push(Action::Wake { at: Some(at) });
                break;
            }
            self.now = self.now.max(at);
            self.send(Input::Wake).unwrap();
            if let Some(refresh) = self.refresh() {
                let tokens = self.agent.context().used;
                self.refreshed(&refresh, Ok(found(tokens)));
                count += 1;
            }
        }
        self.now = self.now.max(end);
        count
    }

    /// The last wish counts, and only once.
    fn wanted_wake(&mut self) -> Option<Timestamp> {
        let mut wanted = None;
        while let Some(at) = self.take(|action| match action {
            Action::Wake { at } => Some(*at),
            _ => None,
        }) {
            wanted = at;
        }
        wanted
    }

    fn refreshed(&mut self, refresh: &Refresh, result: Result<Usage, ModelErrorKind>) {
        let request = refresh.id;
        self.send(Input::Refreshed { request, result }).unwrap();
    }
}

#[test]
fn the_last_request_comes_again_before_the_server_forgets_it() {
    let mut rig = Rig::kept(claude());
    rig.reply_with(vec![call("shell", "{}")], 60_000);
    let running = rig.check(false, None);
    rig.ran(running, outcome("It's in line 7.", false));
    let asked = rig.now;
    // The hour begins with the request, however long the reply takes.
    rig.now = rig.now + 10 * MINUTE;
    let last = rig.reply_with(vec![text("Fixed.")], 61_000);
    rig.events.clear();

    assert_eq!(rig.wanted_wake(), Some(asked + 57 * MINUTE));
    rig.now = asked + 56 * MINUTE;
    rig.send(Input::Wake).unwrap();
    assert!(rig.refresh().is_none(), "too early");
    rig.now = asked + 57 * MINUTE;
    rig.send(Input::Wake).unwrap();
    let refresh = rig.refresh().unwrap();
    assert_eq!(refresh.until, asked + HOUR);

    // It's the same, or the server wouldn't find it. And the next real one begins with it.
    assert_eq!(refresh.request.max_output_tokens, Some(1));
    let same = |request: &ModelRequest| ModelRequest {
        max_output_tokens: None,
        expected: Expected::default(),
        ..request.clone()
    };
    let is_same = format!("{:?}", same(&refresh.request)) == format!("{:?}", same(&last));
    assert!(is_same, "{:?}", refresh.request);
    let again = rig.now;
    rig.send(Input::Wake).unwrap();
    assert!(rig.refresh().is_none(), "one is enough");
    // The answer to something else says nothing about it.
    let other = Input::Refreshed {
        request: RequestId(Uuid::nil()),
        result: Err(ModelErrorKind::Connection),
    };
    assert_eq!(rig.send(other), Ok(Taken::TooLate));
    rig.refreshed(&refresh, Ok(found(61_000)));
    rig.send(say(2, "And the tests?", Delivery::Queue)).unwrap();
    let (_, next) = rig.ask();
    let sent = refresh.request.history.len();
    let texts = |history: &[Arc<Message>]| serde_json::to_string(history).unwrap();
    assert_eq!(
        texts(&next.history[..sent]),
        texts(&refresh.request.history)
    );
    assert_eq!((&next.system, &next.tools), (&last.system, &last.tools));

    // From then on, it's another hour.
    assert!(rig.now.since(again) < MINUTE);
    let turn = rig.agent.turn().unwrap();
    rig.send(Input::Stop { turn }).unwrap();
    let wake = rig.wanted_wake().unwrap();
    assert!(wake >= again + 57 * MINUTE && wake < again + 58 * MINUTE);
}

/// It isn't a turn, and nobody hears of it.
#[test]
fn nothing_changes_in_the_conversation() {
    let mut rig = Rig::at_leisure(claude(), 60_000);
    let before = (rig.agent.context(), rig.turn(1), rig.agent.status());
    assert_eq!(rig.sit_through(3 * HOUR), 3);
    assert_eq!(rig.events, []);
    assert_eq!(
        (rig.agent.context(), rig.turn(1), rig.agent.status()),
        before
    );
    assert!(rig.agent.is_at_rest() && !rig.agent.is_unfinished());
}

/// After that, the user probably doesn't come back that soon. If they do, it starts over.
#[test]
fn it_ends_after_four_times() {
    let mut rig = Rig::at_leisure(claude(), 300_000);
    assert_eq!(rig.sit_through(24 * HOUR), 4);
    rig.send(say(2, "And the tests?", Delivery::Queue)).unwrap();
    rig.work_and_rest(300_000);
    let reasons = rig
        .entries()
        .into_iter()
        .filter_map(|entry| match entry.record {
            Record::StretchStarted(stretch) => Some(stretch.why),
            _ => None,
        });
    let expected = [StretchReason::First, StretchReason::Break];
    assert_eq!(reasons.collect::<Vec<_>>(), expected);
    assert_eq!(rig.sit_through(24 * HOUR), 4);
}

/// The server still has everything, so there's no reason to make it smaller.
#[test]
fn a_conversation_that_was_kept_stays_as_it_is() {
    let mut rig = Rig::at_leisure(claude(), 300_000);
    assert_eq!(rig.sit_through(4 * HOUR), 4);
    rig.send(say(2, "And the tests?", Delivery::Queue)).unwrap();
    rig.ask();
    assert_eq!(rig.events.len(), 1, "{:?}", rig.events);
    assert!(matches!(rig.events[0], Event::TurnStarted { .. }));
}

/// The computer has slept, or Sepulkit was closed. After the hour, it would pay for everything itself.
#[test]
fn it_never_comes_too_late() {
    for (away, comes) in [(57, true), (58, true), (59, false), (600, false)] {
        for is_restart in [false, true] {
            let mut rig = Rig::at_leisure(claude(), 60_000);
            rig.wanted_wake();
            rig.now = rig.now + away * MINUTE;
            if is_restart {
                rig.crash();
                rig.agent.keeps_cache(true);
            }
            rig.send(Input::Wake).unwrap();
            assert_eq!(rig.refresh().is_some(), comes, "after {away} minutes");
            // It doesn't wait for another chance.
            assert_eq!(rig.wanted_wake(), None);
        }
    }

    // A restart in between changes nothing.
    let mut rig = Rig::at_leisure(claude(), 60_000);
    let wanted = rig.wanted_wake().unwrap();
    assert_eq!(rig.sit_through(30 * MINUTE), 0);
    rig.crash();
    rig.agent.keeps_cache(true);
    rig.send(Input::Wake).unwrap();
    assert_eq!(rig.wanted_wake(), Some(wanted));
}

#[test]
fn a_prompt_never_waits_for_it() {
    let mut rig = Rig::at_leisure(claude(), 60_000);
    rig.now = rig.now + 58 * MINUTE;
    rig.send(Input::Wake).unwrap();
    let refresh = rig.refresh().unwrap();
    rig.send(say(2, "And the tests?", Delivery::Queue)).unwrap();
    let asked = rig.now;
    rig.reply_with(vec![text("They pass.")], 61_000);
    rig.events.clear();
    // This one comes late, and only its cost still matters.
    rig.refreshed(&refresh, Ok(found(60_000)));
    assert_eq!(rig.events, []);
    assert_eq!(rig.wanted_wake(), Some(asked + 57 * MINUTE));

    // The same for a handover.
    let mut rig = Rig::at_leisure(claude(), 60_000);
    rig.now = rig.now + 58 * MINUTE;
    rig.send(Input::Wake).unwrap();
    let refresh = rig.refresh().unwrap();
    rig.send(Input::Hold).unwrap();
    assert!(rig.agent.is_at_rest());
    rig.send(Input::Interrupt).unwrap();
    let aborted = rig.take(|action| match action {
        Action::Abort { id } => Some(*id),
        _ => None,
    });
    assert_eq!(aborted, Some(refresh.id));
}

#[test]
fn it_only_comes_where_it_pays_off() {
    type Change = fn(&mut Rig);
    let nothing: Change = |_| {};
    let short = ModelChoice {
        cache_renews: false,
        ..claude()
    };
    let unknown = ModelChoice {
        cache_minutes: None,
        ..claude()
    };
    let cases: [(&str, ModelChoice, u64, Change, usize); 11] = [
        ("everything is right", claude(), 50_000, nothing, 1),
        ("too short", claude(), 49_000, nothing, 0),
        ("the server doesn't do that", short, 60_000, nothing, 0),
        ("nobody knows", unknown, 60_000, nothing, 0),
        (
            "the user doesn't want it",
            claude(),
            60_000,
            |rig| rig.agent.keeps_cache(false),
            0,
        ),
        (
            "the next one is for another model",
            claude(),
            60_000,
            |rig| {
                let other = ModelChoice {
                    model: "claude-sonnet-5.6".into(),
                    ..claude()
                };
                rig.send(Input::UseModel(other)).unwrap();
            },
            0,
        ),
        (
            "the next one has another effort, but begins with the same",
            claude(),
            60_000,
            |rig| {
                let effort = Some("low".into());
                rig.send(Input::UseModel(ModelChoice { effort, ..claude() }))
                    .unwrap();
            },
            1,
        ),
        (
            "there are other tools",
            claude(),
            60_000,
            |rig| {
                let mut setup = rig.setup.clone();
                setup.tools = Arc::from([]);
                rig.agent.set_setup(setup);
            },
            0,
        ),
        (
            "the user has changed their mind about a folder",
            claude(),
            60_000,
            |rig| {
                for is_trusted in [false, true] {
                    let mut setup = rig.setup.clone();
                    setup.system = format!("Trusted: {is_trusted}").into();
                    setup.trust.insert("/work".into(), is_trusted);
                    rig.agent.set_setup(setup);
                }
            },
            0,
        ),
        (
            "the model is writing, and that has the same effect",
            claude(),
            60_000,
            |rig| {
                rig.send(say(2, "And the tests?", Delivery::Queue)).unwrap();
            },
            0,
        ),
        (
            "somebody else takes over",
            claude(),
            60_000,
            |rig| {
                rig.send(Input::Hold).unwrap();
            },
            0,
        ),
    ];
    for (name, choice, tokens, change, expected) in cases {
        let mut rig = Rig::at_leisure(choice, tokens);
        change(&mut rig);
        rig.now = rig.now + 58 * MINUTE;
        rig.send(Input::Wake).unwrap();
        assert_eq!(usize::from(rig.refresh().is_some()), expected, "{name}");
    }
}

/// The user has chosen another effort since then, before or after the model has answered. The server
/// doesn't know that one yet.
#[test]
fn it_is_what_the_last_request_was() {
    let choose = |effort: &str| {
        let effort = Some(effort.to_owned());
        Input::UseModel(ModelChoice { effort, ..claude() })
    };
    for is_early in [true, false] {
        let mut rig = Rig::at_leisure(claude(), 60_000);
        rig.send(choose("high")).unwrap();
        rig.send(say(2, "And the tests?", Delivery::Queue)).unwrap();
        if is_early {
            rig.send(choose("low")).unwrap();
        }
        let last = rig.reply_with(vec![text("They pass.")], 61_000);
        rig.send(choose("low")).unwrap();
        rig.now = rig.now + 58 * MINUTE;
        rig.send(Input::Wake).unwrap();
        let refresh = rig.refresh().unwrap();
        assert_eq!(refresh.request.effort.as_deref(), Some("high"));
        assert_eq!(last.asked.len(), 2);
        assert_eq!(refresh.request.asked, last.asked);
    }
}

/// The user has stopped a request before there was a reply. Whether the server has that one, nobody
/// knows. But it has the one before.
#[test]
fn it_is_what_the_last_request_with_an_answer_was() {
    let mut rig = Rig::kept(claude());
    let last = rig.reply_with(vec![text("Fixed.")], 60_000);
    let effort = Some("low".into());
    rig.send(Input::UseModel(ModelChoice { effort, ..claude() }))
        .unwrap();
    rig.send(say(2, "And the tests?", Delivery::Queue)).unwrap();
    rig.ask();
    rig.send(Input::Stop { turn: id(2) }).unwrap();
    rig.now = rig.now + 57 * MINUTE;
    rig.send(Input::Wake).unwrap();
    let refresh = rig.refresh().unwrap();
    assert_eq!(refresh.request.effort, None);
    assert_eq!(refresh.request.asked, []);
    assert_eq!(readable(&refresh.request), readable(&last));
}

/// An earlier version hasn't noted which effort the last request had.
#[test]
fn it_only_comes_if_the_effort_is_known() {
    let mut rig = Rig::at_leisure(claude(), 60_000);
    rig.forget_whom();
    rig.crash();
    rig.agent.keeps_cache(true);
    assert_eq!(rig.sit_through(HOUR), 0);
    rig.send(say(2, "And the tests?", Delivery::Queue)).unwrap();
    rig.work_and_rest(61_000);
    assert_eq!(rig.sit_through(HOUR), 1);
}

#[test]
fn a_failure_is_no_reason_to_try_again() {
    use ModelErrorKind::{Connection, RateLimited, Rejected, SignInNeeded};
    let not_found = Usage {
        cache_read: 0,
        cache_write: 60_000,
        ..found(60_000)
    };
    for (result, goes_on_later) in [
        (Err(Connection), true),
        (Err(SignInNeeded), true),
        // Maybe there were too many at once.
        (Err(RateLimited), true),
        // The server doesn't have it any more, although it should.
        (Ok(not_found), true),
        // It doesn't take a request like this one.
        (Err(Rejected), false),
    ] {
        let mut rig = Rig::at_leisure(claude(), 60_000);
        rig.now = rig.now + 57 * MINUTE;
        rig.send(Input::Wake).unwrap();
        let refresh = rig.refresh().unwrap();
        rig.refreshed(&refresh, result);
        assert_eq!(rig.events, []);
        assert_eq!(rig.sit_through(5 * HOUR), 0, "{result:?}");

        // Even if the conversation starts over, and Sepulkit does, too.
        let new = ToolSpec {
            name: "new".into(),
            ..rig.setup.tools[0].clone()
        };
        rig.setup.tools = rig.setup.tools.iter().cloned().chain([new]).collect();
        rig.agent.set_setup(rig.setup.clone());
        rig.send(say(2, "And the tests?", Delivery::Queue)).unwrap();
        rig.work_and_rest(61_000);
        rig.crash();
        rig.agent.keeps_cache(true);
        rig.send(Input::Wake).unwrap();
        let count = rig.sit_through(HOUR);
        assert_eq!(count, usize::from(goes_on_later), "{result:?}");
    }
}

/// The user has to allow something, or a command takes hours. The next request comes after that.
#[test]
fn it_also_comes_in_the_middle_of_a_turn() {
    let mut rig = Rig::kept(claude());
    rig.reply_with(vec![call("shell", "{}")], 300_000);
    let question = rig.check(false, Some("It deletes files."));
    assert_eq!(rig.sit_through(3 * HOUR), 3);
    let decision = Decision::Approve;
    rig.send(Input::Decide {
        call: question,
        decision,
    })
    .unwrap();
    assert_eq!(rig.runs().len(), 1);
    assert_eq!(rig.sit_through(HOUR), 1);
    rig.events.clear();
    rig.ran(question, outcome("Done.", false));
    let sent = readable(&rig.ask().1);
    assert_eq!(sent.last().unwrap(), "Result: Done.");
    let is_stretch = |event: &Event| matches!(event, Event::ItemAdded { .. });
    assert!(!rig.events.iter().any(is_stretch));
}

/// A command that doesn't end when the user stops it has less time than that.
#[test]
fn nothing_else_waits_for_it() {
    let mut rig = Rig::kept(claude());
    rig.reply_with(vec![call("shell", "{}")], 60_000);
    rig.check(false, None);
    let turn = rig.agent.turn().unwrap();
    rig.send(Input::Stop { turn }).unwrap();
    let grace = rig.setup.limits.stop_grace;
    assert!(rig.wanted_wake().unwrap() <= rig.now + grace);
}

/// The server is in trouble, and the agent waits for it. If it refuses this one as well, that says
/// nothing about later.
#[test]
fn it_waits_for_better_times() {
    let mut rig = Rig::at_leisure(claude(), 60_000);
    rig.now = rig.now + 50 * MINUTE;
    rig.send(say(2, "And the tests?", Delivery::Queue)).unwrap();
    let (request, _) = rig.ask();
    let error = error(ModelErrorKind::RateLimited, Some(20 * 60));
    rig.send(Input::ReplyFailed { request, error }).unwrap();
    rig.now = rig.now + 8 * MINUTE;
    rig.send(Input::Wake).unwrap();
    assert!(rig.refresh().is_none());
}

/// The host closes a session that has no plans, and a hold can last longer than that takes.
#[test]
fn on_hold_it_is_still_planned() {
    let mut rig = Rig::at_leisure(claude(), 60_000);
    assert!(rig.wanted_wake().is_some());
    rig.send(Input::Hold).unwrap();
    rig.send(Input::Release).unwrap();
    let is_wish = |action: &Action| matches!(action, Action::Wake { .. });
    assert!(!rig.actions.iter().any(is_wish));
}

/// Another agent has asked for this.
fn delegate(number: u128, text: &str) -> Input {
    let Input::Prompt(mut prompt) = say(number, text, Delivery::Queue) else {
        unreachable!("it's a prompt");
    };
    prompt.from_agent = true;
    Input::Prompt(prompt)
}

impl Rig {
    /// It works for another agent, and nobody has asked the user whether they want to keep anything.
    fn delegated(choice: ModelChoice) -> Self {
        let mut rig = Self::new();
        rig.send(Input::UseModel(choice)).unwrap();
        rig.send(delegate(1, "Find the bug.")).unwrap();
        rig
    }

    /// After how many seconds requests were repeated while this time has passed.
    fn repeated_in(&mut self, time: Duration) -> Vec<u64> {
        let (start, before) = (self.now, self.entries().len());
        self.sit_through(time);
        let new = self.entries().into_iter().skip(before);
        let times = new.filter_map(|entry| match entry.record {
            Record::Refreshing { .. } => Some(entry.at.since(start).as_secs_f64().round() as u64),
            _ => None,
        });
        times.collect()
    }
}

fn brief() -> ModelChoice {
    ModelChoice {
        short_cache_minutes: Some(5),
        ..claude()
    }
}

/// It comes again after this.
const AGAIN: Duration = Duration::from_secs(270);

/// Nobody comes back to it, so the server only has to keep it for some minutes. But a command may take longer.
#[test]
fn what_an_agent_has_started_is_only_kept_while_it_works() {
    let mut rig = Rig::delegated(brief());
    let asked = rig.now;
    let last = rig.reply_with(vec![call("shell", "{}")], 9_000);
    assert!(last.short_cache);
    let running = rig.check(false, None);
    rig.events.clear();
    assert_eq!(rig.repeated_in(4 * MINUTE), [0; 0]);
    rig.now = asked + AGAIN;
    rig.send(Input::Wake).unwrap();
    let refresh = rig.refresh().unwrap();
    assert_eq!(refresh.until, asked + 5 * MINUTE);
    assert!(refresh.request.short_cache);
    assert_eq!(readable(&refresh.request), readable(&last));
    // It's a part of what the turn costs.
    let used = |rig: &Rig| rig.turn(1).head.usage;
    let before = used(&rig);
    rig.refreshed(&refresh, Ok(found(9_000)));
    let after = used(&rig);
    assert_eq!(after.cache_read - before.cache_read, 8_996);
    let shown = Event::UsageChanged {
        turn: id(1),
        usage: after,
    };
    assert_eq!(rig.events, [shown]);

    // After three in a row, it costs more than it saves.
    assert_eq!(rig.repeated_in(HOUR), [270, 540]);
    rig.ran(running, outcome("It's in line 7.", false));
    rig.reply_with(vec![call("shell", "{}")], 10_000);
    let running = rig.check(false, None);
    assert_eq!(rig.repeated_in(2 * AGAIN).len(), 2);
    rig.ran(running, outcome("Done.", false));
    rig.reply_with(vec![text("Fixed.")], 11_000);
    // Otherwise, its session would stay open for nothing.
    assert!(matches!(
        rig.actions.last(),
        Some(Action::Wake { at: None })
    ));
    // Whatever the user has said about their own conversations.
    rig.agent.keeps_cache(true);
    assert_eq!(rig.repeated_in(3 * HOUR), [0; 0]);
}

/// If a request had to be sent a second time, its server has the conversation from then on.
#[test]
fn a_second_try_is_also_kept() {
    let mut rig = Rig::delegated(brief());
    let (request, _) = rig.ask();
    rig.now = rig.now + 3 * MINUTE;
    let error = error(ModelErrorKind::Connection, None);
    rig.send(Input::ReplyFailed { request, error }).unwrap();
    rig.now = rig.wanted_wake().unwrap();
    rig.send(Input::Wake).unwrap();
    assert_eq!(rig.repeated_in(10 * MINUTE), [270, 540]);
}

/// If a run has reached its limit, or if the user stops it, its model isn't asked again.
#[test]
fn nothing_is_kept_for_what_has_to_end() {
    let work = id(1);
    let message = "It has cost enough.".into();
    let halt = Input::Halt { work, message };
    let stop = Input::Stop { turn: id(1) };
    for (end, waits) in [(stop, false), (halt.clone(), false), (halt, true)] {
        let mut rig = Rig::new();
        rig.send(Input::UseModel(brief())).unwrap();
        let Input::Prompt(mut prompt) = say(1, "Look at the issues.", Delivery::Queue) else {
            unreachable!("it's a prompt");
        };
        prompt.work = Some(work);
        rig.send(Input::Prompt(prompt)).unwrap();
        rig.reply_with(vec![call("shell", "{}")], 9_000);
        let running = rig.check(false, None);
        if waits {
            let task = ToolOutcome {
                background: Some(Background::Task),
                ..outcome("It goes on.", false)
            };
            rig.ran(running, task);
            rig.reply_with(vec![text("Now I wait.")], 10_000);
        }
        assert_eq!(rig.repeated_in(AGAIN), [270]);
        rig.send(end).unwrap();
        assert_eq!(rig.repeated_in(HOUR), [0; 0]);
    }
}
/// An agent can also end its turn and go on by itself when its tests are through.
#[test]
fn it_also_comes_while_an_agent_waits_for_its_task() {
    for (kind, times) in [(Background::Task, 3), (Background::Server, 0)] {
        let mut rig = Rig::delegated(brief());
        rig.reply_with(vec![call("shell", "{}")], 9_000);
        let left = rig.check(false, None);
        let goes_on = ToolOutcome {
            background: Some(kind),
            ..outcome("It goes on.", false)
        };
        rig.ran(left, goes_on);
        rig.reply_with(vec![text("Now I wait.")], 10_000);
        assert_eq!(rig.agent.status(), Status::Idle);
        rig.events.clear();
        let used = |rig: &Rig| rig.turn(1).head.usage.cache_read;
        let before = used(&rig);
        assert_eq!(rig.repeated_in(HOUR).len(), times);
        // It's a part of what that turn costs, but nobody hears any more of one that's over.
        let each = rig.agent.context().used - 4;
        assert_eq!(used(&rig) - before, each * times as u64);
        assert_eq!(rig.events, []);
    }
}
/// The five minutes begin with the request, and a thought can take longer.
#[test]
fn it_also_comes_while_the_model_is_still_replying() {
    let mut rig = Rig::delegated(brief());
    rig.reply_with(vec![call("shell", "{}")], 9_000);
    let running = rig.check(false, None);
    assert_eq!(rig.repeated_in(AGAIN), [270]);
    rig.ran(running, outcome("It's in line 7.", false));
    let asked = rig.now;
    let (request, sent) = rig.ask();
    rig.actions.push(Action::Ask {
        id: request,
        request: sent.clone(),
    });
    rig.now = rig.now + AGAIN;
    let piece = ReplyEvent::Thinking("Hm".into());
    let event = piece.clone();
    rig.send(Input::Reply { request, event }).unwrap();
    let refresh = rig.refresh().unwrap();
    assert_eq!(readable(&refresh.request), readable(&sent));
    rig.refreshed(&refresh, Ok(found(10_000)));
    assert_eq!(rig.repeated_in(AGAIN + MINUTE), [270]);
    // These were all for the same request, so there's one left.
    rig.reply_with(vec![call("shell", "{}")], 10_000);
    rig.check(false, None);
    assert_eq!(rig.repeated_in(HOUR).len(), 1);
    let last = rig.entries().into_iter().rev();
    let mut last = last.filter(|entry| matches!(entry.record, Record::Refreshing { .. }));
    let after = last.next().unwrap().at.since(asked + 3 * AGAIN);
    assert!(after < Duration::from_secs(1), "{after:?}");

    // If the user has chosen another model, the next request goes there.
    let mut rig = Rig::delegated(brief());
    let (request, _) = rig.ask();
    rig.send(Input::UseModel(model("other"))).unwrap();
    let event = piece;
    rig.send(Input::Reply { request, event }).unwrap();
    assert_eq!(rig.repeated_in(HOUR), [0; 0]);
}

/// What was written for a few minutes can't be kept for an hour. So that only begins when all of it is written
/// again anyway.
#[test]
fn if_the_user_goes_on_with_it_the_next_stretch_is_like_their_others() {
    let mut rig = Rig::delegated(brief());
    rig.agent.keeps_cache(true);
    rig.reply_with(vec![text("Fixed.")], 60_000);
    rig.send(say(2, "And the tests?", Delivery::Queue)).unwrap();
    assert!(
        rig.reply_with(vec![call("shell", "{}")], 61_000)
            .short_cache
    );
    let running = rig.check(false, None);
    assert_eq!(rig.repeated_in(AGAIN), [270]);
    rig.ran(running, outcome("They pass.", false));
    rig.reply_with(vec![text("They pass.")], 62_000);
    assert_eq!(rig.sit_through(2 * HOUR), 0);
    for (number, is_short) in [(3, true), (4, false)] {
        if !is_short {
            let new = ToolSpec {
                name: "new".into(),
                ..rig.setup.tools[0].clone()
            };
            rig.setup.tools = rig.setup.tools.iter().cloned().chain([new]).collect();
            rig.agent.set_setup(rig.setup.clone());
        }
        // Agents may still write to it, too.
        rig.send(delegate(number, "Go on.")).unwrap();
        let sent = rig.reply_with(vec![text("Done.")], 63_000);
        assert_eq!(sent.short_cache, is_short);
        rig.crash();
        rig.agent.keeps_cache(true);
        rig.send(Input::Wake).unwrap();
        assert_eq!(rig.sit_through(HOUR), usize::from(!is_short));
    }
}

/// In one that the user has begun, an agent can also say something.
#[test]
fn a_conversation_of_the_user_is_kept_for_an_hour() {
    let mut rig = Rig::new();
    rig.send(Input::UseModel(brief())).unwrap();
    rig.send(say(1, "Find the bug.", Delivery::Queue)).unwrap();
    rig.reply_with(vec![text("Fixed.")], 9_000);
    rig.send(delegate(2, "Are you done?")).unwrap();
    assert!(!rig.reply_with(vec![call("shell", "{}")], 9_000).short_cache);
    rig.check(false, None);
    assert_eq!(rig.repeated_in(HOUR), [0; 0]);
}

/// The host has died, or another one has taken over, and nobody knows what has come of it.
#[test]
fn nobody_sends_it_twice() {
    for is_handover in [false, true] {
        let mut rig = Rig::at_leisure(claude(), 60_000);
        rig.now = rig.now + 57 * MINUTE;
        rig.send(Input::Wake).unwrap();
        assert!(rig.refresh().is_some());
        match is_handover {
            true => rig.hand_over(),
            false => rig.crash(),
        }
        rig.agent.keeps_cache(true);
        rig.send(Input::Wake).unwrap();
        assert!(rig.refresh().is_none());
        assert_eq!(rig.sit_through(HOUR), 0);
        rig.send(say(2, "And the tests?", Delivery::Queue)).unwrap();
        rig.work_and_rest(61_000);
        assert_eq!(rig.sit_through(HOUR), 1);
    }
}

/// Nothing of the conversation is in the cache after that.
#[test]
fn it_doesnt_come_while_a_summary_is_written() {
    let mut rig = Rig::delegated(ModelChoice {
        max_input_tokens: 100_000,
        ..brief()
    });
    let is_summary = |rig: &Rig| {
        let mut events = rig.events.iter();
        events.any(|event| matches!(event, Event::Summarising { .. }))
    };
    let mut tokens = 9_000;
    while !is_summary(&rig) {
        tokens += 15_000;
        let long = text(&"x".repeat(50_000));
        rig.reply_with(vec![long, call("shell", "{}")], tokens);
        let running = rig.check(false, None);
        rig.ran(running, outcome("Done.", false));
        assert!(rig.entries().len() < 200, "there was never a summary");
    }
    assert_eq!(rig.repeated_in(HOUR), [0; 0]);
}
