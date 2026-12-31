//! "Allow all": nothing asks the user before a call any more, and only they can say so.

use std::process::Command;

use ahp_types::{
    actions::StateAction,
    state::{ToolCallState, TurnState},
};
use sepulkit_link::{
    AGENT_MARK, SESSION_MARK,
    client::{Event, Failure},
    extension::{ALLOW_ALL, AllowAll, HOST},
};
use sepulkit_tests::script::{call, prompt, say};
use serde_json::{Value, json};

use crate::{
    cli::{Done, end, fine, json, new_session, sepulkit, start, talk},
    extensions::{self, HOOKS, publish},
    pair::Pair,
    raw::Raw,
    remote,
    rig::{Follower, Rig, Talk, calls, is_complete, text},
};

/// Says it for this channel.
pub async fn allow(client: &Follower, channel: &str, on: Option<bool>) -> Result<Value, Failure> {
    let params = AllowAll {
        channel: channel.into(),
        on,
        call: None,
        for_all_runs: true,
    };
    client.client.request(ALLOW_ALL, params).await
}

/// The same as the answer to this question.
pub async fn answer(
    client: &Follower,
    channel: &str,
    on: Option<bool>,
    (_, call): &(String, String),
) -> Result<Value, Failure> {
    let params = AllowAll {
        channel: channel.into(),
        on,
        call: Some(call.clone()),
        for_all_runs: true,
    };
    client.client.request(ALLOW_ALL, params).await
}

/// Two calls that need a yes: one always, and one because nobody trusts the folder.
pub fn risky(name: &str) -> String {
    let steps = [
        call("run", json!({ "id": name, "ask": true })),
        call(
            "write",
            json!({ "path": format!("{name}.txt"), "content": "x" }),
        ),
        say(&format!("{name} is done.")),
    ];
    prompt(name, &steps)
}

/// About all sessions, about this one, and what counts in it.
type State = (Option<bool>, Option<bool>, bool);

async fn until(client: &mut Follower, talk: &Talk, expected: State) {
    let what = format!("{expected:?}");
    let is_so = |it: &Follower| (state(it, talk) == expected).then_some(());
    client.until(&what, is_so).await;
}

fn state(client: &Follower, talk: &Talk) -> State {
    let host = client.mirror.host.as_ref().unwrap();
    let extra = client.extra(talk);
    (
        host.allows_all,
        extra.allows_all,
        host.allows_all_in(&extra),
    )
}

/// How many questions this client has seen.
fn count_questions(client: &Follower) -> usize {
    let is_question = |event: &&Event| match event {
        Event::Changed(change) => match &change.action {
            StateAction::ChatToolCallReady(ready) => ready.confirmed.is_none(),
            _ => false,
        },
        _ => false,
    };
    client.events.iter().filter(is_question).count()
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_asks_in_a_session_where_everything_is_allowed() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let session = client.new_session(&rig).await;
    until(&mut client, &session, (Some(false), None, false)).await;
    client.prompt(&session, "a", &risky("a")).await.unwrap();
    client.question(&session).await;

    // That's the answer to the question, and to all that would follow.
    allow(&client, &session.session, Some(true)).await.unwrap();
    until(&mut client, &session, (Some(false), Some(true), true)).await;
    let turn = client.end_of(&session, "a").await;
    assert!(is_complete(&turn), "{turn:?}");
    assert_eq!(text(&turn), "a is done.");
    assert_eq!(count_questions(&client), 1);
    // Everybody sees that it needed a yes.
    let calls = calls(&turn.response_parts);
    let approved = calls.filter(|call| match call {
        ToolCallState::Completed(call) => {
            serde_json::to_value(&call.confirmed).unwrap() == "user-action"
        }
        _ => false,
    });
    assert_eq!(approved.count(), 2);

    // It's still so after a restart, and also if the last host died in the middle of its work.
    rig.hold("b");
    client.prompt(&session, "b", &risky("b")).await.unwrap();
    rig.command("b").await;
    rig.kill_host();
    rig.release("b");
    rig.start_host();
    let turn = client.end_of(&session, "b").await;
    assert_eq!(text(&turn), "b is done.");
    assert_eq!(count_questions(&client), 1);
    until(&mut client, &session, (Some(false), Some(true), true)).await;
    let list = client.list().await;
    let meta = list[0].meta.as_ref().unwrap();
    assert_eq!(meta["sepulkit"]["allowsAll"], true);

    // In all others, nothing has changed. And here, everything is as before when they switch it off.
    let other = client.new_session(&rig).await;
    client.prompt(&other, "c", &risky("c")).await.unwrap();
    client.question(&other).await;
    allow(&client, &session.session, None).await.unwrap();
    until(&mut client, &session, (Some(false), None, false)).await;
    client.prompt(&session, "d", &risky("d")).await.unwrap();
    client.question(&session).await;
    let ran = rig.ledger();
    let ran = ["a", "b", "c", "d"].map(|id| ran.get(id).copied().unwrap_or_default().0);
    assert_eq!(ran, [1, 1, 0, 0]);
}

/// Neither for a new privilege nor because one wants the user to look at something. But what it forbids
/// is no question.
#[tokio::test(flavor = "multi_thread")]
async fn extensions_dont_ask_either() {
    let (rig, mut client, talk) = extensions::start().await;
    allow(&client, &talk.session, Some(true)).await.unwrap();
    rig.file("hooks.ts", HOOKS);
    client
        .ask(&talk, &prompt("Watch me", &[publish("hooks.ts")]))
        .await;
    let run = |id: &str| call("run", json!({ "id": id }));
    let steps = [run("maybe"), run("no"), say("Done."), say("Really done.")];
    let turn = client.ask(&talk, &prompt("Do it", &steps)).await;
    assert!(is_complete(&turn), "{turn:?}");
    assert_eq!(rig.ledger().keys().collect::<Vec<_>>(), ["maybe"]);
    assert_eq!(count_questions(&client), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn it_counts_for_all_sessions_unless_one_says_something_else() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let (first, other) = (
        client.new_session(&rig).await,
        client.new_session(&rig).await,
    );
    for (talk, id) in [(&first, "a"), (&other, "b")] {
        client.prompt(talk, id, &risky(id)).await.unwrap();
        client.question(talk).await;
    }
    allow(&client, &other.session, Some(false)).await.unwrap();
    let refused = allow(&client, HOST, None).await.unwrap_err();
    assert!(refused.to_string().contains("either on or off"));

    allow(&client, HOST, Some(true)).await.unwrap();
    assert!(is_complete(&client.end_of(&first, "a").await));
    until(&mut client, &first, (Some(true), None, true)).await;
    until(&mut client, &other, (Some(true), Some(false), false)).await;
    // This one is new, and nobody has to say anything about it.
    let new = client.new_session(&rig).await;
    assert_eq!(text(&client.ask(&new, &risky("c")).await), "c is done.");
    client.question(&other).await;

    rig.kill_host();
    rig.start_host();
    assert_eq!(text(&client.ask(&new, &risky("d")).await), "d is done.");
    client.question(&other).await;
    allow(&client, &other.session, None).await.unwrap();
    assert!(is_complete(&client.end_of(&other, "b").await));

    allow(&client, HOST, Some(false)).await.unwrap();
    client.prompt(&new, "e", &risky("e")).await.unwrap();
    client.question(&new).await;
}

/// From another device, an answer can be on its way for long. If the user has said something else in the
/// meantime, nobody expects any more that it counts.
#[tokio::test(flavor = "multi_thread")]
async fn it_only_answers_a_question_that_is_still_open() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let session = client.new_session(&rig).await;
    client.prompt(&session, "a", &risky("a")).await.unwrap();
    let first = client.question(&session).await;
    client.answer(&session, &first, false, None).await.unwrap();
    let is_late = |done: Result<Value, Failure>| {
        let problem = done.unwrap_err().to_string();
        assert_eq!(problem, "This question isn't open any more.");
    };
    is_late(answer(&client, &session.session, Some(true), &first).await);
    let next = |it: &Follower| {
        let turn = it.chat(&session).active_turn.as_ref()?;
        let mut calls = calls(&turn.response_parts);
        let open = calls.find_map(|call| match call {
            ToolCallState::PendingConfirmation(open) => Some(open.tool_call_id.clone()),
            _ => None,
        })?;
        Some((turn.id.clone(), open))
    };
    let second = client.until("the next question", next).await;
    until(&mut client, &session, (Some(false), None, false)).await;

    // If everything is allowed in all other sessions, "like there" allows just as much.
    let (own, all) = (&session.session, HOST);
    allow(&client, own, Some(false)).await.unwrap();
    allow(&client, all, Some(true)).await.unwrap();
    is_late(answer(&client, own, None, &first).await);
    let nonsense = answer(&client, all, Some(true), &second).await;
    let nonsense = nonsense.unwrap_err().to_string();
    assert_eq!(nonsense, "A question belongs to a session.");
    until(&mut client, &session, (Some(true), Some(false), false)).await;
    assert_eq!(next(&client), Some(second.clone()));

    // It's a yes, also if the client didn't know yet what counts for all of them.
    answer(&client, own, Some(true), &second).await.unwrap();
    assert_eq!(text(&client.end_of(&session, "a").await), "a is done.");
    until(&mut client, &session, (Some(true), None, true)).await;
    allow(&client, own, Some(false)).await.unwrap();
    allow(&client, all, Some(false)).await.unwrap();
    client.prompt(&session, "b", &risky("b")).await.unwrap();
    let third = client.question(&session).await;
    answer(&client, own, None, &third).await.unwrap();
    assert_eq!(text(&client.end_of(&session, "b").await), "b is done.");
    until(&mut client, &session, (Some(false), Some(true), true)).await;
}

/// The connection broke before the answer came. So the client asks again, but by now, the user has
/// switched it off somewhere else.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_does_not_switch_it_on_again() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let session = client.new_session(&rig).await;
    let params = json!({ "channel": session.session, "on": true });
    let mut raw = Raw::connect(&rig).await;
    let hello = raw.hello(&[]).await;
    let first = raw.request(ALLOW_ALL, params.clone()).await;
    allow(&client, &session.session, Some(false)).await.unwrap();

    let mut back = Raw::connect(&rig).await;
    back.name.clone_from(&raw.name);
    let seen = hello["serverSeq"].as_u64().unwrap();
    back.come_back(seen, &[]).await;
    let again = back.request(ALLOW_ALL, params).await;
    assert_eq!(again, first, "the same request gets the same answer");
    let list = client.list().await;
    let meta = list[0].meta.as_ref().unwrap();
    assert_eq!(meta["sepulkit"]["allowsAll"], false);
}

/// As if the agent of this session did it.
pub fn as_agent(session: &str, command: &mut Command) -> Done {
    end(start(
        command.env(AGENT_MARK, "1").env(SESSION_MARK, session),
    ))
}

#[test]
fn it_can_be_said_in_a_terminal() {
    let rig = Rig::new();
    let answer = fine(&rig, &["new", "--id", "one", "--allow-all", &risky("a")]);
    assert_eq!(answer, "a is done.\n\n");
    let shown = json(&rig, &["show", "one"]);
    assert_eq!(shown["allowsAll"], true);
    assert!(fine(&rig, &["list"]).contains("allows everything"));
    let asks = |session: &str, id: &str| sepulkit(&rig, &["prompt", session, &risky(id)]).code == 3;
    fine(&rig, &["allow-all", "off", "one"]);
    assert!(asks("one", "b"));

    // It's also an answer to what's open.
    let done = talk(&rig, &["open", "one"], &["/yolo", "/wait"]);
    assert!(done.out.contains("b is done."), "{done:?}");
    for note in ["before a call in this session", "before a call any more"] {
        assert!(done.out.contains(note), "{done:?}");
    }
    fine(&rig, &["allow-all", "off", "one"]);
    let done = talk(&rig, &["--allow-all"], &[&one_line(&risky("c")), "/wait"]);
    assert!(done.out.contains("c is done."), "{done:?}");

    let all = fine(&rig, &["allow-all"]);
    assert!(all.starts_with("The agents ask you"), "{all}");
    let all = fine(&rig, &["allow-all", "on"]);
    assert!(all.starts_with("Nothing asks you"), "{all}");
    let two = new_session(&rig);
    assert!(!asks(&two, "d"));
    let list = json(&rig, &["list"]);
    let allowed = list.as_array().unwrap().iter();
    let allowed: Vec<_> = allowed.map(|it| it["allowsAll"].as_bool()).collect();
    assert_eq!(allowed, [Some(true); 2], "{list:#}");
    assert!(fine(&rig, &["status"]).contains("Nothing asks you before a call"));
    let reset = sepulkit(&rig, &["allow-all", "reset"]);
    assert!(reset.err.contains("`reset` is for a session"), "{reset:?}");
    let nonsense = sepulkit(&rig, &["--allow-all", "list"]);
    assert_eq!(nonsense.code, 2, "{nonsense:?}");
}

fn one_line(text: &str) -> String {
    text.lines().collect::<Vec<_>>().join("\\\n")
}

/// Whoever is only asked because of an agent would say yes to all that it does after that.
#[test]
fn no_agent_can_allow_everything() {
    let rig = Rig::new();
    let (own, other) = (new_session(&rig), new_session(&rig));
    fine(&rig, &["allow-all", "on", &other]);
    for arguments in [
        &["allow-all", "on"][..],
        &["allow-all", "on", &own],
        &["allow-all", "off", &other],
        &["allow-all", "reset", &other],
        &["--yolo", "open", &own],
        &["new", "--allow-all", "Go"],
        &["prompt", "--yolo", &own, "Go"],
    ] {
        // Whatever its own session may do.
        for session in [&own, &other] {
            let done = as_agent(session, &mut rig.sepulkit(arguments));
            assert_eq!(done.code, 1, "{arguments:?}: {done:?}");
            assert!(done.err.contains("An agent can't do this"), "{done:?}");
        }
    }
    let list = json(&rig, &["list"]);
    assert_eq!(list.as_array().unwrap().len(), 2, "{list:#}");
    let now = |session: &[&str]| json(&rig, &[&["allow-all"][..], session].concat());
    assert_eq!(now(&[])["allowsAll"], false);
    let session = |id: &str| fine(&rig, &["show", id, "--json"]).contains("\"allowsAll\": true");
    assert_eq!([session(&own), session(&other)], [false, true]);
}

#[test]
fn an_agent_that_another_one_starts_gets_the_same() {
    let rig = Rig::new();
    let (free, asks) = (new_session(&rig), new_session(&rig));
    fine(&rig, &["allow-all", "on", &free]);
    let new = |session: &str, id: &str| {
        let mut command = rig.sepulkit(&["new", "--id", id, &risky(id)]);
        as_agent(session, &mut command).code
    };
    assert_eq!([new(&free, "a"), new(&asks, "b")], [0, 3]);
    // Those that it starts do so, too.
    assert_eq!(new("a", "c"), 0);
    // If the user has said that this one has to ask, it doesn't get around that with another one.
    fine(&rig, &["allow-all", "off", &asks]);
    fine(&rig, &["allow-all", "on"]);
    assert_eq!([new(&asks, "d"), new(&free, "e")], [3, 0]);
    // Nobody here knows this one, for example because it works with another Sepulkit.
    assert_eq!(new("0199aaaa-0000-7000-8000-000000000000", "f"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_loses_its_rights_leaves_nothing_of_it() {
    let pair = Pair::new().await;
    let mut owner = pair.server.client().await;
    let laptop = pair.client().await;
    let (own, there) = (
        owner.new_session(&pair.server).await,
        owner.new_session(&pair.server).await,
    );
    allow(&laptop, HOST, Some(true)).await.unwrap();
    allow(&laptop, &there.session, Some(true)).await.unwrap();
    pair.server.hold("a");
    for (talk, id) in [(&own, "a"), (&there, "b")] {
        owner.prompt(talk, id, &risky(id)).await.unwrap();
    }
    assert!(is_complete(&owner.end_of(&there, "b").await));
    pair.server.command("a").await;

    let id = pair.laptop_id();
    let revoke = ["devices", "rights", id.as_str(), "view-only"];
    remote::fine(&mut pair.server.sepulkit(&revoke));
    // It only ran because of that device. The agent goes on, and asks the user from now on.
    owner.question(&own).await;
    for talk in [&own, &there] {
        until(&mut owner, talk, (Some(false), None, false)).await;
    }
    assert_eq!(pair.server.ledger()["a"], (1, 0));
    // Whoever only watches can't switch it on again.
    for channel in [HOST, &there.session] {
        allow(&laptop, channel, Some(true)).await.unwrap_err();
    }

    // Not even the next host knows it any more.
    pair.server.kill_host();
    pair.server.start_host();
    owner.prompt(&there, "c", &risky("c")).await.unwrap();
    owner.question(&there).await;
    let turns = &owner.chat(&there).turns;
    assert!(turns.iter().all(|turn| turn.state == TurnState::Complete));

    // The user's own word stays, whoever is lost.
    allow(&owner, &there.session, Some(true)).await.unwrap();
    assert!(is_complete(&owner.end_of(&there, "c").await));
    remote::fine(&mut pair.server.sepulkit(&["devices", "revoke", id.as_str()]));
    assert_eq!(text(&owner.ask(&there, &risky("d")).await), "d is done.");
}
