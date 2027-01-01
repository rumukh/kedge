//! A run and the user work with the same agent, and neither has to know of the other.

use ahp_types::state::{PendingMessageKind, ToolCallState, Turn};
use sepulkit_tests::LINGER;

use super::{
    later::{is_at_limit, is_result, left, result, settle, turn},
    others::{agent, fine},
    *,
};
use crate::{
    cli::{end, start},
    rig::calls,
};

/// There's no connection to the model, once.
fn fails(step: Step) -> Step {
    Step {
        fail: 1,
        error: Some(script::Failure::Connection),
        ..step
    }
}

fn runs(id: &str) -> Step {
    call("run", json!({ "id": id }))
}

/// In a session of the user, their own task goes on, and a run waits for its tests. These steps begin with
/// what its agent says about that. The others are for whoever comes next.
async fn both_wait(rig: &Rig, limit: Option<u32>, steps: &[Step]) -> (Follower, Talk) {
    let mut client = follow(rig).await;
    let talk = client.new_session(rig).await;
    rig.hold("mine");
    client.ask(&talk, &leaves("mine", [say("It runs.")])).await;
    rig.hold("tests");
    let steps = [&[left("tests", "task")], steps].concat();
    let run = prompt("Run", &steps);
    let mut run = define_in(rig, &talk, "Run", "every hour", &run);
    extra(&mut run, |it| it.limit = limit);
    add(&client, "run", run).await.unwrap();
    set_clock(rig, &at("08:59:59"));
    waits_for(&mut client, "run", Some(Waits::Command)).await;
    (client, talk)
}

/// The end of this turn, whatever it is.
pub async fn end_of(client: &mut Follower, talk: &Talk, number: usize) -> Turn {
    let there = |it: &Follower| it.chat(talk).turns.get(number - 1).cloned();
    client
        .until(&format!("the end of turn {number}"), there)
        .await
}

async fn running_turn(client: &mut Follower, talk: &Talk) -> String {
    let running = |it: &Follower| Some(it.chat(talk).active_turn.as_ref()?.id.clone());
    client.until("a running turn", running).await
}

/// What the phone has something about, once it's quiet.
pub async fn needs(phone: &mut Follower) -> Vec<String> {
    settle(phone).await;
    let last = said(phone).pop().unwrap().needs.into_iter();
    last.map(|need| need.text).collect()
}

/// The user's own turn can't reach the model, or they stop it. That's nothing to the run, and it goes on as soon
/// as its tests are through.
#[tokio::test(flavor = "multi_thread")]
async fn whatever_ends_the_users_own_turn_does_not_end_a_run() {
    for stops in [false, true] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host_with(&[(RETRIES, "0")]);
        let green = say("All are green.");
        // The next one who asks gets the reply that couldn't be reached.
        let next = match stops {
            false => fails(green.clone()),
            true => runs("slow"),
        };
        let steps = [say("I'm testing."), next, green];
        let (mut client, talk) = both_wait(&rig, None, &steps).await;
        rig.hold("slow");
        rig.release("mine");
        if stops {
            rig.command("slow").await;
            let running = running_turn(&mut client, &talk).await;
            client.stop(&talk, &running).await.unwrap();
        }
        end_of(&mut client, &talk, 3).await;
        settle(&mut client).await;
        waits_for(&mut client, "run", Some(Waits::Command)).await;
        rig.release("tests");
        is_result(&ran(&mut client, "run", 1).await, "All are green.", 3);
    }
}

/// A run fails where the user has a task going on, and where a reminder is about to come. That's nothing to
/// either of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_failure_of_a_run_holds_up_nobody_else() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    // The next one who asks gets the reply.
    let refused = Step {
        fail: 1,
        error: Some(script::Failure::Rejected("Not like this.".into())),
        ..say("Yours is through.")
    };
    let (mut client, talk) = both_wait(&rig, None, &[say("I'm testing."), refused]).await;
    let remind = prompt("Remind", &[say("Call Anna.")]);
    let remind = define_in(&rig, &talk, "Anna", "today at 9:05", &remind);
    add(&client, "anna", remind).await.unwrap();
    rig.release("tests");
    let run = ran(&mut client, "run", 1).await;
    let has_failed = matches!(run.lifecycle, AutomationRunLifecycle::Failed(_));
    assert!(has_failed, "{run:?}");
    rig.release("mine");
    assert_eq!(turn(&mut client, &talk, 4).await, "Yours is through.");
    set_clock(&rig, &at("09:04:59"));
    assert_eq!(turn(&mut client, &talk, 5).await, "Call Anna.");
}

/// The user stops their agent, and two of their tasks still go on. Then a run comes into the same session.
/// Neither of the two comes back with it, whether it has ended before or after that.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_user_has_stopped_does_not_come_back_with_a_run() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    for id in ["first", "second", "slow"] {
        rig.hold(id);
    }
    let steps = [left("first", "task"), left("second", "task"), runs("slow")];
    let build = prompt("Build", &steps);
    client.prompt(&talk, "build", &build).await.unwrap();
    rig.command("slow").await;
    client.stop(&talk, "build").await.unwrap();
    end_of(&mut client, &talk, 1).await;
    rig.release("first");
    settle(&mut client).await;

    let look = prompt("Look", &[say("Nothing new.")]);
    let look = define_in(&rig, &talk, "Look", "every day at 9:00", &look);
    add(&client, "look", look).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    is_result(&ran(&mut client, "look", 1).await, "Nothing new.", 1);
    rig.release("second");
    settle(&mut client).await;
    assert_eq!(client.chat(&talk).turns.len(), 2, "it starts by itself");

    let next = prompt("Go on", &[say("Both are built.")]);
    client.ask(&talk, &next).await;
    settle(&mut client).await;
    assert_eq!(client.chat(&talk).turns.len(), 3);
    assert_eq!(client.extra(&talk).background, [], "it has heard of both");
}

/// Its tests end while the agent is busy with something of the user. So it goes on after that, and not
/// together with it. If somebody stops them, there's nothing to go on with.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_goes_on_after_the_user_and_not_together_with_them() {
    for stops in [false, true] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host();
        let steps = [
            say("I'm testing."),
            runs("slow"),
            say("Yours is through."),
            say("All are green."),
        ];
        let (mut client, talk) = both_wait(&rig, None, &steps).await;
        rig.hold("slow");
        rig.release("mine");
        rig.command("slow").await;
        if stops {
            client.until("anything", |_| Some(())).await;
            let background = client.extra(&talk).background;
            let mut tests = background.iter();
            let tests = tests.find(|it| it.command.contains("'tests'")).unwrap();
            let stop = json!({ "channel": talk.chat, "id": tests.id });
            let stopped = client
                .client
                .request::<serde_json::Value>(STOP_BACKGROUND, stop);
            stopped.await.unwrap();
            let run = ran(&mut client, "run", 1).await;
            let is_cancelled = matches!(run.lifecycle, AutomationRunLifecycle::Cancelled(_));
            assert!(is_cancelled, "{run:?}");
        } else {
            rig.release("tests");
            waits_for(&mut client, "run", Some(Waits::Turn)).await;
        }
        rig.release("slow");
        assert_eq!(turn(&mut client, &talk, 3).await, "Yours is through.");
        if !stops {
            is_result(&ran(&mut client, "run", 1).await, "All are green.", 3);
        }
        settle(&mut client).await;
        assert_eq!(client.chat(&talk).turns.len(), 3 + usize::from(!stops));
    }
}

/// Everything in the background ends with the host. The run has reached its limit by then, and the user has
/// none.
#[tokio::test(flavor = "multi_thread")]
async fn the_limit_of_a_run_does_not_stop_the_user() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let much = Step {
        credits: 1,
        ..say("I'm testing.")
    };
    let steps = [much, say("Yours has ended with the host.")];
    let (mut client, talk) = both_wait(&rig, Some(1), &steps).await;
    settle(&mut client).await;
    let count = rig.requests().len();
    rig.kill_host();
    rig.start_host();
    let mut client = follow(&rig).await;
    client.open(&talk, None).await;
    let run = ran(&mut client, "run", 1).await;
    is_at_limit(&run);
    let four = |it: &Follower| (it.chat(&talk).turns.len() == 4).then_some(());
    client.until("both ends", four).await;
    let turns = client.chat(&talk).turns[2..].iter();
    let said = turns.filter(|turn| is_complete(turn)).map(text);
    assert_eq!(said.collect::<Vec<_>>(), ["Yours has ended with the host."]);
    assert_eq!(rig.requests().len(), count + 1);
}

/// The user finds out what came of it, also if the same run has nothing to report a moment later. That's so
/// whether the session is theirs or only for the run.
#[tokio::test(flavor = "multi_thread")]
async fn a_result_stays_until_somebody_has_read_it() {
    for is_own in [true, false] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host_with(&[(SILENCE, "500")]);
        let mut client = follow(&rig).await;
        let mut phone = phone(&rig).await;
        rig.hold("tests");
        let steps = [say("I'm testing."), say("Three are red."), say(NOTHING)];
        let tests = leaves("tests", steps);
        let tests = match is_own {
            true => define(&rig, "Tests", "every day at 9:00", &tests),
            false => {
                let talk = client.new_session(&rig).await;
                define_in(&rig, &talk, "Tests", "every day at 9:00", &tests)
            }
        };
        add(&client, "tests", tests).await.unwrap();
        set_clock(&rig, &at("08:59:59"));
        let talk = talk_of(&ran(&mut client, "tests", 1).await);
        client.open(&talk, None).await;
        assert_eq!(needs(&mut phone).await, ["Three are red."]);
        rig.release("tests");
        assert_eq!(turn(&mut client, &talk, 3).await, NOTHING);
        assert_eq!(needs(&mut phone).await, ["Three are red."]);
        let shown = summary_of(&client, &talk).await;
        assert!(!is(&shown, SessionStatus::IsRead) && !is(&shown, SessionStatus::IsArchived));
    }
}

/// There's something that they haven't read yet, and then a run can't reach the model. It goes on by itself, so
/// that's no reason to ring, and none to forget what's there.
#[tokio::test(flavor = "multi_thread")]
async fn an_outage_of_a_run_changes_nothing_for_the_user() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(RETRIES, "0")]);
    let mut client = follow(&rig).await;
    let mut phone = phone(&rig).await;
    let talk = client.new_session(&rig).await;
    client
        .ask(&talk, &prompt("Work", &[say("All done.")]))
        .await;
    until_needed(&mut phone, &[(NeedKind::Done, "All done.")]).await;
    let look = prompt("Look", &[fails(say(NOTHING))]);
    let look = define_in(&rig, &talk, "Look", "every hour", &look);
    add(&client, "look", look).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    waits_for(&mut client, "look", Some(Waits::Trouble)).await;
    assert_eq!(needs(&mut phone).await, ["All done."]);
    set_clock(&rig, &at("09:20:00"));
    ran(&mut client, "look", 1).await;
    assert_eq!(needs(&mut phone).await, ["All done."]);
}

/// Here, it's the user's own task that has a result.
#[tokio::test(flavor = "multi_thread")]
async fn a_result_for_the_user_outlasts_a_run_without_one() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let steps = [say("I'm testing."), say("Yours is through."), say(NOTHING)];
    let (mut client, talk) = both_wait(&rig, None, &steps).await;
    let mut phone = phone(&rig).await;
    let seen = json!({ "type": "session/isReadChanged", "isRead": true });
    act(&client, &talk.session, seen).await;
    rig.release("mine");
    assert_eq!(turn(&mut client, &talk, 3).await, "Yours is through.");
    // The agent still goes on there by itself, so nobody has to come yet.
    assert!(needs(&mut phone).await.is_empty());
    rig.release("tests");
    ran(&mut client, "run", 1).await;
    assert_eq!(needs(&mut phone).await, ["Yours is through."]);
}

/// The user stops a run in their session, where they have a task of their own. That one goes on. What the run has
/// left waits until they say how it goes on, also what another agent has found for it. Then it's theirs, and the
/// automation doesn't pay for it.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_stopped_run_has_left_belongs_to_the_user() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    for id in ["mine", "build", "slow"] {
        rig.hold(id);
    }
    client.ask(&talk, &leaves("mine", [say("It runs.")])).await;
    let steps = [
        left("build", "task"),
        runs("slow"),
        say("Yours is through."),
    ];
    let look = define_in(&rig, &talk, "Look", "every hour", &prompt("Look", &steps));
    add(&client, "look", look).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    rig.command("slow").await;
    let reports = |text: &str| {
        let report = prompt("Report", &[say(text)]);
        let report = ["prompt", talk.name(), "--no-wait", &report];
        fine(&end(start(&mut agent(
            &rig,
            "look",
            Some("other"),
            &report,
        ))));
    };
    reports("One is red.");
    let running = running_turn(&mut client, &talk).await;
    client.stop(&talk, &running).await.unwrap();
    let run = ran(&mut client, "look", 1).await;
    let is_cancelled = matches!(run.lifecycle, AutomationRunLifecycle::Cancelled(_));
    assert!(is_cancelled && result(&run).1 == 2, "{run:?}");
    reports("Two are red.");
    settle(&mut client).await;
    assert_eq!(client.chat(&talk).turns.len(), 2, "it comes back");
    rig.release("mine");
    assert_eq!(turn(&mut client, &talk, 3).await, "Yours is through.");

    client
        .ask(&talk, &prompt("Go on", &[say("The build runs.")]))
        .await;
    assert_eq!(turn(&mut client, &talk, 5).await, "One is red.");
    assert_eq!(turn(&mut client, &talk, 6).await, "Two are red.");
    let next = prompt("And then?", &[say("Wait."), say("It's built.")]);
    client.ask(&talk, &next).await;
    rig.release("build");
    assert_eq!(turn(&mut client, &talk, 8).await, "It's built.");
    settle(&mut client).await;
    let entry = find(&client, "look").unwrap();
    assert_eq!(result(&entry.runs[0]).1, 2);
    let of_day = EntryExtra::of(entry).cost_of_day.unwrap().nanos;
    assert_eq!(of_day, 2 * 20_000_000);
}

/// While a run is at work in their session, the user wants something else at once. So they've stopped it.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_steers_a_run_has_stopped_it() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    rig.hold("slow");
    let look = prompt("Look", &[runs("slow"), say("Never.")]);
    let look = define_in(&rig, &talk, "Look", "every hour", &look);
    add(&client, "look", look).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    rig.command("slow").await;
    let now = prompt("Something else", &[say("Sure.")]);
    client
        .pending(&talk, PendingMessageKind::Steering, "now", &now)
        .await
        .unwrap();
    rig.release("slow");
    assert_eq!(turn(&mut client, &talk, 2).await, "Sure.");
    let run = ran(&mut client, "look", 1).await;
    let is_cancelled = matches!(run.lifecycle, AutomationRunLifecycle::Cancelled(_));
    assert!(is_cancelled, "{run:?}");
    settle(&mut client).await;
    assert_eq!(client.chat(&talk).turns.len(), 2);
}

/// Somebody only presses Enter, and by the time that this arrives, the agent may do something else than what they
/// saw. In their own turn, it gets the prompt before its next step. But a run only ends if they've answered its
/// question, and nobody has answered one that they couldn't see.
#[tokio::test(flavor = "multi_thread")]
async fn what_enter_means_depends_on_what_the_agent_does_by_then() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    // Each time, the client has taken something else for likely.
    let enter = async |client: &Follower, kind: &str, id: &str, asked: Option<&str>| {
        let message = json!({
            "text": prompt(id, &[say("Sure.")]), "origin": { "kind": "user" },
            "_meta": { "sepulkit": { "undecided": true, "asked": asked } },
        });
        let send = json!({
            "type": "chat/pendingMessageSet", "kind": kind, "id": id, "message": message,
        });
        act(client, &talk.chat, send).await;
    };
    rig.hold("slow");
    let mine = prompt("Mine", &[runs("slow"), say("Never.")]);
    client.prompt(&talk, "mine", &mine).await.unwrap();
    rig.command("slow").await;
    enter(&client, "queued", "more", None).await;
    rig.release("slow");
    assert_eq!(turn(&mut client, &talk, 2).await, "Sure.");
    assert_eq!(text(&client.chat(&talk).turns[0]), "");

    let asks = |id: &str| call("run", json!({ "id": id, "ask": true }));
    let look = prompt("Look", &[asks("first"), asks("second"), say("Never.")]);
    let look = define_in(&rig, &talk, "Look", "every hour", &look);
    add(&client, "look", look).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let first = client.question(&talk).await;
    // The first time, its answer has got lost.
    for _ in 0..2 {
        enter(&client, "steering", "late", None).await;
    }
    settle(&mut client).await;
    assert_eq!(client.question(&talk).await, first);
    client.answer(&talk, &first, true, None).await.unwrap();
    let next = |it: &Follower| {
        let turn = it.chat(&talk).active_turn.as_ref()?;
        calls(&turn.response_parts).find_map(|call| match call {
            ToolCallState::PendingConfirmation(call) if call.tool_call_id != first.1 => {
                Some(call.tool_call_id.clone())
            }
            _ => None,
        })
    };
    let second = client.until("the next question", next).await;
    // Their phone still showed the first one.
    enter(&client, "steering", "old", Some(&first.1)).await;
    settle(&mut client).await;
    assert_eq!(client.question(&talk).await.1, second);
    let waiting = client.chat(&talk).queued_messages.iter().flatten();
    let waiting = waiting.map(|it| (&*it.id, it.kind.unwrap(), &it.message.meta));
    let later = PendingMessageKind::Queued;
    assert_eq!(
        waiting.collect::<Vec<_>>(),
        [("late", later, &None), ("old", later, &None)]
    );

    enter(&client, "queued", "now", Some(&second)).await;
    assert_eq!(turn(&mut client, &talk, 6).await, "Sure.");
    let turns = client.chat(&talk).turns.iter().map(|turn| &*turn.id);
    let turns: Vec<&str> = turns.collect();
    assert_eq!(turns[..2], ["mine", "more"]);
    assert_eq!(turns[3..], ["now", "late", "old"]);
    let run = ran(&mut client, "look", 1).await;
    let is_cancelled = matches!(run.lifecycle, AutomationRunLifecycle::Cancelled(_));
    assert!(is_cancelled, "{run:?}");
    assert!(!rig.ledger().contains_key("second"));
}

/// A run with nothing to report goes into the archive once its server has ended. But by then, the user wants
/// something else to happen there.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_with_something_to_come_stays_when_its_server_ends() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(LINGER, "300")]);
    let mut client = follow(&rig).await;
    rig.hold("server");
    let start = prompt("Start", &[left("server", "server"), say(NOTHING)]);
    let start = define(&rig, "Start", "every day at 9:00", &start);
    add(&client, "start", start).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let talk = talk_of(&ran(&mut client, "start", 1).await);
    let look = prompt("Look", &[say("It's fine.")]);
    let look = define_in(&rig, &talk, "Look", "every day at 12:00", &look);
    add(&client, "look", look).await.unwrap();
    rig.release("server");
    settle(&mut client).await;
    let shown = summary_of(&client, &talk).await;
    assert!(!is(&shown, SessionStatus::IsArchived));
    set_clock(&rig, &at("11:59:59"));
    is_result(&ran(&mut client, "look", 1).await, "It's fine.", 1);
}
