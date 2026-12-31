//! Agents that give work to each other come to an end.

use std::process::Command;

use ahp_types::state::{Message, MessageKind};
use sepulkit_link::{
    AGENT_MARK, SESSION_MARK,
    extension::{self, Chain, FromAgent, GIVE_WORK, GiveWork, NewSession, SessionExtra},
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    cli::{Done, end, fine, json, new_session, start},
    pair::Pair,
    rig::{Follower, Rig, Talk},
};

/// As if the agent of this session did it.
fn run(session: &str, command: &mut Command) -> Done {
    end(start(
        command.env(AGENT_MARK, "1").env(SESSION_MARK, session),
    ))
}

fn agent(rig: &Rig, session: &str, arguments: &[&str]) -> Done {
    run(session, &mut rig.sepulkit(arguments))
}

/// The session that this has started.
fn started(done: &Done) -> String {
    assert_eq!(done.code, 0, "{done:?}");
    let new: Value = serde_json::from_str(&done.out).unwrap();
    new["session"].as_str().unwrap().to_owned()
}

fn started_by(rig: &Rig, session: &str) -> String {
    started(&agent(rig, session, &["new", "--json", "Check this"]))
}

#[test]
fn an_agent_that_checks_work_doesnt_start_another_one_for_its_own() {
    let rig = Rig::new();
    let own = new_session(&rig);
    fine(&rig, &["rename", &own, "Make", "imports", "faster"]);
    let checker = started_by(&rig, &own);
    // Its own work can be checked, too. But that has to be the end.
    let last = started_by(&rig, &checker);
    for prompt in [&["Check this"][..], &[]] {
        let refused = agent(&rig, &last, &[&["new"], prompt].concat());
        assert_eq!(refused.code, 1, "{refused:?}");
        assert!(refused.err.contains("So do this yourself."), "{refused:?}");
    }
    let list = fine(&rig, &["list"]);
    assert_eq!(list.lines().count(), 3, "{list}");
    assert!(
        list.contains("started by \"Make imports faster\""),
        "{list}"
    );

    // It can still talk to the others, and everybody sees who it is.
    let asked = agent(&rig, &last, &["prompt", &own, "Is this on purpose?"]);
    assert_eq!(asked.code, 0, "{asked:?}");
    let turns = json(&rig, &["show", &own])["turns"].take();
    let message: Message = serde_json::from_value(turns[0]["message"].clone()).unwrap();
    assert_eq!(message.origin.kind, MessageKind::Agent);
    assert_eq!(message.meta.unwrap()["sepulkit"]["sender"], "Check this");

    // If the user goes on with it, it's an agent of theirs.
    fine(&rig, &["prompt", &last, "Repair what you've found"]);
    started_by(&rig, &last);
}

/// With a rule such as "Let another agent use the browser", that one would otherwise start the next.
#[test]
fn an_agent_hears_what_is_from_others_and_who_has_started_it() {
    let rig = Rig::new();
    let own = new_session(&rig);
    // Without a script, the model repeats all that it gets.
    let heard = |prompt: &str, who: &str| format!("Deterministic echo: {prompt}{who}\n\n");
    let from_agent = "\n(This is from another of the user's agents.)";
    let delegated = "\n(This is from another of the user's agents. One of them has started you, so this is \
                     delegated to you already: do it yourself.)";
    let new = agent(&rig, &own, &["new", "--id", "worker", "Check this"]);
    assert_eq!(new.out, heard("Check this", delegated), "{new:?}");
    let next = agent(&rig, &own, &["prompt", "worker", "Check that, too"]);
    assert_eq!(next.out, heard("Check that, too", delegated), "{next:?}");
    let back = agent(&rig, "worker", &["prompt", &own, "On purpose?"]);
    assert_eq!(back.out, heard("On purpose?", from_agent), "{back:?}");

    // What the user writes stays as it is, and people don't see these words.
    let users = ["prompt", "worker", "--id", "users", "Go on"];
    assert_eq!(fine(&rig, &users), heard("Go on", ""));
    let turns = json(&rig, &["show", "worker"])["turns"].take();
    let turns = turns.as_array().unwrap().iter();
    let texts: Vec<_> = turns.map(|turn| &turn["message"]["text"]).collect();
    assert_eq!(texts, ["Check this", "Check that, too", "Go on"]);
    // Earlier versions have saved the prompts of agents in the same way. If one comes again, it's still the same.
    let again = agent(&rig, &own, &users);
    assert_eq!(again.out, heard("Go on", ""), "{again:?}");
}

/// An agent of the Sepulkit that somebody works with tries out this one here.
#[test]
fn an_agent_from_elsewhere_can_start_others_and_they_cant() {
    let rig = Rig::new();
    let new = started_by(&rig, &Uuid::now_v7().to_string());
    assert!(fine(&rig, &["list"]).contains("started by another agent"));
    let refused = agent(&rig, &new, &["new", "Check this"]);
    assert_eq!(refused.code, 1, "{refused:?}");
}

/// The other one doesn't know any of the sessions here. But it knows how many agents there were.
#[tokio::test(flavor = "multi_thread")]
async fn it_also_ends_on_another_device() {
    let pair = Pair::new().await;
    let own = new_session(&pair.laptop);
    fine(&pair.laptop, &["rename", &own, "Make", "imports", "faster"]);
    let folder = pair.server.project();
    let new = ["new", "--json", "--folder", folder.to_str().unwrap(), "Go"];
    let there = started(&run(&own, &mut pair.sepulkit(&new)));
    let list = fine(&pair.server, &["list"]);
    assert!(
        list.contains("started by \"Make imports faster\""),
        "{list}"
    );
    let last = started_by(&pair.server, &there);
    let refused = agent(&pair.server, &last, &["new", "Check this"]);
    assert_eq!(refused.code, 1, "{refused:?}");
}

async fn give(client: &Follower, talk: &Talk, is_new: bool) -> Result<FromAgent, String> {
    let channel = talk.session.clone();
    let work = None;
    let wish = GiveWork {
        channel,
        is_new,
        work,
        call: None,
    };
    let given = client.client.request(GIVE_WORK, wish).await;
    given.map_err(|failure| failure.to_string())
}

/// A new session of the agent in another one.
async fn session_of(client: &mut Follower, rig: &Rig, talk: &Talk) -> Talk {
    let from = give(client, talk, true).await.unwrap();
    let new = Talk::named(&Uuid::now_v7().to_string());
    let params = json!({
        "channel": new.session,
        "workingDirectories": [sepulkit_link::files::uri(&rig.project())],
        "_meta": extension::to_meta(&NewSession { from: Some(from) }),
    });
    let created: Result<Value, _> = client.client.request("createSession", params).await;
    created.unwrap();
    client.open(&new, Some(20)).await;
    new
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_dont_go_on_for_ever_without_a_word_from_the_user() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let own = client.new_session(&rig).await;
    let worker = session_of(&mut client, &rig, &own).await;
    let SessionExtra { started_by, .. } = client.extra(&worker);
    assert_eq!(started_by.unwrap().session.as_ref(), Some(&own.session));

    // Both count in the same place, and a new session alone doesn't.
    for _ in 0..30 {
        give(&client, &own, false).await.unwrap();
        give(&client, &worker, false).await.unwrap();
        give(&client, &worker, true).await.unwrap();
    }
    // The next host knows about it. Whatever comes after an answer finds that it's saved.
    client.open(&own, Some(20)).await;
    rig.kill_host();
    rig.start_host();
    for _ in 0..40 {
        give(&client, &own, false).await.unwrap();
    }
    let refused = |given: Result<FromAgent, String>| {
        let problem = given.unwrap_err();
        assert!(problem.contains("100 times"), "{problem}");
    };
    for is_new in [false, true] {
        refused(give(&client, &own, is_new).await);
        refused(give(&client, &worker, is_new).await);
    }

    // What an agent writes changes nothing, wherever that is.
    let from_agent = |id: &str| {
        json!({
            "type": "chat/turnStarted",
            "turnId": id,
            "startedAt": "2026-01-01T00:00:00.000Z",
            "message": { "text": "Go on", "origin": { "kind": "agent" } },
        })
    };
    for talk in [&own, &worker] {
        let prompt = serde_json::from_value(from_agent(&talk.session)).unwrap();
        client.client.dispatch(&talk.chat, &prompt).await.unwrap();
    }
    refused(give(&client, &own, false).await);
    refused(give(&client, &worker, false).await);

    // If the user goes on with one of them, that's what counts for this one.
    client.ask(&worker, "Go on").await;
    let given = give(&client, &worker, true).await.unwrap();
    assert_eq!(given.chain.level, 1);
    refused(give(&client, &own, false).await);
    client.ask(&own, "Go on, too").await;
    give(&client, &own, false).await.unwrap();
}

/// Then there's nobody who could still say something.
#[tokio::test(flavor = "multi_thread")]
async fn agents_ask_the_user_if_nobody_knows_any_more_what_they_wanted() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let own = client.new_session(&rig).await;
    let worker = session_of(&mut client, &rig, &own).await;
    let params = json!({ "channel": own.session });
    let deleted: Result<Value, _> = client.client.request("disposeSession", params).await;
    deleted.unwrap();
    let problem = give(&client, &worker, false).await.unwrap_err();
    assert!(problem.contains("doesn't exist any more"), "{problem}");

    // One that nobody has ever known.
    let other = Talk::named(&Uuid::now_v7().to_string());
    let given = give(&client, &other, false).await.unwrap();
    let nobody = Chain {
        root: None,
        level: 2,
    };
    assert_eq!(given.chain, nobody);
}
