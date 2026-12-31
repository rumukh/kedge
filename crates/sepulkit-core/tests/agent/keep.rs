//! Keeping a conversation in the server's cache while nobody asks anything.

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
                self.actions.push(Action::Wake { at });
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
            wanted = Some(at);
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
        // The server doesn't have it any more, although it should.
        (Ok(not_found), true),
        // The user has reached a limit or has no credits any more.
        (Err(RateLimited), false),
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
