//! What goes on in the background after its call has returned.

use sepulkit_core::{
    agent::{CallEnd, InBackground, Stopped},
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
        rig.send(say(1, "build", Delivery::Queue)).unwrap();
        let calls = kinds.iter().map(|kind| rig.leave(*kind)).collect();
        rig.reply(vec![text("It's running.")]);
        assert_eq!(rig.agent.status(), Status::Idle);
        (rig, calls)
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
            message,
            waited,
            after,
            ..
        } => Some((message.author, *waited, after.clone())),
        _ => None,
    });
    assert_eq!(started, Some((Author::Sepulkit, false, vec![id(1)])));
    assert_eq!(rig.ends().len(), 2);
}

/// Several things can go on in a session that have nothing to do with each other.
#[test]
fn a_turn_that_was_woken_says_whose_work_it_goes_on_with() {
    let (mut rig, mut calls) = Rig::with_background(&[Background::Task; 2]);
    rig.send(say(2, "Test it, too.", Delivery::Queue)).unwrap();
    calls.push(rig.leave(Background::Task));
    calls.push(rig.leave(Background::Task));
    rig.reply(vec![text("It's testing.")]);
    // The turn of the first one that has ended, of all that come along, and of one that's only silent.
    // It's still the same work if that one goes on.
    let mut started = Vec::new();
    for (ends, silent, expected) in [
        (vec![calls[2]], None, vec![id(2)]),
        (vec![calls[0]], Some(calls[3]), vec![id(1), id(2)]),
        (vec![calls[3]], None, vec![id(2)]),
        (vec![calls[1]], None, vec![id(1)]),
    ] {
        rig.events.clear();
        for call in ends {
            rig.end(call, "It's over.");
        }
        if let Some(call) = silent {
            rig.is_silent(call);
        }
        rig.wait(A_MOMENT);
        rig.reply(vec![text("ok")]);
        let of = rig.events.iter().find_map(|event| match event {
            Event::TurnStarted { turn, after, .. } => Some((*turn, after.clone())),
            _ => None,
        });
        let (turn, after) = of.unwrap();
        assert_eq!(after, expected);
        started.push((turn, after));
    }
    rig.hand_over();
    for (turn, after) in started {
        assert_eq!(rig.turn(turn.0.as_u128()).head.after, after);
    }
    rig.send(say(3, "Thanks", Delivery::Queue)).unwrap();
    assert_eq!(rig.turn(3).head.after, []);
}

/// What an agent does after it was woken still costs something, and that belongs to the same work.
#[test]
fn a_limit_also_counts_for_what_would_start_later() {
    let halt = |turns: &[u128]| Input::Halt {
        turns: turns.iter().map(|turn| id(*turn)).collect(),
        message: "It has cost enough.".into(),
    };
    for silent in [false, true] {
        let (mut rig, calls) = Rig::with_background(&[Background::Task; 3]);
        assert_eq!(rig.send(halt(&[7])), Err(Refusal::NotRunning));
        if silent {
            for call in &calls {
                rig.is_silent(*call);
            }
            rig.wait(A_MOMENT);
            rig.reply(vec![text("They're fine.")]);
        }
        rig.send(halt(&[1])).unwrap();
        rig.events.clear();
        rig.end(calls[0], "It's built.");
        rig.wait(A_MOMENT);
        assert!(rig.asks_nothing());
        let [(woken, TurnEnd::Failed(failure))] = &rig.ends()[..] else {
            panic!("{:?}", rig.ends());
        };
        assert_eq!(failure.kind, FailureKind::Limit);
        let woken = *woken;
        // Nothing starts by itself any more.
        rig.end(calls[1], "It's tested.");
        rig.wait(LATER);
        assert!(rig.asks_nothing() && rig.agent.is_done());

        // Whoever raises the limit lets it go on, with everything that has happened since then.
        rig.send(Input::Resume { turn: woken }).unwrap();
        let sent = rig.reply(vec![text("Both are through.")]);
        let last = &sent[sent.len() - 2..];
        assert_eq!(last, ["Sepulkit: It's built.", "Sepulkit: It's tested."]);

        // The user writes something, so what comes after that is theirs.
        rig.send(halt(&[1])).unwrap();
        rig.send(say(2, "How is it?", Delivery::Queue)).unwrap();
        rig.reply(vec![text("Good.")]);
        rig.end(calls[2], "It's packed.");
        rig.wait(A_MOMENT);
        let sent = rig.reply(vec![text("ok")]);
        assert_eq!(sent.last().unwrap(), "Sepulkit: It's packed.");
    }
}

/// Somebody else's work goes on in the same session.
#[test]
fn a_limit_only_counts_for_its_own_work() {
    let (mut rig, calls) = Rig::with_background(&[Background::Task]);
    rig.send(say(2, "Test it, too.", Delivery::Queue)).unwrap();
    let tests = rig.leave(Background::Task);
    rig.reply(vec![text("It's testing.")]);
    let (turns, message) = (vec![id(2)], "It has cost enough.".into());
    rig.send(Input::Halt { turns, message }).unwrap();
    rig.end(calls[0], "It's built.");
    rig.wait(A_MOMENT);
    let sent = rig.reply(vec![text("ok")]);
    assert_eq!(sent.last().unwrap(), "Sepulkit: It's built.");
    rig.end(tests, "PASS");
    rig.wait(A_MOMENT);
    assert!(rig.asks_nothing());
    assert_eq!(rig.agent.status(), Status::Failed);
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
