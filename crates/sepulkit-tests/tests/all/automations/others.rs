//! What other agents do for a run, because its agent has asked them to.

use std::process::Command;

use ahp_types::state::{ResponsePart, Turn};
use sepulkit_link::{AGENT_MARK, SESSION_MARK, WORK_MARK};

use super::{
    beside::needs,
    later::{is_result, settle, turn},
    *,
};
use crate::cli::{Done, end, start};

const OTHER: &str = "other";

/// What an agent does in its shell while it works for the newest run of this automation. `None` is the
/// session of the run itself.
fn agent(rig: &Rig, id: &str, session: Option<&str>, arguments: &[&str]) -> Command {
    let run = saved(rig, id).unwrap()["runs"][0].take();
    let session = session.unwrap_or_else(|| run["session"].as_str().unwrap());
    let mut command = rig.sepulkit(arguments);
    command.env(AGENT_MARK, "1").env(SESSION_MARK, session);
    command.env(WORK_MARK, run["prompt"].as_str().unwrap());
    command
}

/// The agent of the run starts another one.
fn asks(rig: &Rig, id: &str, steps: &[Step]) -> Command {
    let text = prompt("Look at it", steps);
    agent(rig, id, None, &["new", "--id", OTHER, &text])
}

fn runs(id: &str) -> Step {
    call("run", json!({ "id": id }))
}

/// A reply that costs a whole credit.
fn much() -> Step {
    Step {
        credits: 1,
        ..runs("much")
    }
}

fn fine(done: &Done) {
    assert_eq!(done.code, 0, "{done:?}");
}

fn stops_at_limit(done: &Done, name: &str) {
    assert_ne!(done.code, 0, "{done:?}");
    let why = format!("\"{name}\" has reached its limit of 1 credit a day");
    assert!(done.err.contains(&why), "{done:?}");
}

/// A run whose agent waits for its tests.
async fn waiting_run(rig: &Rig, limit: u32) -> (Follower, AutomationDefinition) {
    set_clock(rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(rig).await;
    rig.hold("tests");
    let steps = [say("Another one looks at it."), say("All is well.")];
    let mut check = define(rig, "Check", "every hour", &leaves("tests", steps));
    extra(&mut check, |it| it.limit = Some(limit));
    add(&client, "check", check.clone()).await.unwrap();
    set_clock(rig, &at("08:59:59"));
    waits_for(&mut client, "check", Some(Waits::Command)).await;
    (client, check)
}

/// All of it is what the automation costs, except for what the user does there.
#[tokio::test(flavor = "multi_thread")]
async fn what_another_agent_does_for_a_run_counts() {
    let rig = Rig::new();
    let (mut client, _) = waiting_run(&rig, 100).await;
    let steps = [runs("look"), say("It's fine.")];
    fine(&end(start(&mut asks(&rig, "check", &steps))));
    let once_more = prompt("Once more", &[say("Still fine.")]);
    let once_more = ["prompt", OTHER, &once_more];
    fine(&end(start(&mut agent(&rig, "check", None, &once_more))));
    let other = Talk::named(OTHER);
    client.open(&other, None).await;
    client.ask(&other, &prompt("And?", &[say("Yes.")])).await;
    turn(&mut client, &other, 3).await;
    rig.release("tests");
    let run = ran(&mut client, "check", 1).await;
    is_result(&run, "All is well.", 3 + 3);
    let mut phone = phone(&rig).await;
    assert_eq!(needs(&mut phone).await, ["All is well.", "Yes."]);

    // It writes to the agent of the run, and that one has something to say about it. So that's the result, and
    // the user should hear of it.
    let own = talk_of(&run);
    let seen = json!({ "type": "session/isReadChanged", "isRead": true });
    act(&client, &own.session, seen).await;
    let own = own.session.rsplit('/').next().unwrap();
    let answer = prompt("I've found something", &[say("One thing is missing.")]);
    let answer = ["prompt", own, &answer];
    fine(&end(start(&mut agent(&rig, "check", Some(OTHER), &answer))));
    let changed = |it: &Follower| {
        let run = find(it, "check")?.runs[0].clone();
        (is_over(&run) && about(&run).said != "All is well.").then_some(run)
    };
    let run = client.until("another result", changed).await;
    is_result(&run, "One thing is missing.", 3 + 3 + 1);
    let needs = needs(&mut phone).await;
    assert_eq!(needs, ["One thing is missing.", "Yes."]);
}

/// With a higher one, all of them go on, and nobody has to do anything about that.
#[tokio::test(flavor = "multi_thread")]
async fn the_limit_stops_everybody_who_works_for_a_run() {
    let rig = Rig::new();
    let (mut client, mut check) = waiting_run(&rig, 1).await;
    let steps = [much(), say("It's fine.")];
    let stopped = end(start(&mut asks(&rig, "check", &steps)));
    stops_at_limit(&stopped, "Check");
    assert_eq!(rig.requests().len(), 3);
    // Nobody else even begins, neither here nor there.
    let sessions = client.list().await.len();
    let more = prompt("Look again", &[say("Never.")]);
    for more in [vec!["new", &more], vec!["prompt", OTHER, &more]] {
        stops_at_limit(&end(start(&mut agent(&rig, "check", None, &more))), "Check");
    }
    assert_eq!(
        (client.list().await.len(), rig.requests().len()),
        (sessions, 3)
    );

    extra(&mut check, |it| it.limit = Some(5));
    let higher = AutomationDefinitionPatch {
        meta: check.meta,
        ..Default::default()
    };
    update(&client, "check", higher).await.unwrap();
    let other = Talk::named(OTHER);
    client.open(&other, None).await;
    assert_eq!(turn(&mut client, &other, 1).await, "It's fine.");
    rig.release("tests");
    let run = ran(&mut client, "check", 1).await;
    let cost = about(&run).cost.unwrap().nanos;
    assert_eq!(cost, 1_000_000_000 + 4 * 20_000_000, "{run:?}");
    // Nobody has even seen a failure where nothing was at work at the time.
    let own = talk_of(&run);
    client.open(&own, None).await;
    let turns = &client.chat(&own).turns;
    let has_failed = |turn: &Turn| {
        let mut parts = turn.response_parts.iter();
        parts.any(|part| matches!(part, ResponsePart::Error(_)))
    };
    assert!(turns.len() == 2 && !turns.iter().any(has_failed));
}

/// The run was over in a moment, so nobody has to see its automation any more. But the agent that it has
/// asked works for hours, or hasn't even begun because it's busy, and the next host knows that, too.
#[tokio::test(flavor = "multi_thread")]
async fn another_agent_still_has_the_limit_when_the_run_is_over() {
    for is_busy in [false, true] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host();
        let mut client = follow(&rig).await;
        rig.hold("ask");
        rig.hold("look");
        let ask = prompt("Ask", &[runs("ask"), say("It's at work.")]);
        let mut ask = define(&rig, "Ask", "today at 9:00", &ask);
        extra(&mut ask, |it| it.limit = Some(1));
        add(&client, "ask", ask).await.unwrap();
        set_clock(&rig, &at("08:59:59"));
        rig.command("ask").await;
        let asked = if is_busy {
            let own = prompt("Work", &[runs("look"), say("That's mine.")]);
            fine(&end(start(&mut rig.sepulkit(&[
                "new",
                "--id",
                OTHER,
                "--no-wait",
                &own,
            ]))));
            rig.command("look").await;
            let text = prompt("Look at it", &[much(), say("Never.")]);
            start(&mut agent(&rig, "ask", None, &["prompt", OTHER, &text]))
        } else {
            let steps = [runs("look"), much(), say("Never.")];
            start(&mut asks(&rig, "ask", &steps))
        };
        rig.command("look").await;
        eventually("the other agent", || async {
            let run = saved(&rig, "ask")?["runs"][0].take();
            run["helpers"].as_array().map(drop)
        })
        .await;
        rig.release("ask");
        let is_gone = |it: &Follower| find(it, "ask").is_none().then_some(());
        client.until("the end of the run", is_gone).await;
        settle(&mut client).await;
        assert!(saved(&rig, "ask").is_some());

        rig.kill_host();
        rig.start_host();
        stops_at_limit(&end(asked), "Ask");
        let is_gone = || async { saved(&rig, "ask").is_none().then_some(()) };
        eventually("the end of all of it", is_gone).await;
    }
}

/// The other agent couldn't go on, and whoever has asked it has to see to that. The session is free for
/// everybody else.
#[tokio::test(flavor = "multi_thread")]
async fn a_failure_of_another_agent_holds_up_nobody() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(RETRIES, "0")]);
    let mut client = follow(&rig).await;
    rig.hold("tests");
    let check = define(
        &rig,
        "Check",
        "every hour",
        &leaves("tests", [say("It runs.")]),
    );
    add(&client, "check", check).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    waits_for(&mut client, "check", Some(Waits::Command)).await;
    let fails = Step {
        fail: 1,
        error: Some(script::Failure::Connection),
        ..say("Never.")
    };
    let failed = end(start(&mut asks(&rig, "check", &[fails])));
    assert_ne!(failed.code, 0, "{failed:?}");
    let look = prompt("Look", &[say("Nothing new.")]);
    let other = Talk::named(OTHER);
    let look = define_in(&rig, &other, "Look", "every day at 9:10", &look);
    add(&client, "look", look).await.unwrap();
    set_clock(&rig, &at("09:09:59"));
    is_result(&ran(&mut client, "look", 1).await, "Nothing new.", 1);
    waits_for(&mut client, "check", Some(Waits::Command)).await;
    // It can still be asked once more.
    let again = prompt("Once more", &[say("It's fine.")]);
    let again = ["prompt", OTHER, &again];
    fine(&end(start(&mut agent(&rig, "check", None, &again))));
}

/// Its agent has nothing to report at first, so its session is in the archive when the other one has found
/// something. It comes back for that, and goes out of the way like any other when the next run comes.
#[tokio::test(flavor = "multi_thread")]
async fn what_another_agent_finds_later_is_not_lost_in_the_archive() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let mut phone = phone(&rig).await;
    rig.hold("ask");
    rig.hold("look");
    let ask = prompt("Ask", &[runs("ask"), say(NOTHING)]);
    let ask = define(&rig, "Ask", "every hour", &ask);
    add(&client, "ask", ask).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    rig.command("ask").await;
    let asked = start(&mut asks(&rig, "ask", &[runs("look"), say("It's red.")]));
    rig.command("look").await;
    rig.release("ask");
    let own = talk_of(&ran(&mut client, "ask", 1).await);
    let state = async |client: &Follower, is_read: bool, is_archived: bool| {
        eventually("the state of its session", || async {
            let it = summary_of(client, &own).await;
            let state = (
                is(&it, SessionStatus::IsRead),
                is(&it, SessionStatus::IsArchived),
            );
            (state == (is_read, is_archived)).then_some(())
        })
        .await;
    };
    state(&client, true, true).await;
    rig.release("look");
    fine(&end(asked));
    let id = own.session.rsplit('/').next().unwrap();
    for (says, is_quiet) in [(NOTHING, true), ("The tests are red.", false)] {
        let found = prompt("I've found something", &[say(says)]);
        let found = ["prompt", id, &found];
        fine(&end(start(&mut agent(&rig, "ask", Some(OTHER), &found))));
        state(&client, is_quiet, is_quiet).await;
    }
    assert_eq!(needs(&mut phone).await, ["The tests are red."]);
    let seen = json!({ "type": "session/isReadChanged", "isRead": true });
    act(&client, &own.session, seen).await;
    rig.hold("ask");
    set_clock(&rig, &at("09:59:59"));
    rig.command("ask").await;
    state(&client, true, true).await;
}

/// The other agent has reached the limit, and then the user goes on with it. So a higher limit changes nothing
/// there any more.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_goes_on_where_the_user_has_taken_over() {
    let rig = Rig::new();
    let (mut client, mut check) = waiting_run(&rig, 1).await;
    let stopped = end(start(&mut asks(&rig, "check", &[much(), say("Never.")])));
    stops_at_limit(&stopped, "Check");
    let other = Talk::named(OTHER);
    client.open(&other, None).await;
    client
        .ask(&other, &prompt("Leave it", &[say("Fine.")]))
        .await;
    let count = rig.requests().len();
    extra(&mut check, |it| it.limit = Some(5));
    let higher = AutomationDefinitionPatch {
        meta: check.meta,
        ..Default::default()
    };
    update(&client, "check", higher).await.unwrap();
    settle(&mut client).await;
    assert_eq!(client.chat(&other).turns.len(), 2);
    assert_eq!(rig.requests().len(), count);
    waits_for(&mut client, "check", Some(Waits::Command)).await;
}

/// The run waits until the network is there again, and the other agent, which had no trouble with it, uses up
/// the rest in the meantime. So nobody asks the model once more.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_waits_for_the_network_can_come_to_its_limit() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(RETRIES, "0")]);
    let mut client = follow(&rig).await;
    rig.hold("ask");
    rig.hold("look");
    let fails = Step {
        fail: 1,
        error: Some(script::Failure::Connection),
        ..say("It's fine.")
    };
    let ask = prompt("Ask", &[runs("ask"), fails]);
    let mut ask = define(&rig, "Ask", "every day at 9:00", &ask);
    extra(&mut ask, |it| it.limit = Some(1));
    add(&client, "ask", ask.clone()).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    rig.command("ask").await;
    let asked = start(&mut asks(&rig, "ask", &[runs("look"), much()]));
    rig.command("look").await;
    rig.release("ask");
    waits_for(&mut client, "ask", Some(Waits::Trouble)).await;
    rig.release("look");
    stops_at_limit(&end(asked), "Ask");
    let count = rig.requests().len();
    set_clock(&rig, &at("09:30:00"));
    let run = ran(&mut client, "ask", 1).await;
    let AutomationRunLifecycle::Failed(failed) = &run.lifecycle else {
        panic!("{run:?}");
    };
    assert_eq!(failed.error.error_type, "limit");
    assert_eq!(rig.requests().len(), count);

    extra(&mut ask, |it| it.limit = None);
    let higher = AutomationDefinitionPatch {
        meta: ask.meta,
        ..Default::default()
    };
    update(&client, "ask", higher).await.unwrap();
    assert_eq!(about(&ran(&mut client, "ask", 1).await).said, "It's fine.");
}

/// The other agent is through while the one of the run is still busy, so what it says waits there. Then the model
/// can't be reached. That's an outage like any other: the same run goes on later, and hears it then.
#[tokio::test(flavor = "multi_thread")]
async fn what_another_agent_has_said_outlasts_an_outage() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(RETRIES, "0")]);
    let mut client = follow(&rig).await;
    rig.hold("ask");
    let fails = Step {
        fail: 1,
        error: Some(script::Failure::Connection),
        ..say("It's at work.")
    };
    let ask = prompt("Ask", &[runs("ask"), fails]);
    let ask = define(&rig, "Ask", "every day at 9:00", &ask);
    add(&client, "ask", ask).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    rig.command("ask").await;
    fine(&end(start(&mut asks(&rig, "ask", &[say("I'll look.")]))));
    let run = saved(&rig, "ask").unwrap()["runs"][0].take();
    let own = run["session"].as_str().unwrap();
    let report = prompt("Report", &[say("One thing is missing.")]);
    let report = ["prompt", own, "--no-wait", &report];
    fine(&end(start(&mut agent(&rig, "ask", Some(OTHER), &report))));
    rig.release("ask");
    waits_for(&mut client, "ask", Some(Waits::Trouble)).await;
    let talk = Talk::named(own);
    client.open(&talk, None).await;
    let waiting = client.chat(&talk).queued_messages.iter().flatten().count();
    assert_eq!((waiting, client.chat(&talk).turns.len()), (1, 1));
    set_clock(&rig, &at("09:15:00"));
    let run = ran(&mut client, "ask", 1).await;
    is_result(&run, "One thing is missing.", 4);
}

/// A limit is only for one day. Somebody looks at the session of the other agent, so that one stays open.
#[tokio::test(flavor = "multi_thread")]
async fn on_the_next_day_everybody_goes_on() {
    let rig = Rig::new();
    let (mut client, _) = waiting_run(&rig, 1).await;
    let stopped = end(start(&mut asks(&rig, "check", &[much(), say("Never.")])));
    stops_at_limit(&stopped, "Check");
    client.open(&Talk::named(OTHER), None).await;
    set_clock(&rig, &on(5, "00:10:00"));
    let again = prompt("Once more", &[say("It's fine.")]);
    let again = ["prompt", OTHER, &again];
    fine(&end(start(&mut agent(&rig, "check", None, &again))));
    rig.release("tests");
    let run = ran(&mut client, "check", 1).await;
    is_result(&run, "All is well.", 3 + 50 + 1);
}
