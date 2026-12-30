//! What other agents do for a run, because its agent has asked them to.

use std::process::Command;

use sepulkit_link::{AGENT_MARK, SESSION_MARK, WORK_MARK};

use super::{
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

    // It writes to the agent of the run, and that one has something to say about it. So that's the result.
    let own = talk_of(&run).session;
    let own = own.rsplit('/').next().unwrap();
    let answer = prompt("I've found something", &[say("One thing is missing.")]);
    let answer = ["prompt", own, &answer];
    fine(&end(start(&mut agent(&rig, "check", Some(OTHER), &answer))));
    let changed = |it: &Follower| {
        let run = find(it, "check")?.runs[0].clone();
        (is_over(&run) && about(&run).said != "All is well.").then_some(run)
    };
    let run = client.until("another result", changed).await;
    is_result(&run, "One thing is missing.", 3 + 3 + 1);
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
    let own = talk_of(&run);
    client.open(&own, None).await;
    let turns = &client.chat(&own).turns;
    assert!(turns.len() == 2 && turns.iter().all(is_complete));
}

/// The run was over in a moment, so nobody has to see its automation any more. But the agent that it has
/// asked works for hours, and the next host knows that, too.
#[tokio::test(flavor = "multi_thread")]
async fn another_agent_still_has_the_limit_when_the_run_is_over() {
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
    let steps = [runs("look"), much(), say("Never.")];
    let asked = start(&mut asks(&rig, "ask", &steps));
    rig.command("look").await;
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
