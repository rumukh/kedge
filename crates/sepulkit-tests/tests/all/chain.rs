//! Agents that give work to each other come to an end.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use ahp_types::{
    errors::ahp_error_codes::SESSION_ALREADY_EXISTS,
    state::{Message, MessageKind, PendingMessageKind},
};
use sepulkit_link::{
    AGENT_MARK, SESSION_MARK,
    client::Failure,
    extension::{
        self, Chain, FromAgent, GIVE_WORK, GiveWork, NewSession, SessionExtra, StillTrusted,
        Together,
    },
    files,
};
use sepulkit_tests::{
    LINGER, REAL_TOOLS,
    script::{SHORT_CACHE, Step, call, prompt, say},
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    cli::{Done, end, fine, json, new_session, sepulkit, start},
    pair::Pair,
    rig::{Follower, Rig, Talk, eventually, text},
    sessions::refreshed,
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

/// In the list, it's below the one that has started it, and both can go at once.
#[test]
fn what_an_agent_has_started_goes_with_its_session() {
    let rig = Rig::new();
    let own = new_session(&rig);
    fine(&rig, &["rename", &own, "Make", "imports", "faster"]);
    let checker = started_by(&rig, &own);
    let last = started_by(&rig, &checker);
    let other = new_session(&rig);
    fine(&rig, &["prompt", &other, "Write a poem"]);
    let listed = |arguments: &[&str]| -> Vec<String> {
        let list = fine(&rig, &[&["list"], arguments].concat());
        list.lines().map(|line| line[33..].to_owned()).collect()
    };
    let titles = |arguments: &[&str]| -> Vec<String> {
        let title = |line: String| line.split("  (").next().unwrap().to_owned();
        listed(arguments).into_iter().map(title).collect()
    };
    let (top, below) = ("Make imports faster", ["  Check this", "    Check this"]);
    let all = ["Write a poem", top, below[0], below[1]];
    assert_eq!(titles(&[]), all);
    // These are the latest ones, whoever has started them.
    let latest = listed(&["-n", "2"]);
    assert!(latest[1].starts_with("Check this  ("), "{latest:?}");
    assert!(
        latest[1].ends_with(", started by \"Check this\")"),
        "{latest:?}"
    );

    // It stays above what isn't archived.
    fine(&rig, &["archive", &own]);
    assert_eq!(titles(&[]), all);
    assert!(listed(&[])[1].ends_with(", archived)"));
    fine(&rig, &["archive", "--recursive", &own]);
    assert_eq!(titles(&[]), all[..1]);
    fine(&rig, &["unarchive", "--recursive", &own]);
    assert_eq!(titles(&[]), all);

    // Nobody has named all of them, so they say yes to that. It's still one if they name it in several ways.
    let unsure = sepulkit(&rig, &["delete", "--recursive", &own, top, &own]);
    assert_eq!(unsure.code, 1);
    for part in [
        top,
        below[1],
        "This deletes all 3 for good.",
        "Nothing has changed.",
    ] {
        assert!(unsure.err.contains(part), "{unsure:?}");
    }
    assert_eq!(titles(&[]), all);
    let deleted = sepulkit(&rig, &["delete", &checker]);
    let end = &last[last.len() - 8..];
    let note = format!("! 1 session below that is still there: {end}\n");
    assert_eq!((deleted.code, deleted.err), (0, note));
    let list = listed(&[]);
    let gone = ", started by \"Check this\", which was deleted)";
    assert!(list[1].ends_with(gone) && list.len() == 3, "{list:?}");
    started_by(&rig, &own);
    fine(&rig, &["delete", "--recursive", "--yes", &own]);
    assert_eq!(titles(&[]), ["Write a poem", "Check this"]);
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

/// Nobody comes back to what another agent has started. So its server only keeps it for a short time, which costs
/// less. But a reply can take longer than that.
#[tokio::test(flavor = "multi_thread")]
async fn what_an_agent_has_started_is_only_kept_while_it_works() {
    let rig = Rig::new();
    rig.set(&json!({ "keep_cache": true }));
    fs::write(rig.place.folder.join(SHORT_CACHE), "").unwrap();
    rig.start_host();
    let own = new_session(&rig);
    let long = |title, step: Step| {
        let tokens = 60_000;
        prompt(title, &[Step { tokens, ..step }])
    };
    fine(&rig, &["prompt", &own, &prompt("Mine", &[say("Yes.")])]);
    rig.hold("thought");
    let thinks = Step {
        held: Some("thought".into()),
        ..say("It's fine.")
    };
    let mut new = rig.sepulkit(&["new", "--id", "helper", &long("Helper", thinks)]);
    let new = start(new.env(AGENT_MARK, "1").env(SESSION_MARK, &own));
    let is_kept = async || (refreshed(&rig) == ["Helper"]).then_some(());
    eventually("the same request once more", is_kept).await;
    rig.release("thought");
    assert_eq!(end(new).out, "It's fine.\n\n");

    // Afterwards, nobody keeps it, also if the user goes on there. Theirs would be sent again at once.
    fine(&rig, &["prompt", "helper", &long("Later", say("Yes."))]);
    let requests = rig.requests().into_iter();
    let requests: Vec<_> = requests.map(|it| (it.title, it.short_cache)).collect();
    let expected = [
        ("Mine", false),
        ("Helper", true),
        ("Helper", true),
        ("Later", true),
    ];
    assert_eq!(
        requests,
        expected.map(|(title, is_short)| (title.to_owned(), is_short))
    );
    // It's a part of what the turn has cost.
    let mut client = rig.client().await;
    let helper = Talk::named("helper");
    client.open(&helper, None).await;
    let extra = client.extra(&helper);
    assert_eq!(extra.cost.unwrap().nanos, 60_000_000);
    assert_eq!(extra.cost_of_keeping, None);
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
        is_elsewhere: false,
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
        level: 2,
        ..Chain::default()
    };
    assert_eq!(given.chain, nobody);
}

/// Something that costs this much.
fn costs(credits: u64) -> String {
    let step = Step {
        credits,
        ..say("Done.")
    };
    prompt("Do it", &[step])
}

/// Waits until this session says that so many credits were used for it, and by how many others.
async fn until_used(client: &mut Follower, talk: &Talk, credits: u64, others: usize) -> Together {
    let used = |it: &Follower| {
        let together = it.extra(talk).together?;
        let nanos = credits * 1_000_000_000;
        ((together.cost.nanos, together.others) == (nanos, others)).then_some(together)
    };
    let what = format!("{credits} credits with {others} others");
    client.until(&what, used).await
}

/// Most of it is in the sessions of others, and nobody looks into all of those.
#[tokio::test(flavor = "multi_thread")]
async fn the_session_of_the_user_says_what_all_have_used_for_it() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let (own, old) = (
        client.new_session(&rig).await,
        client.new_session(&rig).await,
    );
    client.ask(&old, &costs(30)).await;
    client.ask(&own, &costs(2)).await;
    assert_eq!(client.extra(&own).together, None, "there's nobody else");

    // Its agent lets others work for it, and those do the same.
    let new = |by: &str, credits| started(&agent(&rig, by, &["new", "--json", &costs(credits)]));
    let worker = new(own.name(), 5);
    let together = until_used(&mut client, &own, 7, 1).await;
    assert!(!together.is_more, "{together:?}");
    let helper = new(&worker, 1);
    until_used(&mut client, &own, 8, 2).await;
    // Also where the user has had the last word about something else, and whoever that one lets work for it.
    let give = |by: &str, to: &str, credits| {
        let given = agent(&rig, by, &["prompt", to, &costs(credits)]);
        assert_eq!(given.code, 0, "{given:?}");
    };
    give(own.name(), old.name(), 4);
    until_used(&mut client, &own, 12, 3).await;
    new(old.name(), 1);
    until_used(&mut client, &own, 13, 4).await;
    // An answer isn't work of the one that gives it.
    give(&helper, own.name(), 3);
    until_used(&mut client, &own, 16, 4).await;

    // What the user wants there themselves isn't for this one, also if it follows at once.
    let held = Step {
        credits: 2,
        held: Some("work".into()),
        ..say("Done.")
    };
    rig.hold("work");
    let mut given = rig.sepulkit(&["prompt", old.name(), &prompt("Do it", &[held])]);
    let given = start(given.env(AGENT_MARK, "1").env(SESSION_MARK, own.name()));
    let is_at_work = |it: &Follower| it.chat(&old).active_turn.as_ref().map(drop);
    client.until("its work", is_at_work).await;
    client.prompt(&old, "theirs", &costs(50)).await.unwrap();
    rig.release("work");
    assert_eq!(end(given).code, 0);
    client.end_of(&old, "theirs").await;
    until_used(&mut client, &own, 18, 4).await;
    assert_eq!(client.extra(&old).together, None, "nobody works for that");

    // It doesn't have to be open for that, and the next host knows it, too.
    drop(client);
    rig.kill_host();
    rig.start_host_with(&[(LINGER, "100")]);
    // If `sepulkit` came too early, it would start another host.
    let mut client = rig.client().await;
    give(own.name(), &worker, 1);
    client.open(&own, None).await;
    until_used(&mut client, &own, 19, 4).await;

    // With the next word of the user, it begins anew.
    client.ask(&own, &costs(6)).await;
    assert_eq!(client.extra(&own).together, None);
    give(own.name(), &worker, 1);
    until_used(&mut client, &own, 7, 1).await;

    // If an earlier version was at work in the meantime, nobody knows all of it. So it says nothing.
    rig.kill_host();
    let file = rusqlite::Connection::open(rig.file_of(&own)).unwrap();
    let forget = "UPDATE info SET value = json_remove(value, '$.used') WHERE key = 'extra:host'";
    assert_eq!(file.execute(forget, []).unwrap(), 1);
    drop(file);
    rig.start_host();
    let mut client = rig.client().await;
    client.open(&own, None).await;
    let worker_talk = Talk::named(&worker);
    client.open(&worker_talk, None).await;
    let spent = |it: &Follower| it.extra(&worker_talk).cost.unwrap().nanos;
    let before = spent(&client);
    give(own.name(), &worker, 1);
    // When it says that, the other one has heard of it.
    let has_more = |it: &Follower| (spent(it) > before).then_some(());
    client.until("what it has cost", has_more).await;
    assert_eq!(client.extra(&own).together, None);
    client.ask(&own, &costs(1)).await;
    give(own.name(), &worker, 1);
    until_used(&mut client, &own, 2, 1).await;
}

/// Two can want something from the same session, and both can have something in its background.
#[tokio::test(flavor = "multi_thread")]
async fn each_turn_counts_for_whoever_has_asked_for_it() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let own = client.new_session(&rig).await;
    let both = client.new_session(&rig).await;
    client.ask(&own, &costs(2)).await;
    // The model goes on with the last script when something has ended.
    let builds = |name: &str, all: &[u64]| {
        rig.hold(name);
        let mut steps: Vec<_> = all.iter().map(|_| say("Done.")).collect();
        steps[0] = call("run", json!({ "id": name, "background": "task" }));
        for (step, credits) in steps.iter_mut().zip(all) {
            step.credits = *credits;
        }
        prompt("Build it", &steps)
    };
    let as_agent = |by: &Talk, arguments: &[&str]| {
        let mut command = rig.sepulkit(arguments);
        start(command.env(AGENT_MARK, "1").env(SESSION_MARK, by.name()))
    };

    // The user has something built there, and another agent checks it.
    client.ask(&both, &builds("theirs", &[5, 1])).await;
    started(&end(as_agent(&both, &["new", "--json", &costs(1)])));
    until_used(&mut client, &both, 7, 1).await;
    // Then an agent comes from elsewhere, with a build of its own.
    let given = builds("agents", &[3, 1, 10, 100]);
    let given = as_agent(&own, &["prompt", both.name(), &given]);
    until_used(&mut client, &own, 6, 1).await;
    // What has ended in the background still belongs to whoever has wanted it.
    for (name, turns) in [("theirs", 3), ("agents", 4)] {
        rig.release(name);
        let is_over = |it: &Follower| (it.chat(&both).turns.len() == turns).then_some(());
        client.until(&format!("the end of {name}"), is_over).await;
    }
    assert_eq!(end(given).code, 0);
    until_used(&mut client, &own, 106, 1).await;
    until_used(&mut client, &both, 17, 1).await;

    // Whoever steers it only adds something to that.
    let work = Step {
        credits: 2,
        ..call("run", json!({ "id": "work" }))
    };
    rig.hold("work");
    let given = as_agent(&own, &["prompt", both.name(), &prompt("Do it", &[work])]);
    rig.command("work").await;
    let steer = PendingMessageKind::Steering;
    let steered = client.pending(&both, steer, "steer", &costs(4)).await;
    steered.unwrap();
    rig.release("work");
    assert_eq!(end(given).code, 0);
    until_used(&mut client, &own, 112, 1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn it_says_that_it_doesnt_know_what_others_use_on_another_device() {
    let pair = Pair::new().await;
    let own = Talk::named(&new_session(&pair.laptop));
    let mut laptop = pair.laptop.client().await;
    laptop.open(&own, None).await;
    laptop.ask(&own, &costs(2)).await;
    let folder = pair.server.project();
    let folder = folder.to_str().unwrap();
    let new = ["new", "--json", "--folder", folder, &costs(5)];
    started(&run(own.name(), &mut pair.sepulkit(&new)));
    let together = until_used(&mut laptop, &own, 2, 0).await;
    assert!(together.is_more, "{together:?}");
    // The agent was done, so that one is, too.
    laptop.ask(&own, &costs(1)).await;
    let used = |it: &Follower| {
        let extra = it.extra(&own);
        (extra.cost?.nanos == 3_000_000_000).then_some(extra.together)
    };
    assert_eq!(laptop.until("what it has cost", used).await, None);

    // While the agent is at work, it could still wait for that one, whatever the user says.
    let held = Step {
        credits: 3,
        held: Some("work".into()),
        ..say("Done.")
    };
    pair.laptop.hold("work");
    let work = prompt("Do it", &[held]);
    laptop.prompt(&own, "work", &work).await.unwrap();
    let is_at_work = |it: &Follower| it.chat(&own).active_turn.as_ref().map(drop);
    laptop.until("its work", is_at_work).await;
    started(&run(own.name(), &mut pair.sepulkit(&new)));
    laptop.prompt(&own, "more", &costs(1)).await.unwrap();
    pair.laptop.release("work");
    let together = until_used(&mut laptop, &own, 4, 0).await;
    assert!(together.is_more, "{together:?}");
}
