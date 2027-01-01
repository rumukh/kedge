//! What other agents do for a run, because its agent has asked them to.

use std::process::Command;

use ahp_types::state::{ResponsePart, Turn};
use sepulkit_link::{AGENT_MARK, CALL_MARK, SESSION_MARK, WORK_MARK, attention::Attention};

use super::{
    beside::{end_of, needs},
    later::{is_at_limit, is_result, left, result, settle, turn},
    *,
};
use crate::{
    cli::{Done, end, start},
    sessions::refreshed,
};

const OTHER: &str = "other";

/// What an agent does in its shell while it works for the newest run of this automation. `None` is the
/// session of the run itself.
pub fn agent(rig: &Rig, id: &str, session: Option<&str>, arguments: &[&str]) -> Command {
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

pub fn fine(done: &Done) {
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

/// The other agent is busy with something of the user, so it hasn't even begun when the run uses up the limit. With a
/// higher one, it does.
#[tokio::test(flavor = "multi_thread")]
async fn a_higher_limit_gets_to_whoever_has_not_begun_yet() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    rig.hold("mine");
    rig.hold("slow");
    let mine = prompt("Mine", &[runs("mine"), say("Yours.")]);
    client.prompt(&talk, "mine", &mine).await.unwrap();
    rig.command("mine").await;
    let steps = [runs("slow"), much(), say("Done.")];
    let mut check = define(&rig, "Check", "every day at 9:00", &prompt("Check", &steps));
    extra(&mut check, |it| it.limit = Some(1));
    add(&client, "check", check.clone()).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    rig.command("slow").await;
    let look = prompt("Look at it", &[say("It's fine.")]);
    let look = ["prompt", talk.name(), "--no-wait", &look];
    fine(&end(start(&mut agent(&rig, "check", None, &look))));
    rig.release("slow");
    is_at_limit(&ran(&mut client, "check", 1).await);
    rig.release("mine");
    end_of(&mut client, &talk, 2).await;

    extra(&mut check, |it| it.limit = Some(5));
    let higher = AutomationDefinitionPatch {
        meta: check.meta,
        ..Default::default()
    };
    update(&client, "check", higher).await.unwrap();
    assert_eq!(turn(&mut client, &talk, 2).await, "It's fine.");
    ran(&mut client, "check", 1).await;
}

/// The run waits until the network is there again, and the other agent, which had no trouble with it, uses up
/// the rest in the meantime. So nobody asks the model once more, and the user hears that it doesn't go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_waits_for_the_network_can_come_to_its_limit() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(RETRIES, "0")]);
    let mut client = follow(&rig).await;
    let mut phone = phone(&rig).await;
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
    let has_failed = |talk: &Attention| {
        let mut needs = talk.needs.iter();
        needs.any(|need| need.kind == NeedKind::Failed && need.title == "Ask")
    };
    settle(&mut phone).await;
    assert!(!said(&phone).iter().any(has_failed), "it goes on by itself");
    set_clock(&rig, &at("09:30:00"));
    is_at_limit(&ran(&mut client, "ask", 1).await);
    assert_eq!(rig.requests().len(), count);
    let rings = |it: &Follower| said(it).last().is_some_and(has_failed).then_some(());
    phone.until("that it has failed", rings).await;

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

/// The other agent is at work for the user, and the one of the run doesn't want to wait. It has to, because
/// nobody but the user can say that what they've asked for may stop.
#[tokio::test(flavor = "multi_thread")]
async fn no_other_agent_ends_a_turn_of_the_user() {
    let rig = Rig::new();
    let (mut client, _) = waiting_run(&rig, 100).await;
    let talk = client.new_session(&rig).await;
    rig.hold("slow");
    let steps = [runs("slow"), runs("deploy"), say("Yours is deployed.")];
    let mine = prompt("Mine", &steps);
    client.prompt(&talk, "mine", &mine).await.unwrap();
    rig.command("slow").await;
    let ask = prompt("What do you know?", &[say("Nothing.")]);
    let ask = ["prompt", talk.name(), "--steer", &ask];
    let asked = start(&mut agent(&rig, "check", None, &ask));
    let waits = |it: &Follower| it.chat(&talk).steering_message.as_ref().map(drop);
    client.until("what the other agent writes", waits).await;
    rig.release("slow");
    let done = end(asked);
    fine(&done);
    let expected = "If it's at work for somebody else, that comes first.";
    assert!(done.err.contains(expected), "{done:?}");
    assert_eq!(turn(&mut client, &talk, 1).await, "Yours is deployed.");
    assert_eq!(turn(&mut client, &talk, 2).await, "Nothing.");
}

/// A reminder waits for the network, and then another agent writes something in its session, or the user does. They
/// may not even know of it, so it still comes.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_takes_over_a_reminder_that_waits_for_the_network() {
    for is_user in [false, true] {
        a_reminder_still_comes(is_user).await;
    }
}

async fn a_reminder_still_comes(is_user: bool) {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(RETRIES, "0")]);
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    let fails = Step {
        fail: 1,
        error: Some(script::Failure::Connection),
        ..say("Never.")
    };
    let remind = prompt("Remind", &[fails]);
    let remind = define_in(&rig, &talk, "Anna", "today at 9:00", &remind);
    add(&client, "anna", remind).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    waits_for(&mut client, "anna", Some(Waits::Trouble)).await;
    // The scripted model goes by the last prompt, so this has the answer for both.
    let ask = prompt("Is it built?", &[say("Yes."), say("Call Anna.")]);
    let mut ask = rig.sepulkit(&["prompt", talk.name(), &ask]);
    if !is_user {
        let other = client.new_session(&rig).await;
        ask.env(AGENT_MARK, "1").env(SESSION_MARK, other.name());
    }
    fine(&end(start(&mut ask)));
    set_clock(&rig, &at("09:20:00"));
    assert_eq!(turn(&mut client, &talk, 3).await, "Call Anna.");
    let is_gone = |it: &Follower| find(it, "anna").is_none().then_some(());
    client.until("the end of the reminder", is_gone).await;
}

/// The laptop has asked for all of this, and then it's locked out. So the other agent stops as well. What was to
/// run once stays in the list, and says why nothing comes of it.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_works_for_a_lost_device_stops() {
    let (server, line) = pair::server().await;
    set_clock(&server, &at("08:00:00"));
    server.start_host();
    let pair = Pair::between(server, line, Rights::Full).await;
    let server = &pair.server;
    let (mut owner, laptop) = (follow(server).await, pair.client().await);
    server.hold("tests");
    server.hold("look");
    let check = leaves("tests", [say("Another one looks at it.")]);
    let check = define(server, "Check", "today at 9:00", &check);
    add(&laptop, "check", check).await.unwrap();
    set_clock(server, &at("08:59:59"));
    waits_for(&mut owner, "check", Some(Waits::Command)).await;
    let asked = start(&mut asks(server, "check", &[runs("look"), say("Never.")]));
    server.command("look").await;
    // No turn is running just now, so this is from a script that it has left there.
    let soon = "every 10 minutes, until it has run once";
    let later = ["automation", "add", "Later", "--when", soon, "Never."];
    fine(&end(start(&mut agent(server, "check", None, &later))));
    let count = server.requests().len();
    let id = pair.laptop_id();
    let ended = as_json(&mut server.sepulkit(&["devices", "revoke", id.as_str()]));
    assert!(ended["ended"].to_string().contains("Look at it"), "{ended}");
    assert_ne!(end(asked).code, 0);
    let run = ran(&mut owner, "check", 1).await;
    let is_cancelled = matches!(run.lifecycle, AutomationRunLifecycle::Cancelled(_));
    assert!(is_cancelled, "{run:?}");
    set_clock(server, &at("09:30:00"));
    settle(&mut owner).await;
    let entries = owner.mirror.automations.as_ref().unwrap().entries.iter();
    let problems = entries.map(|entry| EntryExtra::of(entry).problem);
    let expected = "The device that had set it up may not do that any more.";
    let expected = vec![Some(expected.to_owned()); 2];
    assert_eq!(problems.collect::<Vec<_>>(), expected);
    assert_eq!(server.requests().len(), count);
}

/// Something that's only for once has failed, and somebody lets it go on in its session. From then on, it's theirs. If
/// the device is locked out that had set it up, that's nothing to them, and the limit still counts. If it's theirs,
/// it says so and stays.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_goes_on_with_a_run_answers_for_it() {
    for is_laptops in [true, false] {
        let (server, line) = pair::server().await;
        set_clock(&server, &at("08:00:00"));
        server.start_host_with(&[(RETRIES, "0")]);
        let pair = Pair::between(server, line, Rights::Full).await;
        let server = &pair.server;
        let (mut owner, laptop) = (follow(server).await, pair.client().await);
        let fails = Step {
            fail: 1,
            error: Some(script::Failure::SignInNeeded),
            ..runs("slow")
        };
        let once = prompt("Once", &[fails, much(), much(), say("Never.")]);
        let mut once = define(server, "Once", "today at 9:00", &once);
        extra(&mut once, |it| it.limit = Some(1));
        let by = if is_laptops { &laptop } else { &owner };
        add(by, "once", once).await.unwrap();
        server.hold("slow");
        set_clock(server, &at("08:59:59"));
        let talk = talk_of(&ran(&mut owner, "once", 1).await);
        owner.open(&talk, None).await;
        let failed = owner.chat(&talk).turns[0].id.clone();
        let resume = json!({ "type": "chat/turnResume", "turnId": failed });
        let by = if is_laptops { &owner } else { &laptop };
        act(by, &talk.chat, resume).await;
        server.command("slow").await;
        let id = pair.laptop_id();
        as_json(&mut server.sepulkit(&["devices", "revoke", id.as_str()]));
        let count = server.requests().len();
        server.release("slow");
        settle(&mut owner).await;
        let entry = find(&owner, "once").unwrap();
        let problem = EntryExtra::of(entry).problem.unwrap();
        if is_laptops {
            is_at_limit(&entry.runs[0]);
            assert_eq!(server.requests().len(), count + 1);
        } else {
            let expected = "The device that it was running for may not do that any more.";
            assert_eq!(problem, expected);
            assert_eq!(server.requests().len(), count);
        }
    }
}

/// The other agent has used up the limit, and the host has died before the automation could save that. So the
/// next one looks into all sessions of the run before the agent goes on that waits for the other one. It doesn't
/// matter whether that can be saved now.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_host_knows_what_another_agent_has_cost() {
    for can_save in [true, false] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host();
        let client = follow(&rig).await;
        for id in ["ask", "look", "much"] {
            rig.hold(id);
        }
        let check = prompt("Check", &[runs("ask"), say("Never.")]);
        let mut check = define(&rig, "Check", "every day at 9:00", &check);
        extra(&mut check, |it| it.limit = Some(1));
        add(&client, "check", check).await.unwrap();
        set_clock(&rig, &at("08:59:59"));
        rig.command("ask").await;
        let steps = [runs("look"), much(), say("Never.")];
        let asked = start(&mut asks(&rig, "check", &steps));
        rig.command("look").await;
        eventually("the first reply of the other agent", || async {
            let run = saved(&rig, "check")?["runs"][0].take();
            (run["costs"].as_array()?.len() == 2).then_some(())
        })
        .await;
        let in_the_way = block_saving(&rig).await;
        rig.release("look");
        rig.command("much").await;
        rig.kill_host();
        if can_save {
            fs::remove_dir(&in_the_way).unwrap();
        }
        let count = rig.requests().len();

        rig.start_host();
        stops_at_limit(&end(asked), "Check");
        let mut client = follow(&rig).await;
        if !can_save {
            settle(&mut client).await;
            assert_eq!(rig.requests().len(), count);
            fs::remove_dir(&in_the_way).unwrap();
        }
        is_at_limit(&ran(&mut client, "check", 1).await);
        assert_eq!(rig.requests().len(), count);
    }
}

/// A program that an agent has started asks as soon as there's a host again, and that one hasn't even read its
/// automations yet. The limit counts all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_limit_counts_from_the_first_moment() {
    let rig = Rig::new();
    let (client, _) = waiting_run(&rig, 1).await;
    let stopped = end(start(&mut asks(&rig, "check", &[much(), say("Never.")])));
    stops_at_limit(&stopped, "Check");
    let (sessions, count) = (client.list().await.len(), rig.requests().len());
    let more = prompt("Look again", &[say("Never.")]);
    let mut new = agent(&rig, "check", None, &["new", &more]);
    rig.kill_host();
    let back = without_automations(&rig);
    let clients = || rig.log().matches("a client says hello").count();
    let before = clients();
    rig.start_host();
    let new = start(&mut new);
    let is_there = || async { (clients() > before).then_some(()) };
    eventually("somebody who asks", is_there).await;
    back();
    stops_at_limit(&end(new), "Check");
    let client = follow(&rig).await;
    let now = (client.list().await.len(), rig.requests().len());
    assert_eq!(now, (sessions, count));
}

/// What the other agent costs can't be saved at the moment. It has to stop all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_limit_holds_while_nobody_can_save_the_costs() {
    let rig = Rig::new();
    let (mut client, _) = waiting_run(&rig, 1).await;
    let mut asks = asks(&rig, "check", &[much(), much(), much(), say("Never.")]);
    let count = rig.requests().len();
    let in_the_way = block_saving(&rig).await;
    stops_at_limit(&end(start(&mut asks)), "Check");
    // It may get to the next one while the host hears of that.
    let more = rig.requests().len() - count;
    assert!(more <= 2, "{more}");
    fs::remove_dir(&in_the_way).unwrap();
    rig.release("tests");
    is_at_limit(&ran(&mut client, "check", 1).await);
}

/// The agent of a run sets up something for later, and nobody has to agree to that. So all of it shares the limit
/// of its automation. Once that's used up, nothing of it starts, and it can't set up any more. With a higher one,
/// all of it goes on, here even in the same session.
#[tokio::test(flavor = "multi_thread")]
async fn what_an_agent_sets_up_for_later_shares_the_limit() {
    let rig = Rig::new();
    let (mut client, mut check) = waiting_run(&rig, 1).await;
    let later = |name: &str, when: &str, steps: &[Step]| {
        let text = prompt(name, steps);
        let add = ["automation", "add", name, "--when", when, &text];
        end(start(&mut agent(&rig, "check", None, &add)))
    };
    // Only the host has the clock of this test.
    let soon = "every 10 minutes, until it has run once";
    fine(&later("First", soon, &[much(), say("That's the first.")]));
    let hourly = "every hour, until it has run once";
    fine(&later("Second", hourly, &[say("That's the second.")]));
    let named = |it: &Follower, name: &str| {
        let mut all = it.mirror.automations.as_ref()?.entries.iter();
        all.find(|it| it.definition.title == name).cloned()
    };
    // The user has agreed to what repeats, and so to its limit, unless nobody asks them any more.
    let daily = "every day at 5:00";
    for (allow_all, payer) in [("off", None), ("on", Some("Check"))] {
        fine(&end(start(&mut rig.sepulkit(&["allow-all", allow_all]))));
        fine(&later(allow_all, daily, &[say("Never.")]));
        let added = |it: &Follower| Some(EntryExtra::of(&named(it, allow_all)?).paid_by);
        let paid_by = client.until("what repeats", added).await;
        assert_eq!(paid_by.as_deref(), payer);
    }
    // They can give it a limit of its own, also with the same number.
    let own = ["automation", "change", "on", "--limit", "200"];
    fine(&end(start(&mut rig.sepulkit(&own))));
    let is_own = |it: &Follower| {
        let paid_by = EntryExtra::of(&named(it, "on")?).paid_by;
        paid_by.is_none().then_some(())
    };
    client.until("a limit of its own", is_own).await;
    // The user has set this one up. An agent can move it, but it's still theirs. And nobody but them says what
    // may be used up.
    let when = When::read(soon, &Zoned::now()).unwrap();
    let mut mine = define(&rig, "Mine", "every hour", "Never.");
    automations::set_when(&mut mine, &when, false);
    add(&client, "mine", mine).await.unwrap();
    let change = |name: &str, what: &[&str]| {
        let change = [&["automation", "change", name], what].concat();
        end(start(&mut agent(&rig, "check", None, &change)))
    };
    fine(&change("Mine", &["--name", "Moved", "--when", daily]));
    let moved = client.until("the change", |it| named(it, "Moved")).await;
    assert_eq!(EntryExtra::of(&moved).paid_by, None);
    // Wherever this computer is, the limit still goes by the same day.
    let zone = DefinitionExtra::of(&moved.definition).zone;
    assert_eq!(zone.as_deref(), Some("Europe/Berlin"));
    for name in ["Check", "Moved", "Second"] {
        let refused = change(name, &["--limit", "none"]);
        assert_ne!(refused.code, 0, "{refused:?}");
        let expected = "Only the user can raise this limit.";
        assert!(refused.err.contains(expected), "{refused:?}");
    }
    set_clock(&rig, &at("09:09:59"));
    let is_over = |it: &Follower| {
        let first = named(it, "First")?;
        first.runs.first().is_some_and(is_over).then_some(first)
    };
    let first = client.until("the end of the first one", is_over).await;
    is_at_limit(&first.runs[0]);
    assert_eq!(EntryExtra::of(&first).paid_by.as_deref(), Some("Check"));
    let payer = EntryExtra::of(find(&client, "check").unwrap());
    let of_day = payer.cost_of_day.unwrap().nanos;
    assert_eq!(
        (payer.is_at_limit, of_day),
        (true, 1_000_000_000 + 2 * 20_000_000)
    );

    let count = rig.requests().len();
    stops_at_limit(&later("Third", soon, &[say("Never.")]), "Check");
    let own = define(&rig, "Own", daily, "Never.");
    add(&client, "own", own).await.unwrap();
    let run = ["automation", "run", "Own"];
    let run = end(start(&mut agent(&rig, "check", None, &run)));
    stops_at_limit(&run, "Check");
    set_clock(&rig, &at("09:59:59"));
    let left_out = |it: &Follower| EntryExtra::of(&named(it, "Second")?).left_out;
    let left_out = client.until("a time that's left out", left_out).await;
    assert_eq!((left_out.count, left_out.why), (1, LeaveReason::Limit));
    assert_eq!(rig.requests().len(), count);

    extra(&mut check, |it| it.limit = Some(5));
    let higher = AutomationDefinitionPatch {
        meta: check.meta,
        ..Default::default()
    };
    update(&client, "check", higher).await.unwrap();
    let is_gone = |name: &'static str| move |it: &Follower| named(it, name).is_none().then_some(());
    client.until("the first one", is_gone("First")).await;
    set_clock(&rig, &at("10:59:59"));
    client.until("the second one", is_gone("Second")).await;
    let talk = talk_of(&first.runs[0]);
    client.open(&talk, None).await;
    let turns = client.chat(&talk).turns[1..].iter().map(text);
    let turns: Vec<String> = turns.collect();
    let [first, second] = &turns[..] else {
        panic!("{turns:?}");
    };
    assert!(first.ends_with("That's the first."), "{turns:?}");
    assert_eq!(second, "That's the second.");
    rig.release("tests");
    ran(&mut client, "check", 1).await;
}

/// The agent of a run and another one work for it, and the host is killed again and again. Whatever they have cost
/// counts, and only once.
#[tokio::test(flavor = "multi_thread")]
async fn every_reply_counts_once_whenever_the_host_dies() {
    for round in 0..4 {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host();
        let mut client = follow(&rig).await;
        rig.hold("ask");
        rig.hold("tests");
        let steps = [
            left("tests", "task"),
            runs("ask"),
            say("Asked."),
            say("Done."),
        ];
        let check = define(&rig, "Check", "every day at 9:00", &prompt("Check", &steps));
        add(&client, "check", check).await.unwrap();
        set_clock(&rig, &at("08:59:59"));
        rig.command("ask").await;
        let steps = (0..12).map(|it| Step {
            pause: 5,
            ..runs(&format!("look-{it}"))
        });
        let look: Vec<Step> = steps.chain([say("It's fine.")]).collect();
        let look = prompt("Look at it", &look);
        let new = ["new", "--id", OTHER, "--no-wait", &look];
        fine(&end(start(&mut agent(&rig, "check", None, &new))));
        rig.release("ask");
        rig.release("tests");
        for kill in 0..3 {
            sleep(Duration::from_millis(40 + (round * 53 + kill * 211) % 600)).await;
            rig.kill_host();
            rig.begin_host(&[]);
        }
        client = follow(&rig).await;
        let run = ran(&mut client, "check", 1).await;
        let mut is_at_work = true;
        while is_at_work {
            settle(&mut client).await;
            let list = client.list().await;
            is_at_work = list.iter().any(|it| is(it, SessionStatus::InProgress));
        }
        let mut sum = 0;
        for talk in [talk_of(&run), Talk::named(OTHER)] {
            client.open(&talk, None).await;
            sum += client.extra(&talk).cost.unwrap().nanos;
        }
        let entry = find(&client, "check").unwrap();
        let counted = about(&entry.runs[0]).cost.unwrap().nanos;
        let of_day = EntryExtra::of(entry).cost_of_day.unwrap().nanos;
        assert_eq!((counted, of_day), (sum, sum), "round {round}");
    }
}

/// To keep a conversation in the cache costs something each time. Nobody comes back to what was only for a run, so
/// that's only done as long as its agents have something to do, or wait for it to end. Then it's a part of what the
/// run costs, although no turn is running.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_only_for_a_run_is_kept_until_its_agents_are_done() {
    let rig = Rig::new();
    rig.set(&json!({ "keep_cache": true }));
    fs::write(rig.place.folder.join(script::SHORT_CACHE), "").unwrap();
    let (mut client, _) = waiting_run(&rig, 100).await;
    let long = [runs("look"), say("It's fine.")].map(|step| Step {
        tokens: 80_000,
        ..step
    });
    fine(&end(start(&mut asks(&rig, "check", &long))));
    // The other one is done, and this one waits for its tests. That takes half a minute.
    let replies = |it: &Follower| Some(result(find(it, "check")?.runs.first()?).1);
    let is_kept = |it: &Follower| (replies(it)? == 2 + 2 + 1).then_some(());
    client.until("the same request once more", is_kept).await;
    assert_eq!(refreshed(&rig), ["tests"]);
    let run = find(&client, "check").unwrap().runs[0].clone();
    assert_eq!(about(&run).waits, Some(Waits::Command));
    assert!(rig.requests().iter().all(|it| it.short_cache));
    rig.release("tests");
    let run = ran(&mut client, "check", 1).await;
    is_result(&run, "All is well.", 2 + 2 + 1 + 1);
}
/// A command in the background can ask a model as often as it likes, and no turn is running then.
#[tokio::test(flavor = "multi_thread")]
async fn a_limit_also_counts_for_what_is_asked_in_the_background() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let steps = [
        left("build", "task"),
        say("It builds."),
        say("It's through."),
    ];
    let mut definition = define(&rig, "Much", "every hour", &prompt("Much", &steps));
    extra(&mut definition, |it| it.limit = Some(1));
    add(&client, "much", definition).await.unwrap();
    rig.hold("build");
    set_clock(&rig, &at("08:59:59"));
    waits_for(&mut client, "much", Some(Waits::Command)).await;
    let talk = talk_of(&find(&client, "much").unwrap().runs[0]);
    client.open(&talk, None).await;
    let build = client.extra(&talk).background[0].id.clone();
    let ask = |credits| {
        let answer = Step {
            credits,
            ..say("Yes.")
        };
        let question = prompt("Is it any good?", &[answer]);
        let mut ask = agent(&rig, "much", None, &["ask", &question]);
        end(start(ask.env(CALL_MARK, &build)))
    };
    // The user does something else here, and that has nothing to do with it.
    let hello = prompt("Hello", &[say("Hello.")]);
    client.prompt(&talk, "hello", &hello).await.unwrap();
    client.end_of(&talk, "hello").await;
    let done = ask(1);
    assert_eq!((done.code, &*done.out), (0, "Yes.\n"), "{done:?}");
    let refused = ask(0);
    assert_eq!((refused.code, &*refused.out), (1, ""), "{refused:?}");
    assert!(
        refused.err.contains("limit of 1 credit a day"),
        "{refused:?}"
    );
    // Its end would wake the agent, and that would cost something again.
    rig.release("build");
    let run = ran(&mut client, "much", 1).await;
    is_at_limit(&run);
    is_result(&run, "", 2 + 50);
    assert_eq!(rig.requests().len(), 4);
}
