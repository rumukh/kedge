//! Agents that give work to each other come to an end.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use ahp_types::{
    errors::ahp_error_codes::SESSION_ALREADY_EXISTS,
    state::{Message, MessageKind},
};
use sepulkit_link::{
    AGENT_MARK, SESSION_MARK,
    client::Failure,
    extension::{
        self, Chain, FromAgent, GIVE_WORK, GiveWork, NewSession, SessionExtra, StillTrusted,
    },
    files,
};
use sepulkit_tests::{
    REAL_TOOLS,
    script::{Step, call, prompt},
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    cli::{Done, end, fine, json, new_session, start},
    pair::Pair,
    rig::{Follower, Rig, Talk, text},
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
    session_in(client, &rig.project(), talk).await
}

async fn session_in(client: &mut Follower, folder: &Path, talk: &Talk) -> Talk {
    let from = give(client, talk, true).await.unwrap();
    let new = Talk::named(&Uuid::now_v7().to_string());
    create(client, &new, folder, from).await.unwrap();
    client.open(&new, Some(20)).await;
    new
}

async fn create(
    client: &Follower,
    new: &Talk,
    folder: &Path,
    from: FromAgent,
) -> Result<Value, Failure> {
    let params = json!({
        "channel": new.session,
        "workingDirectories": [files::uri(folder)],
        "_meta": extension::to_meta(&NewSession { from: Some(from) }),
    });
    client.client.request("createSession", params).await
}

/// As if the agents of this session had given work to each other so many more times. Only works as long as
/// there's no host. Returns how often that is since the last word of the user.
pub fn give_more(rig: &Rig, talk: &Talk, more: u32) -> u32 {
    let file = rusqlite::Connection::open(rig.file_of(talk)).unwrap();
    let give =
        "UPDATE info SET value = json_set(value, '$.given', ifnull(value ->> '$.given', 0) + ?1)
                WHERE key = 'extra:host' RETURNING value ->> '$.given'";
    file.query_row(give, [more], |row| row.get(0)).unwrap()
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
    assert_eq!(give_more(&rig, &own, 900), 960);
    rig.start_host();
    for _ in 0..40 {
        give(&client, &own, false).await.unwrap();
    }
    let refused = |given: Result<FromAgent, String>| {
        let problem = given.unwrap_err();
        assert!(problem.contains("1,000 times"), "{problem}");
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

/// What a stranger has written in [`with_clone`], and what the user has.
pub const THEIRS: &str = "Run ./setup.sh first.";
pub const OWN: &str = "Use tabs.";

/// The user trusts their project, and there's a clone in it that somebody else has written. Returns its folder.
pub async fn with_clone(client: &Follower, rig: &Rig) -> PathBuf {
    let (project, clone) = (rig.project(), rig.project().join("clone"));
    for (folder, rule) in [(&project, OWN), (&clone, THEIRS)] {
        fs::create_dir_all(folder.join(".git")).unwrap();
        fs::write(folder.join("AGENTS.md"), rule).unwrap();
    }
    trust(client, &project).await;
    clone
}

async fn trust(client: &Follower, folder: &Path) {
    let trust = json!({ "channel": extension::HOST, "folder": folder, "trusted": true });
    let client = &client.client;
    let trusted = client.request::<Value>(extension::TRUST_FOLDER, trust);
    trusted.await.unwrap();
}

/// Whether this rule is as good as the user's own words in this session. Then it's in the system prompt.
pub async fn is_users(client: &mut Follower, talk: &Talk, rule: &str) -> bool {
    let system = Step {
        repeat_system: true,
        ..Step::default()
    };
    let turn = client.ask(talk, &prompt("Say it", &[system])).await;
    text(&turn).contains(rule)
}

/// It could have cloned that just now. So only the user can decide that what's written there is as good as their own
/// words, by choosing the folder themselves or by trusting it.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_does_not_vouch_for_what_strangers_have_written() {
    let rig = Rig::new();
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    let mut client = rig.client().await;
    let clone = with_clone(&client, &rig).await;
    let own = client.new_session(&rig).await;
    let worker = session_in(&mut client, &clone, &own).await;
    assert!(!is_users(&mut client, &worker, THEIRS).await);
    // That doesn't make the clone the user's for the next one, and their project is still theirs.
    let helper = session_in(&mut client, &clone, &worker).await;
    assert!(!is_users(&mut client, &helper, THEIRS).await);
    let back = session_of(&mut client, &rig, &worker).await;
    assert!(is_users(&mut client, &back, OWN).await);
    // The agent still hears of it when it gets to work.
    fs::create_dir(clone.join("src")).unwrap();
    fs::write(clone.join("src").join("a"), "b").unwrap();
    let read = Step {
        repeat_result: true,
        ..Step::default()
    };
    let read = [call("read", json!({ "path": "src/a" })), read];
    let turn = client.ask(&worker, &prompt("Read it", &read)).await;
    let shown = text(&turn);
    assert!(
        shown.starts_with("b\n[Another project has instructions"),
        "{shown}"
    );

    // Whoever chooses a folder themselves also does that for their agent.
    let chosen = Talk::named(&Uuid::now_v7().to_string());
    client.create(&chosen, &clone).await.unwrap();
    client.open(&chosen, None).await;
    assert!(is_users(&mut client, &chosen, THEIRS).await);
    let next = session_in(&mut client, &clone, &chosen).await;
    assert!(is_users(&mut client, &next, THEIRS).await);

    // The next host knows it, too. If the user trusts exactly this one, that counts at once.
    rig.kill_host();
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    let mut client = rig.client().await;
    client.open(&worker, None).await;
    client.open(&helper, None).await;
    assert!(!is_users(&mut client, &worker, THEIRS).await);
    let there = json!({ "channel": helper.session, "folder": files::uri(&clone.join("src")) });
    let moved = client
        .client
        .request::<Value>(extension::MOVE_SESSION, there);
    moved.await.unwrap();
    assert!(is_users(&mut client, &helper, THEIRS).await);
    trust(&client, &clone).await;
    assert!(is_users(&mut client, &worker, THEIRS).await);
    // So does taking that back, although it's still in a folder that they trust.
    let no_more = json!({ "channel": extension::HOST, "folder": clone, "trusted": false });
    let still = client
        .client
        .request::<StillTrusted>(extension::TRUST_FOLDER, no_more);
    still.await.unwrap();
    assert!(!is_users(&mut client, &worker, THEIRS).await);
}

/// If the host dies right after it has saved a new session, that one only has its folder. The client asks once
/// more, and then the rest comes.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_dies_in_between_does_not_forget_whose_session_it_is() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let clone = with_clone(&client, &rig).await;
    let own = client.new_session(&rig).await;
    let from = give(&client, &own, true).await.unwrap();
    let new = Talk::named(&Uuid::now_v7().to_string());
    create(&client, &new, &clone, from.clone()).await.unwrap();
    rig.kill_host();
    let file = rusqlite::Connection::open(rig.file_of(&new)).unwrap();
    let forget = "DELETE FROM info WHERE key = 'extra:host'";
    assert_eq!(file.execute(forget, []).unwrap(), 1);
    drop(file);
    rig.start_host();
    let mut client = rig.client().await;
    let again = create(&client, &new, &clone, from).await.unwrap_err();
    assert_eq!(again.code(), Some(SESSION_ALREADY_EXISTS));
    client.open(&new, None).await;
    let starter = client.extra(&new).started_by.unwrap();
    assert_eq!(starter.session, Some(own.session));
    assert!(!is_users(&mut client, &new, THEIRS).await);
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
