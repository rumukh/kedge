//! What goes on in the background after its call has returned.

use sepulkit_core::{
    agent::{CallEnd, InBackground, Left, Stopped},
    tool::Background,
};

use super::*;

/// What a call says that has let go of its command.
fn goes_on(kind: Background) -> ToolOutcome {
    ToolOutcome {
        details: json!({ "folder": "/" }),
        background: Some(kind),
        ..outcome("It goes on.", false)
    }
}

const LATER: Duration = Duration::from_secs(60);
/// Longer than the agent waits for others.
const A_MOMENT: Duration = Duration::from_millis(2_100);

impl Rig {
    /// The agent has set this going in its turn, and has nothing else to do.
    fn with_background(kinds: &[Background]) -> (Self, Vec<ExecutionId>) {
        let mut rig = Self::new();
        let calls = rig.leaves(say(1, "build", Delivery::Queue), kinds);
        assert_eq!(rig.agent.status(), Status::Idle);
        (rig, calls)
    }

    /// The turn of this prompt sets these going, and that's all.
    fn leaves(&mut self, prompt: Input, kinds: &[Background]) -> Vec<ExecutionId> {
        self.send(prompt).unwrap();
        let calls = kinds.iter().map(|kind| self.leave(*kind)).collect();
        self.reply(vec![text("It's running.")]);
        calls
    }

    /// The last thing that the model gets when it's asked now. It has nothing to do.
    fn hears(&mut self) -> String {
        self.wait(A_MOMENT);
        self.reply(vec![text("ok")]).pop().unwrap()
    }

    /// The prompts of all turns until now, and whose work they did.
    fn works(&self) -> Vec<(String, Option<PromptId>)> {
        let started = self.events.iter().filter_map(|event| match event {
            Event::TurnStarted { message, work, .. } => Some((message, *work)),
            _ => None,
        });
        let words = started.map(|(message, work)| match &message.parts[..] {
            [Part::Text(text), ..] => (text.clone(), work),
            _ => panic!("no words"),
        });
        words.collect()
    }

    /// The next reply starts something that goes on without its call.
    fn leave(&mut self, kind: Background) -> ExecutionId {
        let number = self.agent.background().len();
        self.reply(vec![call("shell", &format!("{{\"n\":{number}}}"))]);
        let call = self.check(false, None);
        assert_eq!(self.runs().len(), 1);
        self.ran(call, goes_on(kind));
        call
    }

    fn end(&mut self, call: ExecutionId, words: &str) -> Taken {
        let outcome = outcome(words, false);
        self.send(Input::BackgroundEnded { call, outcome }).unwrap()
    }

    fn is_silent(&mut self, call: ExecutionId) -> Taken {
        let parts = vec![Part::Text("It's silent.".into())];
        self.send(Input::BackgroundSilent { call, parts }).unwrap()
    }

    fn waits_for(&self) -> Vec<ExecutionId> {
        self.agent.waits_for().map(|it| it.call).collect()
    }

    fn stop(&mut self, call: ExecutionId, why: Stopped) -> Option<ExecutionId> {
        self.send(Input::StopBackground { call, why }).unwrap();
        self.stops()
    }

    /// What the host should stop in the background.
    fn stops(&mut self) -> Option<ExecutionId> {
        self.take(|action| match action {
            Action::EndBackground { call } => Some(*call),
            _ => None,
        })
    }

    fn detaches(&mut self) -> Option<ExecutionId> {
        self.take(|action| match action {
            Action::Detach { call } => Some(*call),
            _ => None,
        })
    }
}

#[test]
fn the_end_of_a_task_wakes_the_agent() {
    let (mut rig, calls) = Rig::with_background(&[Background::Task]);
    let [task] = rig.agent.background() else {
        panic!("nothing goes on");
    };
    let title = "shell {\"n\":0}".to_owned();
    let (call, kind, since) = (calls[0], Background::Task, task.since);
    let expected = InBackground {
        call,
        kind,
        title,
        since,
        turn: Some(id(1)),
        work: None,
        details: json!({ "folder": "/" }),
        by: Vec::new(),
        approved_by: None,
        is_silent: false,
    };
    assert_eq!(*task, expected);
    assert!(rig.agent.is_at_rest() && rig.agent.is_unfinished() && !rig.agent.is_done());

    rig.wait(LATER);
    assert!(rig.asks_nothing());
    assert_eq!(rig.end(call, "It's built."), Taken::Done);
    assert_eq!(rig.end(call, "It's built."), Taken::TooLate);
    assert!(rig.asks_nothing() && !rig.agent.is_done());
    assert_eq!(
        (rig.waits_for(), rig.agent.background()),
        (vec![call], &[][..])
    );
    rig.wait(A_MOMENT);
    let sent = rig.reply(vec![text("It's ready.")]);
    assert_eq!(
        sent[2..],
        [
            "Result: It goes on.",
            "Model: It's running.",
            "Sepulkit: It's built."
        ]
    );
    assert!(rig.agent.is_done() && !rig.agent.is_unfinished());

    // It's a turn like any other, but clients haven't seen its prompt waiting.
    let started = rig.events.iter().rev().find_map(|event| match event {
        Event::TurnStarted {
            message, waited, ..
        } => Some((message.author, *waited)),
        _ => None,
    });
    assert_eq!(started, Some((Author::Sepulkit, false)));
    assert_eq!(rig.ends().len(), 2);
}

/// Something else can go on in a session that has nothing to do with what the user does there.
#[test]
fn no_turn_does_the_work_of_two() {
    let (mut rig, users) = Rig::with_background(&[Background::Task; 3]);
    let own = rig.leaves(run(2, "test"), &[Background::Task; 3]);
    rig.events.clear();
    // Both end together, and everything of one work comes along with the first end.
    rig.end(own[0], "Tested.");
    rig.end(users[0], "Built.");
    rig.end(own[1], "Tested, too.");
    rig.wait(A_MOMENT);
    let sent = rig.reply(vec![text("ok")]);
    let last = &sent[sent.len() - 2..];
    assert_eq!(last, ["Sepulkit: Tested.", "Sepulkit: Tested, too."]);
    assert_eq!(rig.hears(), "Sepulkit: Built.");

    // While one works, the other one waits.
    rig.send(say(3, "Go on", Delivery::Queue)).unwrap();
    rig.reply(vec![call("shell", "{\"test\":1}")]);
    let test = rig.check(false, None);
    rig.end(own[2], "Tested at last.");
    rig.is_silent(users[1]);
    assert_eq!(rig.waits_for(), [own[2], users[2]]);
    rig.ran(test, outcome("PASS", false));
    let sent = rig.reply(vec![text("ok")]);
    let last = &sent[sent.len() - 2..];
    assert_eq!(last, ["Result: PASS", "Sepulkit: It's silent."]);
    assert_eq!(rig.hears(), "Sepulkit: Tested at last.");

    let own = Some(id(2));
    let expected = [
        ("Tested.", own),
        ("Built.", None),
        ("Go on", None),
        ("Tested at last.", own),
    ];
    assert_eq!(
        rig.works(),
        expected.map(|(words, work)| (words.to_owned(), work))
    );
    // It's also in what was saved.
    let turns = rig.events.iter().filter_map(|event| match event {
        Event::TurnStarted { turn, work, .. } => Some((*turn, *work)),
        _ => None,
    });
    let turns: Vec<_> = turns.collect();
    rig.hand_over();
    for (turn, work) in turns {
        assert_eq!(rig.turn(turn.0.as_u128()).head.work, work);
    }
}

/// Two can have something in the background. So whoever looks at the turns knows what each one goes on from.
#[test]
fn a_turn_says_which_one_it_goes_on_from() {
    let mut rig = Rig::new();
    let first = rig.leaves(say(1, "build", Delivery::Queue), &[Background::Task; 2]);
    let second = rig.leaves(say(2, "test", Delivery::Queue), &[Background::Task]);
    rig.events.clear();
    rig.end(first[0], "Built.");
    assert_eq!(rig.hears(), "Sepulkit: Built.");
    rig.end(second[0], "Tested.");
    assert_eq!(rig.hears(), "Sepulkit: Tested.");
    rig.is_silent(first[1]);
    assert_eq!(rig.hears(), "Sepulkit: It's silent.");
    rig.send(say(3, "Go on", Delivery::Queue)).unwrap();
    let from = rig.events.iter().filter_map(|event| match event {
        Event::TurnStarted { goes_on_from, .. } => Some(*goes_on_from),
        _ => None,
    });
    let expected = [Some(id(1)), Some(id(2)), Some(id(1)), None];
    assert_eq!(from.collect::<Vec<_>>(), expected);
}

/// The next host still knows whose work it is, and that everything has ended with the last one.
#[test]
fn a_crash_doesnt_mix_them_either() {
    let (mut rig, _) = Rig::with_background(&[Background::Task]);
    rig.leaves(run(2, "test"), &[Background::Task]);
    rig.events.clear();
    rig.crash();
    for _ in 0..2 {
        assert!(rig.hears().starts_with("Sepulkit: "));
    }
    assert!(rig.agent.is_done());
    let works = rig.works().into_iter().map(|(_, work)| work);
    assert_eq!(works.collect::<Vec<_>>(), [None, Some(id(2))]);
}

/// Until its limit, everything counts that follows from its prompt.
#[test]
fn a_limit_also_counts_for_what_would_start_later() {
    let halt = |work| Input::Halt {
        work: id(work),
        message: "It has cost enough.".into(),
    };
    for silent in [false, true] {
        let mut rig = Rig::new();
        let calls = rig.leaves(run(1, "build"), &[Background::Task; 3]);
        assert_eq!(rig.send(halt(7)), Err(Refusal::NotRunning));
        if silent {
            for call in &calls {
                rig.is_silent(*call);
            }
            assert_eq!(
                rig.agent.left_by(Some(id(1))),
                Left::Awaited,
                "it has to hear that"
            );
            rig.hears();
        }
        let left = [Left::Awaited, Left::Silent][usize::from(silent)];
        assert_eq!(rig.agent.left_by(Some(id(1))), left);
        rig.send(halt(1)).unwrap();
        rig.events.clear();
        rig.end(calls[0], "It's built.");
        rig.wait(A_MOMENT);
        assert!(rig.asks_nothing());
        let [(woken, TurnEnd::Failed(failure))] = &rig.ends()[..] else {
            panic!("{:?}", rig.ends());
        };
        assert_eq!(failure.kind, FailureKind::Limit);
        assert_eq!(rig.agent.failed().unwrap().1, Some(id(1)));
        let woken = *woken;
        // Nothing of it starts by itself any more.
        rig.end(calls[1], "It's tested.");
        rig.wait(LATER);
        assert!(rig.asks_nothing() && rig.agent.is_done());

        // Whoever raises the limit lets it go on, with everything that has happened since then.
        rig.send(Input::Resume { turn: woken }).unwrap();
        let sent = rig.reply(vec![text("Both are through.")]);
        let last = &sent[sent.len() - 2..];
        assert_eq!(last, ["Sepulkit: It's built.", "Sepulkit: It's tested."]);

        // What the user does in between changes nothing about that.
        rig.send(halt(1)).unwrap();
        rig.send(say(2, "How is it?", Delivery::Queue)).unwrap();
        rig.reply(vec![text("Good.")]);
        rig.end(calls[2], "It's packed.");
        rig.wait(A_MOMENT);
        assert!(rig.asks_nothing());
        assert_eq!(rig.agent.failed().unwrap().1, Some(id(1)));
    }
}

/// Another agent has something to say. If it doesn't work for anybody else, that's about what the user does.
fn agent_says(work: Option<u128>, number: u128, text: &str, delivery: Delivery) -> Input {
    let Input::Prompt(prompt) = say(number, text, delivery) else {
        unreachable!("it's a prompt")
    };
    Input::Prompt(Prompt {
        work: work.map(id),
        from_agent: true,
        ..prompt
    })
}

/// It does the same work.
fn say_for(work: u128, number: u128, text: &str, delivery: Delivery) -> Input {
    agent_says(Some(work), number, text, delivery)
}

/// So that work goes on, together with what it has left. Whoever else steers or writes would take over.
#[test]
fn a_word_for_the_same_work_is_no_takeover() {
    for steers in [false, true] {
        let mut rig = Rig::new();
        rig.send(run(1, "check")).unwrap();
        let tests = rig.leave(Background::Task);
        let delivery = match steers {
            true => Delivery::Steer,
            false => {
                let (request, _) = rig.ask();
                let error = error(ModelErrorKind::SignInNeeded, None);
                rig.send(Input::ReplyFailed { request, error }).unwrap();
                Delivery::Queue
            }
        };
        rig.send(say_for(1, 2, "One is red", delivery)).unwrap();
        if steers {
            rig.reply(vec![call("shell", "{\"n\":7}")]);
            assert_eq!(rig.ends(), [(id(1), TurnEnd::Steered)]);
        }
        assert_eq!(rig.hears(), "User: One is red");
        assert_eq!(rig.agent.left_by(Some(id(1))), Left::Awaited);
        rig.end(tests, "PASS");
        assert_eq!(rig.hears(), "Sepulkit: PASS");
        let works = rig.works().into_iter().map(|(_, work)| work);
        assert_eq!(works.collect::<Vec<_>>(), [Some(id(1)); 3]);
    }
}

/// Another agent has given it some work, and then a second time. By then, that one had reached its limit.
#[test]
fn a_limit_also_counts_for_what_waits_and_only_until_it_is_a_higher_one() {
    for is_higher in [false, true] {
        let mut rig = Rig::new();
        rig.send(say(1, "What's new?", Delivery::Queue)).unwrap();
        let more = say_for(9, 2, "Look at this", Delivery::Queue);
        rig.send(more).unwrap();
        let (work, message) = (id(9), "It has cost enough.".into());
        assert_eq!(rig.send(Input::Lift { work }), Ok(Taken::Already));
        rig.send(Input::Halt { work, message }).unwrap();
        if is_higher {
            assert_eq!(rig.send(Input::Lift { work }), Ok(Taken::Done));
        }
        rig.send(say(3, "And this?", Delivery::Queue)).unwrap();
        rig.reply(vec![text("Nothing.")]);
        if is_higher {
            assert_eq!(rig.hears(), "User: Look at this");
        }
        assert_eq!(rig.hears(), "User: And this?");
        let ends = rig.ends().into_iter().map(|(turn, end)| {
            let has_failed = matches!(end, TurnEnd::Failed(it) if it.kind == FailureKind::Limit);
            (turn, has_failed)
        });
        let ends: Vec<_> = ends.collect();
        assert_eq!(ends, [(id(1), false), (id(2), !is_higher), (id(3), false)]);
    }
}

/// The user may have written what comes next, or wait for something. They don't even know that this has
/// a limit.
#[test]
fn a_limit_is_nothing_to_others() {
    for waits in [false, true] {
        let (mut rig, users) = Rig::with_background(&[Background::Task]);
        rig.send(run(2, "test")).unwrap();
        let own = rig.leave(Background::Task);
        rig.reply(vec![call("shell", "{\"n\":7}")]);
        let last = rig.check(false, None);
        if waits {
            rig.send(say(3, "Tidy up", Delivery::Queue)).unwrap();
        }
        let (work, message) = (id(2), "It has cost enough.".into());
        rig.send(Input::Halt { work, message }).unwrap();
        rig.runs();
        rig.ran(last, outcome("done", false));
        assert_eq!(rig.ends().last().unwrap().0, id(2));
        if waits {
            assert_eq!(rig.hears(), "User: Tidy up");
        }
        rig.end(users[0], "It's built.");
        assert_eq!(rig.waits_for()[0], users[0]);
        assert_eq!(rig.hears(), "Sepulkit: It's built.");
        // It isn't the last one any more, but it's still over.
        rig.end(own, "PASS");
        rig.wait(LATER);
        assert!(rig.asks_nothing() && rig.agent.is_done());
        assert_eq!(rig.agent.status(), Status::Idle);
        assert!(rig.agent.is_broken_off(Some(work)));
        // Whoever goes on with it later gets that, too.
        rig.send(Input::Lift { work }).unwrap();
        rig.send(say_for(2, 4, "Go on", Delivery::Queue)).unwrap();
        let sent = rig.reply(vec![text("ok")]);
        assert_eq!(sent[sent.len() - 2..], ["User: Go on", "Sepulkit: PASS"]);
    }
}

/// The user has stopped their agent, or it has failed. Then an automation begins, and neither of the two
/// notices anything of the other one.
#[test]
fn what_the_user_has_stopped_does_not_come_back_with_somebody_else() {
    let (later, now) = (Delivery::Queue, Delivery::Steer);
    for (stops, delivery) in [(false, later), (true, later), (false, now), (true, now)] {
        let mut rig = Rig::new();
        rig.send(say(1, "build", Delivery::Queue)).unwrap();
        let users = [rig.leave(Background::Task), rig.leave(Background::Task)];
        let early = run(2, "test");
        rig.send(early).unwrap();
        let (request, _) = rig.ask();
        rig.send(say(3, "And then pack it", delivery)).unwrap();
        if stops {
            rig.send(Input::Stop { turn: id(1) }).unwrap();
        } else {
            let error = error(ModelErrorKind::SignInNeeded, None);
            rig.send(Input::ReplyFailed { request, error }).unwrap();
        }
        // The automation has waited for the end of that turn, and nothing else.
        assert_eq!(rig.agent.turn(), Some(id(2)));
        assert!(rig.agent.is_broken_off(None) && !rig.agent.is_broken_off(Some(id(2))));
        rig.end(users[0], "It's built.");
        let own = rig.leave(Background::Task);
        rig.reply(vec![text("It's running.")]);
        rig.wait(LATER);
        assert!(rig.asks_nothing());
        assert_eq!(rig.waits_for(), [own]);
        assert_eq!(rig.agent.left_by(None), Left::Nothing);

        // What it waits for still wakes it. What the user has waited for doesn't, also if it only ends now.
        rig.end(users[1], "It's signed.");
        rig.end(own, "PASS");
        assert_eq!(rig.hears(), "Sepulkit: PASS");
        rig.send(run(4, "lint")).unwrap();
        assert_eq!(rig.hears(), "User: lint");
        let works = |rig: &Rig| {
            let works = rig.works().into_iter().map(|(_, work)| work);
            works.collect::<Vec<_>>()
        };
        let own = Some(id(2));
        assert_eq!(works(&rig), [None, own, own, Some(id(4))]);
        rig.crash();
        rig.wait(LATER);
        assert!(rig.asks_nothing() && rig.agent.is_done());
        assert_eq!(rig.agent.waiting().len(), 3);

        // With the next word of the user, all of it goes on.
        rig.send(say(5, "Go on", Delivery::Queue)).unwrap();
        let sent = rig.reply(vec![text("ok")]);
        assert_eq!(
            sent[sent.len() - 3..],
            [
                "User: Go on",
                "Sepulkit: It's built.",
                "Sepulkit: It's signed."
            ]
        );
        assert_eq!(rig.hears(), "User: And then pack it");
        assert_eq!(works(&rig), [None, None]);
        assert!(rig.agent.waiting().is_empty());
    }
}

/// After a stop, the user wants to go on with something that they had written, or with something else. By then, an
/// automation is at work. So that comes right after it, before everything that's older.
#[test]
fn whatever_the_user_wants_comes_after_the_turn_of_somebody_else() {
    for is_new in [false, true] {
        let mut rig = Rig::new();
        rig.send(say(1, "build", Delivery::Queue)).unwrap();
        rig.ask();
        rig.send(say(2, "Deploy it", Delivery::Queue)).unwrap();
        rig.send(say(3, "Pack it", Delivery::Queue)).unwrap();
        rig.send(Input::Stop { turn: id(1) }).unwrap();
        rig.send(run(4, "test")).unwrap();
        if is_new {
            rig.send(say(5, "Fix it first", Delivery::Queue)).unwrap();
        } else {
            let start = || Input::StartPrompt(id(3));
            assert_eq!(rig.send(start()), Ok(Taken::Done));
            assert_eq!(rig.send(start()), Err(Refusal::Busy), "it comes next");
        }
        assert_eq!(rig.agent.turn(), Some(id(4)));
        assert_eq!(rig.hears(), "User: test");
        let next = ["User: Pack it", "User: Fix it first"][usize::from(is_new)];
        assert_eq!(rig.hears(), next);
        assert_eq!(rig.hears(), "User: Deploy it");
    }
}

/// The user wanted something right away, and then they've stopped the agent. Now they want something else first,
/// also if that needs a second try. They also may have written both in another order. If they change what waits, they
/// want that right away again.
#[test]
fn what_should_have_come_at_once_does_not_get_in_before_something_newer() {
    for (now, later) in [(2, 3), (3, 2)] {
        let mut rig = Rig::new();
        rig.send(say(1, "build", Delivery::Queue)).unwrap();
        rig.reply(vec![call("shell", "{\"n\":1}")]);
        let build = rig.check(false, None);
        rig.runs();
        for number in [2, 3] {
            let (words, delivery) = match number == now {
                true => ("Only the tests", Delivery::Steer),
                false => ("Pack it", Delivery::Queue),
            };
            rig.send(say(number, words, delivery)).unwrap();
        }
        rig.send(Input::Stop { turn: id(1) }).unwrap();
        rig.ran(build, outcome("Stopped.", true));
        assert!(rig.asks_nothing());
        rig.send(Input::StartPrompt(id(later))).unwrap();
        let (request, _) = rig.ask();
        let error = error(ModelErrorKind::SignInNeeded, None);
        rig.send(Input::ReplyFailed { request, error }).unwrap();
        rig.send(Input::Resume { turn: id(later) }).unwrap();
        assert_eq!(rig.agent.turn(), Some(id(later)));
        if now == 2 {
            assert_eq!(rig.hears(), "User: Pack it");
            assert_eq!(rig.hears(), "User: Only the tests");
            continue;
        }
        let changed = say(now, "Only the quick tests", Delivery::Steer);
        rig.send(changed).unwrap();
        rig.reply(vec![call("shell", "{\"n\":2}")]);
        assert_eq!(rig.ends().last(), Some(&(id(later), TurnEnd::Steered)));
        assert_eq!(rig.hears(), "User: Only the quick tests");
    }
}

/// The user has stopped their agent and says what to do instead. Until it has really stopped, an automation comes,
/// and another agent writes something.
#[test]
fn nobody_gets_in_before_what_the_user_has_said() {
    let mut rig = Rig::new();
    rig.send(say(1, "build", Delivery::Queue)).unwrap();
    rig.reply(vec![call("shell", "{\"n\":1}")]);
    let build = rig.check(false, None);
    rig.runs();
    rig.send(say(2, "Deploy it", Delivery::Queue)).unwrap();
    rig.send(Input::Stop { turn: id(1) }).unwrap();
    rig.send(say(3, "Fix it first", Delivery::Queue)).unwrap();
    rig.send(run(4, "test")).unwrap();
    rig.send(agent_says(None, 5, "Look here", Delivery::Queue))
        .unwrap();
    rig.ran(build, outcome("Stopped.", true));
    assert_eq!(rig.ends(), [(id(1), TurnEnd::Stopped)]);
    let heard = [(); 4].map(|()| rig.hears());
    let expected = ["Fix it first", "Deploy it", "test", "Look here"];
    assert_eq!(heard, expected.map(|text| format!("User: {text}")));
}

/// The user has stopped their agent, and something that they had written waits. A task of theirs goes on. Then another
/// agent has something to say, maybe even before theirs has really stopped. That's all that starts.
#[test]
fn another_agent_brings_nothing_back_that_the_user_has_stopped() {
    let (later, now) = (Delivery::Queue, Delivery::Steer);
    for (is_early, delivery) in [(false, later), (false, now), (true, later), (true, now)] {
        let mut rig = Rig::new();
        rig.send(say(1, "build", Delivery::Queue)).unwrap();
        let users = rig.leave(Background::Task);
        rig.reply(vec![call("shell", "{\"n\":2}")]);
        let build = rig.check(false, None);
        rig.runs();
        rig.send(say(2, "Deploy it", Delivery::Queue)).unwrap();
        rig.send(Input::Stop { turn: id(1) }).unwrap();
        let report = agent_says(None, 3, "My part is done", delivery);
        if is_early {
            rig.send(report.clone()).unwrap();
        }
        rig.ran(build, outcome("Stopped.", true));
        if !is_early {
            assert!(rig.asks_nothing());
            rig.send(report).unwrap();
        }
        // What it does because of that goes on as always.
        assert_eq!(rig.agent.turn(), Some(id(3)));
        let own = rig.leave(Background::Task);
        rig.reply(vec![text("Then I'm testing it.")]);
        rig.end(users, "It's built.");
        rig.end(own, "PASS");
        rig.crash();
        assert_eq!(rig.hears(), "Sepulkit: PASS");
        rig.wait(LATER);
        assert!(rig.asks_nothing() && rig.agent.is_done());

        rig.send(say(4, "How is it?", Delivery::Queue)).unwrap();
        let heard = [(); 2].map(|()| rig.hears());
        assert!(heard.contains(&"User: Deploy it".to_owned()), "{heard:?}");
        let works = rig.works().into_iter().map(|(_, work)| work);
        assert!(works.skip(1).all(|work| work.is_none()));
    }
}

/// The user stops an automation in a session where something of their own goes on.
#[test]
fn whoever_stops_an_automation_stops_nothing_of_their_own() {
    let (mut rig, users) = Rig::with_background(&[Background::Task]);
    rig.send(run(2, "test")).unwrap();
    let own = rig.leave(Background::Task);
    rig.send(say(3, "Pack it", Delivery::Queue)).unwrap();
    rig.ask();
    rig.send(Input::Stop { turn: id(2) }).unwrap();
    assert_eq!(rig.hears(), "User: Pack it");
    rig.end(own, "PASS");
    rig.end(users[0], "It's built.");
    assert_eq!(rig.hears(), "Sepulkit: It's built.");
    rig.wait(LATER);
    assert!(rig.asks_nothing() && rig.agent.is_done());
    // That's still about the same, so nothing of it gets lost.
    rig.send(say(4, "And the tests?", Delivery::Queue)).unwrap();
    let sent = rig.reply(vec![text("ok")]);
    let last = &sent[sent.len() - 2..];
    assert_eq!(last, ["User: And the tests?", "Sepulkit: PASS"]);
}

/// An automation can't reach the model, and tries again later. In the meantime, the user writes something. They may
/// not even know of it, so it still comes.
#[test]
fn nobody_takes_over_what_only_waits_for_the_network() {
    let mut rig = Rig::new();
    rig.send(run(1, "remind")).unwrap();
    while rig.ends().is_empty() {
        let (request, _) = rig.ask();
        let error = error(ModelErrorKind::Connection, None);
        rig.send(Input::ReplyFailed { request, error }).unwrap();
        rig.wait(Duration::from_secs(600));
    }
    rig.send(say(2, "How is it?", Delivery::Queue)).unwrap();
    assert_eq!(rig.hears(), "User: How is it?");
    assert!(rig.agent.is_broken_off(Some(id(1))));
    rig.send(say_for(1, 3, "Go on", Delivery::Queue)).unwrap();
    assert_eq!(rig.hears(), "User: Go on");
    let works = rig.works().into_iter().map(|(_, work)| work);
    let own = Some(id(1));
    assert_eq!(works.collect::<Vec<_>>(), [own, None, own]);
}

/// The user takes over from an automation and then stops everything. It doesn't know that yet and wants to go on.
#[test]
fn nobody_goes_on_with_what_the_user_has_taken_over() {
    let mut rig = Rig::new();
    let goes_on = |number| match say_for(1, number, "The network is back", Delivery::Wake) {
        Input::Prompt(prompt) => Input::Prompt(Prompt {
            from_agent: false,
            ..prompt
        }),
        other => other,
    };
    rig.send(run(1, "test")).unwrap();
    rig.ask();
    rig.send(Input::Stop { turn: id(1) }).unwrap();
    rig.send(say(2, "Leave it", Delivery::Queue)).unwrap();
    rig.ask();
    rig.send(Input::Stop { turn: id(2) }).unwrap();
    rig.send(goes_on(3)).unwrap();
    rig.wait(LATER);
    assert!(rig.asks_nothing() && rig.agent.is_done());

    // It has failed, and before the session goes on, the user also wants to try that again.
    let mut rig = Rig::new();
    rig.send(run(1, "test")).unwrap();
    let (request, _) = rig.ask();
    let error = error(ModelErrorKind::SignInNeeded, None);
    rig.send(Input::ReplyFailed { request, error }).unwrap();
    rig.send(Input::Hold).unwrap();
    rig.send(say(2, "Leave it", Delivery::Queue)).unwrap();
    rig.send(Input::Resume { turn: id(1) }).unwrap();
    rig.send(Input::Release).unwrap();
    assert_eq!(rig.agent.work_of_turn(), Some(None), "it's theirs");
    assert_eq!(rig.hears(), "User: test");
    assert_eq!(rig.hears(), "User: Leave it");
}

/// Here, another agent has asked for two things, for an automation that's in another session. The user stops that,
/// and it asks for something else, maybe even before this has really stopped. That's how agents work together. But
/// only the user can bring back what they've stopped.
#[test]
fn an_agent_can_ask_for_something_new_after_a_stop() {
    for is_early in [false, true] {
        let mut rig = Rig::new();
        let asks = |rig: &mut Rig, number, text| {
            let asks = say_for(9, number, text, Delivery::Queue);
            rig.send(asks).unwrap();
        };
        asks(&mut rig, 1, "Build it");
        let task = rig.leave(Background::Task);
        rig.reply(vec![call("shell", "{\"n\":2}")]);
        let build = rig.check(false, None);
        rig.runs();
        asks(&mut rig, 2, "Deploy it");
        rig.send(Input::Stop { turn: id(1) }).unwrap();
        if is_early {
            asks(&mut rig, 3, "Only look at it");
        }
        rig.ran(build, outcome("Stopped.", true));
        if !is_early {
            assert!(rig.asks_nothing());
            asks(&mut rig, 3, "Only look at it");
        }
        assert_eq!(rig.hears(), "User: Only look at it");
        assert_eq!(rig.works().last().unwrap().1, Some(id(9)));
        rig.end(task, "It's built.");
        rig.crash();
        rig.wait(LATER);
        assert!(rig.asks_nothing() && rig.agent.is_done());

        rig.send(say(4, "How is it?", Delivery::Queue)).unwrap();
        let heard = [(); 2].map(|()| rig.hears());
        assert!(heard.contains(&"User: Deploy it".to_owned()), "{heard:?}");
        let works = rig.works().into_iter().rev().map(|(_, work)| work);
        assert!(works.take(2).all(|work| work.is_none()));
    }
}

/// While an automation is at work, the user writes something for later. Then they think of something that comes
/// before that, and stop it, or it fails. They said the first thing before that, so it's no answer.
#[test]
fn a_word_from_before_a_stop_is_no_answer_to_it() {
    for (fails, stops_run) in [(false, false), (true, false), (false, true)] {
        let mut rig = Rig::new();
        rig.send(say(1, "build", Delivery::Queue)).unwrap();
        rig.ask();
        rig.send(Input::Stop { turn: id(1) }).unwrap();
        rig.send(run(2, "test")).unwrap();
        let tests = rig.leave(Background::Task);
        rig.reply(vec![call("shell", "{\"n\":2}")]);
        let test = rig.check(false, None);
        rig.runs();
        rig.send(say(3, "Deploy it", Delivery::Queue)).unwrap();
        if stops_run {
            // They've stopped only the automation, so theirs goes on, but it doesn't take over from it.
            rig.send(Input::Stop { turn: id(2) }).unwrap();
            rig.ran(test, outcome("Stopped.", true));
            assert_eq!(rig.hears(), "User: Deploy it");
            rig.end(tests, "PASS");
            rig.wait(LATER);
            assert!(rig.asks_nothing() && rig.agent.is_broken_off(Some(id(2))));
            continue;
        }
        rig.send(say(4, "Fix it first", Delivery::Steer)).unwrap();
        rig.ran(test, outcome("ok", false));
        let (request, _) = rig.ask();
        match fails {
            true => {
                let error = error(ModelErrorKind::SignInNeeded, None);
                rig.send(Input::ReplyFailed { request, error }).unwrap();
            }
            false => _ = rig.send(Input::Stop { turn: id(4) }).unwrap(),
        }
        assert_eq!(rig.agent.turn(), None, "nobody wanted that to go on");
        assert!(rig.asks_nothing());
        rig.send(say(5, "Never mind", Delivery::Queue)).unwrap();
        let heard = [(); 2].map(|()| rig.hears());
        assert_eq!(heard, ["User: Never mind", "User: Deploy it"]);
    }
}

/// The user has said what comes first here, and then they stop an automation so that it begins. That's no reason to
/// ask them once more, and nothing gets in before it.
#[test]
fn a_stopped_run_changes_nothing_about_what_the_user_has_said() {
    let mut rig = Rig::new();
    rig.send(say(1, "build", Delivery::Queue)).unwrap();
    rig.ask();
    rig.send(say(2, "Deploy it", Delivery::Queue)).unwrap();
    rig.send(Input::Stop { turn: id(1) }).unwrap();
    rig.send(run(3, "test")).unwrap();
    rig.send(run(4, "remind")).unwrap();
    rig.send(say(5, "Fix it first", Delivery::Queue)).unwrap();
    rig.ask();
    rig.send(Input::Stop { turn: id(3) }).unwrap();
    assert_eq!(rig.hears(), "User: Fix it first");
}

/// A phone hasn't got the answer, so it sends the prompt once more. By then, that waits for the user.
#[test]
fn a_prompt_that_only_comes_twice_brings_nothing_back() {
    let mut rig = Rig::new();
    let deploy = || say(2, "Deploy it", Delivery::Queue);
    rig.send(say(1, "build", Delivery::Queue)).unwrap();
    let (request, _) = rig.ask();
    rig.send(deploy()).unwrap();
    let error = error(ModelErrorKind::SignInNeeded, None);
    rig.send(Input::ReplyFailed { request, error }).unwrap();
    assert_eq!(rig.send(deploy()), Ok(Taken::Already));
    let report = agent_says(None, 3, "My part is done", Delivery::Queue);
    rig.send(report).unwrap();
    assert_eq!(rig.hears(), "User: My part is done");
    assert_eq!(rig.send(deploy()), Ok(Taken::Already));
    assert_eq!(rig.agent.turn(), None);
}

/// A phone has let a run go on that had failed, and then it's lost. What the user has written for later says nothing
/// about that.
#[test]
fn a_lost_device_hands_nothing_over() {
    let mut rig = Rig::new();
    rig.send(say(1, "build", Delivery::Queue)).unwrap();
    rig.ask();
    rig.send(Input::Stop { turn: id(1) }).unwrap();
    rig.send(run(2, "test")).unwrap();
    rig.leave(Background::Task);
    let (request, _) = rig.ask();
    let error = error(ModelErrorKind::SignInNeeded, None);
    rig.send(Input::ReplyFailed { request, error }).unwrap();
    rig.send_by(Some(LOST), Input::Resume { turn: id(2) });
    rig.send(say(3, "Pack it", Delivery::Queue)).unwrap();
    rig.take_back(LOST);
    assert_eq!(rig.agent.background()[0].work, Some(id(2)));
}

/// A run is stopping, and the user sends what another agent had written for it. That's their word, as if it had
/// stopped already.
#[test]
fn whatever_the_user_sends_during_a_stop_comes_after_it() {
    let mut rig = Rig::new();
    rig.send(run(1, "test")).unwrap();
    rig.reply(vec![call("shell", "{\"n\":1}")]);
    let test = rig.check(false, None);
    rig.runs();
    let report = say_for(1, 2, "One is red", Delivery::Queue);
    rig.send(report).unwrap();
    rig.send(Input::Stop { turn: id(1) }).unwrap();
    rig.send(Input::StartPrompt(id(2))).unwrap();
    rig.ran(test, outcome("Stopped.", true));
    assert_eq!(rig.agent.turn(), Some(id(2)));
    assert_eq!(rig.agent.work_of_turn(), Some(None));
}

/// The user has stopped their own work here. While an automation is at work, another agent has something to tell it, and
/// the user has something else in mind. That comes first, although they've said it a moment later.
#[test]
fn nobody_steers_before_the_user() {
    let mut rig = Rig::new();
    rig.send(say(1, "build", Delivery::Queue)).unwrap();
    rig.ask();
    rig.send(Input::Stop { turn: id(1) }).unwrap();
    rig.send(run(2, "test")).unwrap();
    rig.reply(vec![call("shell", "{\"n\":1}")]);
    let test = rig.check(false, None);
    rig.runs();
    rig.send(say_for(2, 3, "One is red", Delivery::Steer))
        .unwrap();
    rig.send(say(4, "Leave it", Delivery::Steer)).unwrap();
    rig.ran(test, outcome("ok", false));
    assert_eq!(rig.ends().last(), Some(&(id(2), TurnEnd::Steered)));
    assert_eq!(rig.agent.turn(), Some(id(4)));
}

/// The user's turn has failed. Then nothing may start for a moment, and another agent has something to say. If the user
/// lets theirs go on by then, it still has everything that it had left.
#[test]
fn whoever_lets_their_turn_go_on_gets_everything_back() {
    let mut rig = Rig::new();
    rig.send(say(1, "build", Delivery::Queue)).unwrap();
    let task = rig.leave(Background::Task);
    let (request, _) = rig.ask();
    let error = error(ModelErrorKind::SignInNeeded, None);
    rig.send(Input::ReplyFailed { request, error }).unwrap();
    rig.send(Input::Hold).unwrap();
    rig.send(agent_says(None, 2, "My part is done", Delivery::Queue))
        .unwrap();
    assert_eq!(rig.waits_for(), []);
    rig.send(Input::Resume { turn: id(1) }).unwrap();
    assert_eq!(rig.waits_for(), [task]);
}

/// Nothing starts at the moment, and the user sends something that has waited for them. Every window has to know that it
/// comes next.
#[test]
fn what_is_sent_while_nothing_starts_is_shown() {
    let mut rig = Rig::new();
    rig.send(say(1, "build", Delivery::Queue)).unwrap();
    rig.ask();
    rig.send(say(2, "Pack it", Delivery::Steer)).unwrap();
    rig.send(Input::Stop { turn: id(1) }).unwrap();
    rig.send(Input::Hold).unwrap();
    rig.events.clear();
    rig.send(Input::StartPrompt(id(2))).unwrap();
    let shown = rig.events.iter().filter_map(|event| match event {
        Event::PromptWaiting(prompt) => Some((prompt.id, prompt.delivery)),
        _ => None,
    });
    assert_eq!(shown.collect::<Vec<_>>(), [(id(2), Delivery::Queue)]);
}

/// Until the agent has stopped, the user writes two things. They come in this order. If they take the first one back,
/// the other one still comes before what they had written before the stop, unless they send that now.
#[test]
fn what_the_user_says_during_a_stop_comes_in_its_order() {
    for (change, expected) in [
        ("nothing", ["Fix it first", "Deploy it", "Then pack it"]),
        ("takes back", ["Then pack it", "Deploy it", ""]),
        ("sends", ["Deploy it", "Fix it first", "Then pack it"]),
    ] {
        let mut rig = Rig::new();
        rig.send(say(1, "build", Delivery::Queue)).unwrap();
        rig.reply(vec![call("shell", "{\"n\":1}")]);
        let build = rig.check(false, None);
        rig.runs();
        rig.send(say(2, "Deploy it", Delivery::Queue)).unwrap();
        rig.send(Input::Stop { turn: id(1) }).unwrap();
        rig.send(say(3, "Fix it first", Delivery::Queue)).unwrap();
        rig.send(say(4, "Then pack it", Delivery::Queue)).unwrap();
        match change {
            "takes back" => _ = rig.send(Input::RemovePrompt(id(3))).unwrap(),
            "sends" => _ = rig.send(Input::StartPrompt(id(2))).unwrap(),
            _ => {}
        }
        rig.ran(build, outcome("Stopped.", true));
        for text in expected.iter().filter(|text| !text.is_empty()) {
            assert_eq!(rig.hears(), format!("User: {text}"), "{change}");
        }
        assert!(rig.asks_nothing());
    }
}

/// Another agent has reported after a stop. The user says something for later, then they stop that turn, and before it
/// has ended, they have something else in mind. What they had written before the stop comes after that.
#[test]
fn nothing_from_before_a_stop_comes_before_a_new_word() {
    let mut rig = Rig::new();
    rig.send(say(1, "build", Delivery::Queue)).unwrap();
    rig.ask();
    rig.send(Input::Stop { turn: id(1) }).unwrap();
    rig.send(agent_says(None, 2, "My part is done", Delivery::Queue))
        .unwrap();
    rig.reply(vec![call("shell", "{\"n\":1}")]);
    let look = rig.check(false, None);
    rig.runs();
    rig.send(say(3, "Deploy it", Delivery::Queue)).unwrap();
    rig.send(Input::Stop { turn: id(2) }).unwrap();
    rig.send(say(4, "Only look at it", Delivery::Queue))
        .unwrap();
    rig.ran(look, outcome("Stopped.", true));
    assert_eq!(rig.hears(), "User: Only look at it");
    assert_eq!(rig.hears(), "User: Deploy it");
}

/// What the user has written waits for them after a failure, too. Only what other agents want after that starts.
#[test]
fn another_agent_brings_nothing_back_after_a_failure() {
    let mut rig = Rig::new();
    rig.send(say(1, "build", Delivery::Queue)).unwrap();
    let task = rig.leave(Background::Task);
    let (request, _) = rig.ask();
    rig.send(say(2, "Deploy it", Delivery::Queue)).unwrap();
    rig.send(agent_says(None, 3, "It's slow", Delivery::Queue))
        .unwrap();
    let error = error(ModelErrorKind::SignInNeeded, None);
    rig.send(Input::ReplyFailed { request, error }).unwrap();
    rig.send(agent_says(None, 4, "My part is done", Delivery::Queue))
        .unwrap();
    assert_eq!(rig.hears(), "User: My part is done");
    rig.end(task, "It's built.");
    rig.wait(LATER);
    assert!(rig.asks_nothing() && rig.agent.is_done());
}

/// A stop can take a moment. Whatever other agents ask for by then comes after it, in its order, and not before what
/// the user had written.
#[test]
fn what_several_agents_want_during_a_stop_all_comes_after_it() {
    for (first, expected) in [
        (say(1, "build", Delivery::Queue), &["One", "Two"][..]),
        (run(1, "test"), &["Pack it", "One", "Two"][..]),
    ] {
        let mut rig = Rig::new();
        rig.send(first).unwrap();
        rig.reply(vec![call("shell", "{\"n\":1}")]);
        let build = rig.check(false, None);
        rig.runs();
        rig.send(say(2, "Pack it", Delivery::Queue)).unwrap();
        rig.send(Input::Stop { turn: id(1) }).unwrap();
        for (number, text) in [(3, "One"), (4, "Two")] {
            let report = agent_says(None, number, text, Delivery::Queue);
            rig.send(report).unwrap();
        }
        rig.ran(build, outcome("Stopped.", true));
        let heard: Vec<String> = expected.iter().map(|_| rig.hears()).collect();
        let expected: Vec<String> = expected.iter().map(|it| format!("User: {it}")).collect();
        assert_eq!(heard, expected);
        assert!(rig.asks_nothing());
    }
}

/// An automation can fail in the same session day after day. Only the last ones matter, and those of which
/// something is still here.
#[test]
fn nobody_remembers_every_failure_for_ever() {
    let mut rig = Rig::new();
    let fail = |rig: &mut Rig, number, leaves: bool| {
        rig.send(run(number, "test")).unwrap();
        if leaves {
            rig.leave(Background::Task);
        }
        let (request, _) = rig.ask();
        let error = error(ModelErrorKind::SignInNeeded, None);
        rig.send(Input::ReplyFailed { request, error }).unwrap();
    };
    for number in 1..=30 {
        fail(&mut rig, number, number == 3);
    }
    let known = |number| rig.agent.is_broken_off(Some(id(number)));
    let known: Vec<u128> = (1..=30).filter(|number| known(*number)).collect();
    let last: Vec<u128> = [3].into_iter().chain(12..=30).collect();
    assert_eq!(known, last);
}

/// An automation can't reach the model, or that doesn't want to help. The user has written something in the
/// meantime, and another agent has something to say about the automation.
#[test]
fn a_failure_of_an_automation_holds_up_only_its_own() {
    for refuses in [false, true] {
        let mut rig = Rig::new();
        rig.send(run(1, "test")).unwrap();
        let own = rig.leave(Background::Task);
        rig.send(say_for(1, 2, "One is red", Delivery::Queue))
            .unwrap();
        rig.send(say(3, "Tidy up", Delivery::Queue)).unwrap();
        let (request, _) = rig.ask();
        if refuses {
            rig.answer(request, vec![text("No.")], StopReason::Refusal);
        } else {
            let error = error(ModelErrorKind::SignInNeeded, None);
            rig.send(Input::ReplyFailed { request, error }).unwrap();
        }
        assert_eq!(rig.hears(), "User: Tidy up");
        rig.end(own, "FAIL");
        rig.wait(LATER);
        assert!(rig.asks_nothing() && rig.agent.is_done() && !rig.agent.is_unfinished());
        assert_eq!(rig.agent.left_by(Some(id(1))), Left::Nothing);
        // The user has written that before the failure, so it's still about both.
        rig.send(say(4, "Thanks", Delivery::Queue)).unwrap();
        assert_eq!(rig.hears(), "User: Thanks");
        assert!(rig.agent.is_broken_off(Some(id(1))));

        // The outage is over, or somebody wants to try again.
        rig.send(say_for(1, 5, "Go on", Delivery::Queue)).unwrap();
        let sent = rig.reply(vec![text("ok")]);
        let last = &sent[sent.len() - 2..];
        assert_eq!(last, ["User: Go on", "Sepulkit: FAIL"]);
        assert_eq!(rig.hears(), "User: One is red");
        let works = rig.works().into_iter().map(|(_, work)| work);
        let own = Some(id(1));
        assert_eq!(works.collect::<Vec<_>>(), [own, None, None, own, own]);
    }
}

/// Somebody clicks on "Send it before the next step instead" for a prompt of an automation. If they lose their
/// right later, it isn't about that. But if they give it other words, they answer for these.
#[test]
fn whoever_only_wants_it_now_does_not_answer_for_it() {
    let (owner, other) = (GrantId(Uuid::from_u128(1)), GrantId(Uuid::from_u128(2)));
    for words in ["test", "delete"] {
        let mut rig = Rig::new();
        rig.send(say(1, "build", Delivery::Queue)).unwrap();
        rig.send_by(Some(owner), run(2, "test"));
        let Input::Prompt(prompt) = run(2, words) else {
            unreachable!("it's a prompt");
        };
        let delivery = Delivery::Steer;
        let sooner = Input::Prompt(Prompt { delivery, ..prompt });
        rig.send_by(Some(other), sooner);
        let by = [other, owner][usize::from(words == "test")];
        assert_eq!(rig.agent.waiting()[0].by, Some(by));
        rig.send(Input::Stop { turn: id(1) }).unwrap();
        rig.send_by(Some(other), Input::StartPrompt(id(2)));
        assert_eq!(rig.agent.turn(), Some(id(2)));
        assert_eq!(rig.agent.under_way(by).turn, Some(id(2)));
    }
}

/// Another agent steers, but the turn that's running does the work of somebody else. Only the user may end that.
#[test]
fn no_agent_ends_the_turn_of_somebody_else() {
    // Whose turn is running, and whom the other agent works for.
    for (turn, agent) in [(None, Some(9)), (Some(1), None), (Some(1), Some(9))] {
        let mut rig = Rig::new();
        let build = match turn {
            Some(_) => run(1, "build"),
            None => say(1, "build", Delivery::Queue),
        };
        rig.send(build).unwrap();
        rig.reply(vec![call("shell", "{\"n\":1}")]);
        let build = rig.check(false, None);
        rig.send(agent_says(agent, 2, "Look here", Delivery::Steer))
            .unwrap();
        assert_eq!(rig.runs().len(), 1);
        assert_eq!(rig.detaches(), None);
        rig.ran(build, outcome("Built.", false));
        let sent = rig.reply(vec![text("It's done.")]);
        assert_eq!(sent.last().unwrap(), "Result: Built.");
        assert_eq!(rig.ends(), [(id(1), TurnEnd::Completed)]);
        assert_eq!(rig.hears(), "User: Look here");
        let works = rig.works().into_iter().map(|(_, work)| work);
        assert_eq!(works.collect::<Vec<_>>(), [turn.map(id), agent.map(id)]);
    }
}

/// The user's other agent writes something in the session where an automation waits for the network. The user
/// may not even know that it does.
#[test]
fn no_agent_takes_over_from_an_automation() {
    let mut rig = Rig::new();
    let own = rig.leaves(run(1, "test"), &[Background::Task]);
    rig.send(say_for(1, 2, "And?", Delivery::Queue)).unwrap();
    let (request, _) = rig.ask();
    let error = error(ModelErrorKind::SignInNeeded, None);
    rig.send(Input::ReplyFailed { request, error }).unwrap();
    rig.send(agent_says(None, 3, "Look here", Delivery::Queue))
        .unwrap();
    assert_eq!(rig.hears(), "User: Look here");
    assert!(rig.agent.is_broken_off(Some(id(1))));
    rig.end(own[0], "PASS");
    rig.wait(LATER);
    assert!(rig.asks_nothing());
    // Then the automation tries again. Nobody sees that this waits, because it's from Sepulkit.
    let Input::Prompt(again) = run(4, "Go on") else {
        unreachable!("it's a prompt")
    };
    let again = Prompt {
        delivery: Delivery::Wake,
        work: Some(id(1)),
        ..again
    };
    rig.send(Input::Prompt(again)).unwrap();
    rig.wait(A_MOMENT);
    let sent = rig.reply(vec![text("ok")]);
    let last = &sent[sent.len() - 2..];
    assert_eq!(last, ["Sepulkit: PASS", "User: Go on"]);
    assert_eq!(rig.agent.left_by(Some(id(1))), Left::Nothing);
}

/// They've decided how it goes on, and then it's theirs.
#[test]
fn whoever_takes_over_gets_what_is_left() {
    for how in ["stop", "steer", "write", "write about a refusal"] {
        let mut rig = Rig::new();
        rig.send(run(1, "test")).unwrap();
        let tests = [rig.leave(Background::Task), rig.leave(Background::Task)];
        rig.end(tests[0], "PASS");
        // Another agent is through with its part.
        let report = say_for(1, 9, "One is red", Delivery::Queue);
        rig.send(report).unwrap();
        let (request, _) = rig.ask();
        match how {
            "stop" => {
                rig.send(Input::Stop { turn: id(1) }).unwrap();
            }
            "steer" => {
                rig.send(say(2, "Wait", Delivery::Steer)).unwrap();
                rig.answer(request, vec![call("shell", "{}")], StopReason::ToolCalls);
                assert_eq!(rig.ends(), [(id(1), TurnEnd::Steered)]);
            }
            "write" => {
                let error = error(ModelErrorKind::SignInNeeded, None);
                rig.send(Input::ReplyFailed { request, error }).unwrap();
                assert!(rig.agent.is_broken_off(Some(id(1))), "it can go on");
                assert_eq!(rig.agent.works(), [id(1)]);
                rig.send(say(2, "Leave it", Delivery::Queue)).unwrap();
            }
            _ => {
                rig.answer(request, vec![text("No.")], StopReason::Refusal);
                assert!(rig.agent.is_broken_off(Some(id(1))));
                assert_eq!(rig.agent.works(), [id(1)]);
                rig.send(say(2, "Leave it", Delivery::Queue)).unwrap();
            }
        }
        let late = |number| say_for(1, number, "Two are red", Delivery::Queue);
        if how == "stop" {
            // Whatever comes for it now has to wait until the user says how it goes on.
            rig.send(late(8)).unwrap();
            rig.crash();
            rig.wait(LATER);
            assert!(rig.asks_nothing() && rig.agent.is_done());
            assert!(rig.agent.is_broken_off(Some(id(1))));
            rig.send(say(2, "Leave it", Delivery::Queue)).unwrap();
        }
        assert!(!rig.agent.is_broken_off(Some(id(1))), "{how}");
        assert_eq!(rig.agent.works(), [], "{how}");
        rig.reply(vec![text("ok")]);
        assert_eq!(rig.hears(), "User: One is red", "{how}");
        if how == "stop" {
            assert_eq!(rig.hears(), "User: Two are red");
        } else {
            rig.end(tests[1], "FAIL");
            assert_eq!(rig.hears(), "Sepulkit: FAIL", "{how}");
        }
        // It's still theirs if something comes for it even later.
        rig.send(late(7)).unwrap();
        assert_eq!(rig.hears(), "User: Two are red");
        let works = rig.works().into_iter().map(|(_, work)| work);
        let is_theirs = |work: Option<PromptId>| work != Some(id(1));
        assert!(
            works.skip(usize::from(how != "stop")).all(is_theirs),
            "{how}"
        );
    }
}

/// Whoever has approved a command answers for that command, and not for what follows from it.
#[test]
fn what_was_woken_has_the_right_of_whoever_has_started_it() {
    let (older, newer) = (GrantId(Uuid::from_u128(1)), GrantId(Uuid::from_u128(2)));
    for (starts, approves) in [
        (Some(older), newer),
        (Some(newer), older),
        (None, newer),
        (Some(older), older),
    ] {
        for silent in [false, true] {
            let mut rig = Rig::new();
            rig.send_by(starts, say(1, "build", Delivery::Queue));
            rig.reply(vec![call("shell", "{}")]);
            let build = rig.check(false, Some("The test wants it."));
            let decision = Decision::Approve;
            let yes = Input::Decide {
                call: build,
                decision,
            };
            rig.send_by(Some(approves), yes);
            assert_eq!(rig.runs().len(), 1);
            rig.ran(build, goes_on(Background::Task));
            rig.reply(vec![text("It's running.")]);
            // The command itself ends with each of them.
            for by in starts.into_iter().chain([approves]) {
                assert_eq!(rig.agent.under_way(by).background, [build]);
            }
            match silent {
                true => rig.is_silent(build),
                false => rig.end(build, "It's built."),
            };
            rig.wait(A_MOMENT);
            assert!(rig.agent.turn().is_some());
            for by in [older, newer] {
                let is_theirs = rig.agent.under_way(by).turn.is_some();
                assert_eq!(is_theirs, starts == Some(by));
            }
        }
    }
}

#[test]
fn what_ends_together_is_one_request() {
    let (mut rig, calls) = Rig::with_background(&[Background::Task; 3]);
    rig.end(calls[1], "Second.");
    rig.wait(Duration::from_secs(1));
    rig.end(calls[0], "First.");
    assert!(rig.asks_nothing());
    rig.wait(A_MOMENT / 2);
    let sent = rig.reply(vec![text("ok")]);
    let last = &sent[sent.len() - 2..];
    assert_eq!(last, ["Sepulkit: Second.", "Sepulkit: First."]);

    // The user's own prompt doesn't have to wait for that, and takes it along.
    rig.end(calls[2], "Third.");
    rig.send(say(2, "How is it?", Delivery::Queue)).unwrap();
    let sent = rig.reply(vec![text("fine")]);
    let last = &sent[sent.len() - 2..];
    assert_eq!(last, ["User: How is it?", "Sepulkit: Third."]);
    rig.wait(LATER);
    assert!(rig.asks_nothing() && rig.agent.is_done());
}

#[test]
fn while_a_turn_runs_the_end_comes_with_the_next_request() {
    let (mut rig, calls) = Rig::with_background(&[Background::Task; 2]);
    rig.send(say(2, "Test it, too.", Delivery::Queue)).unwrap();
    rig.reply(vec![call("shell", "{\"test\":1}")]);
    let test = rig.check(false, None);
    rig.end(calls[0], "It's built.");
    rig.wait(LATER);
    rig.ran(test, outcome("PASS", false));
    let (request, sent) = rig.ask();
    let sent = readable(&sent);
    let last = &sent[sent.len() - 2..];
    assert_eq!(last, ["Result: PASS", "Sepulkit: It's built."]);

    // The other one comes too late for this turn.
    rig.end(calls[1], "And this.");
    rig.answer(request, vec![text("done")], StopReason::EndTurn);
    rig.wait(A_MOMENT);
    let sent = rig.reply(vec![text("ok")]);
    assert_eq!(sent.last().unwrap(), "Sepulkit: And this.");
}

#[test]
fn a_server_wakes_nobody() {
    let (mut rig, calls) = Rig::with_background(&[Background::Server]);
    assert!(rig.agent.is_unfinished() && rig.agent.is_done());
    rig.end(calls[0], "Exit code: 1");
    rig.wait(LATER);
    assert!(rig.asks_nothing() && !rig.agent.is_unfinished());
    let ended = rig.agent.waiting()[0].ended.as_ref().unwrap();
    assert_eq!((ended.what.call, ended.how), (calls[0], CallEnd::Finished));
    rig.send(say(2, "Is it up?", Delivery::Queue)).unwrap();
    let sent = rig.reply(vec![text("no")]);
    assert_eq!(sent.last().unwrap(), "Sepulkit: Exit code: 1");
}

/// It may hang, or it's a server that was taken for a task.
#[test]
fn nobody_waits_forever_for_a_task_that_does_nothing() {
    let (mut rig, calls) = Rig::with_background(&[Background::Task, Background::Server]);
    let [task, server] = calls[..] else {
        panic!("they don't go on");
    };
    assert_eq!(rig.is_silent(server), Taken::TooLate, "that's normal");
    assert_eq!(rig.is_silent(task), Taken::Done);
    assert_eq!(rig.is_silent(task), Taken::Already, "once is enough");
    // Until the agent has heard of it, it isn't done.
    assert_eq!(rig.waits_for(), [task]);
    assert!(rig.asks_nothing() && !rig.agent.is_done());
    rig.wait(A_MOMENT);
    assert_eq!(rig.waits_for(), []);
    assert!(!rig.agent.is_done());
    let sent = rig.reply(vec![text("It's fine.")]);
    assert_eq!(sent.last().unwrap(), "Sepulkit: It's silent.");
    assert!(rig.agent.is_done() && rig.agent.is_unfinished());
    assert_eq!(rig.agent.background().len(), 2);

    // Nothing changes that, and the next host knows it, too.
    rig.hand_over();
    assert_eq!(rig.is_silent(task), Taken::Already);
    rig.wait(LATER);
    assert!(rig.asks_nothing() && rig.agent.is_done());

    rig.end(task, "It's built.");
    assert_eq!(rig.waits_for(), [task]);
    rig.wait(A_MOMENT);
    let sent = rig.reply(vec![text("It's ready.")]);
    assert_eq!(sent.last().unwrap(), "Sepulkit: It's built.");
    assert!(rig.agent.is_done());
}

/// It can go on with something else, but the agent has to know it all the same.
#[test]
fn while_a_turn_runs_a_silence_comes_with_the_next_request() {
    let (mut rig, calls) = Rig::with_background(&[Background::Task]);
    rig.send(say(2, "Test it, too.", Delivery::Queue)).unwrap();
    rig.reply(vec![call("shell", "{\"test\":1}")]);
    let test = rig.check(false, None);
    assert_eq!(rig.is_silent(calls[0]), Taken::Done);
    assert_eq!(rig.waits_for(), [], "a call may wait for this");
    rig.ran(test, outcome("PASS", false));
    let sent = rig.reply(vec![text("done")]);
    let last = &sent[sent.len() - 2..];
    assert_eq!(last, ["Result: PASS", "Sepulkit: It's silent."]);
    rig.wait(LATER);
    assert!(rig.asks_nothing() && rig.agent.is_done());
}

/// It has waited with a command, and that says the same.
#[test]
fn what_a_result_says_isnt_said_again() {
    let (mut rig, calls) = Rig::with_background(&[Background::Task; 4]);
    rig.send(say(2, "Wait for them.", Delivery::Queue)).unwrap();
    let both = [r#"{"wait":1}"#, r#"{"wait":2}"#].map(|wait| call("shell", wait));
    rig.reply(both.to_vec());
    let first = rig.check(false, None);
    rig.end(calls[0], "It's built.\n3 warnings");
    rig.end(calls[1], "It's tested.\n3 passed");
    rig.is_silent(calls[2]);
    rig.ran(
        first,
        outcome("It's built.\n3 warnings\nExit code: 0", false),
    );
    let second = rig.check(false, None);
    // The end of this one is missing.
    rig.ran(second, outcome("It's silent.\nIt's tested.", false));
    let sent = rig.reply(vec![text("I see.")]);
    assert_eq!(
        sent[sent.len() - 3..],
        [
            "Result: It's built.\n3 warnings\nExit code: 0",
            "Result: It's silent.\nIt's tested.",
            "Sepulkit: It's tested.\n3 passed",
        ]
    );
    assert_eq!(rig.agent.waiting(), []);
    // That was before this one had ended.
    rig.end(calls[3], "It's silent.");
    assert_eq!(rig.hears(), "Sepulkit: It's silent.");
}

#[test]
fn nothing_wakes_an_agent_that_was_stopped_or_has_failed() {
    for fails in [false, true] {
        let (mut rig, calls) = Rig::with_background(&[Background::Task]);
        rig.send(say(2, "And now?", Delivery::Queue)).unwrap();
        if fails {
            let (request, _) = rig.ask();
            let error = error(ModelErrorKind::SignInNeeded, None);
            rig.send(Input::ReplyFailed { request, error }).unwrap();
        } else {
            rig.send(Input::Stop { turn: id(2) }).unwrap();
        }
        rig.actions.clear();
        // Stopping the agent doesn't stop this, but nobody has to wait for it any more.
        assert_eq!(rig.agent.background().len(), 1);
        assert!(rig.agent.is_done());
        rig.is_silent(calls[0]);
        rig.wait(LATER);
        assert!(rig.asks_nothing() && rig.agent.is_done());
        rig.end(calls[0], "It's built.");
        rig.wait(LATER);
        assert!(rig.asks_nothing());

        if fails {
            rig.send(Input::Resume { turn: id(2) }).unwrap();
        } else {
            rig.send(say(3, "Go on.", Delivery::Queue)).unwrap();
        }
        let sent = rig.reply(vec![text("ok")]);
        assert_eq!(sent.last().unwrap(), "Sepulkit: It's built.");
    }
}

#[test]
fn whoever_stops_it_doesnt_need_the_agent_for_that() {
    let all = [
        (Stopped::ByUser, Some("The user has stopped it."), false),
        (Stopped::ByAgent, None, false),
        (Stopped::Forgotten, Some("Sepulkit has stopped it"), true),
        (Stopped::HostEnds, Some("Sepulkit had to end"), true),
    ];
    for (why, words, wakes) in all {
        let (mut rig, calls) = Rig::with_background(&[Background::Task]);
        assert_eq!(rig.stop(calls[0], why), Some(calls[0]));
        assert_eq!(rig.stop(calls[0], why), None, "once is enough");
        assert_eq!(rig.agent.background().len(), 1, "it takes a moment");
        assert!(!rig.agent.is_at_rest(), "the next host wouldn't know that");
        rig.end(calls[0], "Half of it.");
        assert!(rig.agent.is_at_rest());
        rig.wait(A_MOMENT);
        assert_eq!(!rig.asks_nothing(), wakes, "{why:?}");
        if !wakes {
            rig.send(say(2, "So?", Delivery::Queue)).unwrap();
        }
        let last = rig.reply(vec![text("ok")]).pop().unwrap();
        match words {
            Some(words) => {
                assert!(last.starts_with("Sepulkit: Half of it. "), "{last}");
                assert!(last.contains(words), "{last}");
            }
            None => assert_eq!(last, "User: So?"),
        }
    }
}

#[test]
fn a_new_prompt_doesnt_wait_for_a_command() {
    let mut rig = Rig::new();
    rig.send(say(1, "build it", Delivery::Queue)).unwrap();
    rig.reply(vec![call("shell", "{}"), call("edit", "{}")]);
    let build = rig.check(false, None);
    rig.send(say(2, "use make", Delivery::Steer)).unwrap();
    assert_eq!(rig.detaches(), Some(build));
    rig.send(say(3, "then test it", Delivery::Queue)).unwrap();
    assert_eq!(rig.detaches(), None, "it knows");
    assert!(rig.asks_nothing());
    rig.ran(build, goes_on(Background::Task));
    let sent = rig.reply(vec![text("ok")]);
    assert_eq!(
        sent[2..],
        ["Result: It goes on.", OVERTAKEN, NOT_DONE, "User: use make"]
    );
    assert_eq!(rig.agent.background().len(), 1);
}

#[test]
fn a_handover_doesnt_wait_for_a_command_either() {
    let mut rig = Rig::new();
    rig.send(say(1, "build it", Delivery::Queue)).unwrap();
    rig.reply(vec![call("shell", "{}"), call("edit", "{}")]);
    let build = rig.check(false, None);
    rig.send(Input::Hold).unwrap();
    rig.send(Input::Detach).unwrap();
    assert_eq!(rig.detaches(), Some(build));
    rig.ran(build, goes_on(Background::Task));
    assert!(rig.agent.is_at_rest() && rig.agent.is_unfinished());

    // The next host has it now, and the agent goes on where it was.
    rig.hand_over();
    assert_eq!(rig.agent.background().len(), 1);
    let edit = rig.check(false, None);
    rig.end(build, "It's built.");
    rig.ran(edit, outcome("edited", false));
    let sent = rig.reply(vec![text("ok")]);
    let last = &sent[sent.len() - 2..];
    assert_eq!(last, ["Result: edited", "Sepulkit: It's built."]);
}

/// Somebody wants to stop it at the very moment when it moves to the next host. That one asks them again
/// if they still want it, and nobody has to wait for it here.
#[test]
fn what_has_moved_is_up_to_the_next_host() {
    let (mut rig, calls) = Rig::with_background(&[Background::Task, Background::Server]);
    rig.send(Input::Hold).unwrap();
    assert_eq!(rig.stop(calls[0], Stopped::ByUser), Some(calls[0]));
    assert!(!rig.agent.is_at_rest(), "it's about to end");
    for call in calls.clone() {
        let moved = rig.send(Input::BackgroundMoved { call });
        assert_eq!(moved, Ok(Taken::Done));
    }
    assert!(rig.agent.is_at_rest());
    assert_eq!(rig.stop(calls[1], Stopped::HostEnds), None);
    assert!(rig.agent.is_at_rest());

    rig.hand_over();
    assert_eq!(rig.agent.background().len(), 2);
    assert_eq!(rig.stop(calls[0], Stopped::ByUser), Some(calls[0]));
    rig.end(calls[0], "Half of it.");
    rig.end(calls[1], "It's gone.");
    rig.wait(LATER);
    assert!(rig.asks_nothing(), "nobody waits for these");
}

/// The command had just let go of its call when the user stopped the turn.
#[test]
fn a_stop_that_comes_a_little_late_still_counts() {
    let before = [
        say(2, "wait", Delivery::Steer),
        // It was going to end anyway, for a restart.
        Input::Interrupt,
    ];
    for input in before {
        let mut rig = Rig::new();
        rig.send(say(1, "delete it", Delivery::Queue)).unwrap();
        rig.reply(vec![call("shell", "{}")]);
        let delete = rig.check(false, None);
        rig.send(input).unwrap();
        rig.send(Input::Stop { turn: id(1) }).unwrap();
        rig.ran(delete, goes_on(Background::Task));
        assert_eq!(rig.stops(), Some(delete));
        rig.end(delete, "Half of it.");
        rig.wait(LATER);
        assert!(rig.asks_nothing());
        rig.send(say(3, "What's left?", Delivery::Queue)).unwrap();
        let sent = rig.reply(vec![text("ok")]);
        let last = sent.last().unwrap();
        assert_eq!(last, "Sepulkit: Half of it. The user has stopped it.");
    }
}

/// The agent has given up on it. Whatever it has left behind, nobody would know about it.
#[test]
fn what_nobody_waits_for_any_more_ends() {
    let mut rig = Rig::new();
    rig.send(say(1, "delete it", Delivery::Queue)).unwrap();
    rig.reply(vec![call("shell", "{}")]);
    let delete = rig.check(false, None);
    rig.send(Input::Stop { turn: id(1) }).unwrap();
    rig.wait(LATER);
    assert_eq!(rig.agent.status(), Status::Idle);
    let outcome = goes_on(Background::Task);
    let late = rig.send(Input::Ran {
        call: delete,
        outcome,
    });
    assert_eq!(late, Ok(Taken::TooLate));
    assert_eq!(rig.stops(), Some(delete));
    assert_eq!(rig.end(delete, "Half of it."), Taken::TooLate);
}

#[test]
fn an_end_is_no_prompt_for_others() {
    let (mut rig, calls) = Rig::with_background(&[Background::Task]);
    rig.agent.consults(true);
    rig.end(calls[0], "It's built.");
    rig.wait(A_MOMENT);
    let moment = rig.advise(&["Test it, too."]);
    assert_eq!(news(&moment), (None, vec![]));
    let sent = rig.reply(vec![text("ok")]);
    let last = &sent[sent.len() - 2..];
    assert_eq!(last, ["Sepulkit: It's built.", "Sepulkit: Test it, too."]);
}

#[test]
fn after_a_crash_nothing_goes_on_and_the_agent_knows() {
    for kind in [Background::Task, Background::Server] {
        let (mut rig, calls) = Rig::with_background(&[kind]);
        rig.crash();
        assert!(rig.agent.background().is_empty());
        assert_eq!(rig.end(calls[0], "too late"), Taken::TooLate);
        rig.wait(A_MOMENT);
        let words = match kind {
            Background::Task => "Sepulkit: Outcome unknown: Sepulkit stopped while this went on",
            Background::Server => {
                assert!(rig.asks_nothing(), "nobody waits for it");
                rig.send(say(2, "Is it up?", Delivery::Queue)).unwrap();
                "Sepulkit: This doesn't run in the background any more"
            }
        };
        let sent = rig.reply(vec![text("ok")]);
        let last = sent.last().unwrap();
        assert!(last.starts_with(words), "{last}");
        assert!(last.contains("\"shell {\"n\":0}\""), "{last}");
        // It hears that once.
        rig.crash();
        assert!(rig.asks_nothing() && !rig.agent.is_unfinished());
    }
}

#[test]
fn what_a_lost_device_has_left_in_the_background_ends() {
    let mut rig = Rig::new();
    rig.send_by(Some(LOST), say(1, "build", Delivery::Queue));
    let calls: Vec<_> = (0..2).map(|_| rig.leave(Background::Task)).collect();
    rig.reply(vec![text("It's running.")]);
    // This one still stands for the same device.
    rig.end(calls[0], "It's built.");
    let under_way = rig.take_back(LOST);
    assert_eq!(under_way.background, [calls[1]]);
    assert_eq!(under_way.notes.len(), 1);
    assert_eq!(rig.stops(), Some(calls[1]));
    rig.end(calls[1], "Half of it.");
    rig.wait(LATER);
    assert!(rig.asks_nothing(), "nobody works for that device any more");

    rig.send(say(2, "Where are we?", Delivery::Queue)).unwrap();
    let sent = rig.reply(vec![text("ok")]);
    let last = &sent[sent.len() - 2..];
    assert_eq!(last[0], "Sepulkit: It's built.");
    assert!(last[1].starts_with("Sepulkit: Half of it. It was stopped, because the device"));
}

/// That stop had nothing to do with it.
#[test]
fn the_end_still_wakes_the_agent_after_a_device_is_lost() {
    for (has_prompt, ends_later) in [(false, false), (false, true), (true, false)] {
        let (mut rig, calls) = Rig::with_background(&[Background::Task]);
        rig.send_by(Some(LOST), say(2, "Test it, too.", Delivery::Queue));
        rig.ask();
        if ends_later {
            rig.take_back(LOST);
        }
        rig.end(calls[0], "It's built.");
        if !ends_later {
            rig.take_back(LOST);
        }
        if has_prompt {
            // That one doesn't wait for others, and after its stop, nothing starts by itself.
            rig.send(say(3, "Wait.", Delivery::Queue)).unwrap();
            rig.ask();
            rig.send(Input::Stop { turn: id(3) }).unwrap();
            rig.actions.clear();
        }
        rig.wait(A_MOMENT);
        if has_prompt {
            assert!(rig.asks_nothing());
        } else {
            let sent = rig.reply(vec![text("ok")]);
            assert_eq!(sent.last().unwrap(), "Sepulkit: It's built.");
        }
    }
}

/// The call that has started it may be gone from the conversation, but not the server.
#[test]
fn a_summary_says_what_still_goes_on() {
    let (mut rig, _) = Rig::with_background(&[Background::Server]);
    rig.setup.limits.context = 10_000;
    rig.agent.set_setup(rig.setup.clone());
    let long = "word ".repeat(1_600);
    for number in 2..=6 {
        rig.send(say(number, "Go on.", Delivery::Queue)).unwrap();
        rig.reply(vec![text(&long)]);
    }
    rig.send(say(7, "And then?", Delivery::Queue)).unwrap();
    let (request, sent) = rig.ask();
    let asked = readable(&sent).concat();
    assert!(asked.contains("Write a summary"), "{asked}");
    let summary = vec![text("There's a server.")];
    rig.answer(request, summary, StopReason::EndTurn);
    let sent = rig.reply(vec![text("ok")]).concat();
    let expected = "There's a server.\n\nThis goes on in the background: \"shell {\"n\":0}\". \
                    `sepulkit running` says more.\n\n";
    assert!(sent.contains(expected), "{sent}");
}
