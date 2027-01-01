//! `sepulkit automation`, used the way people and scripts use it. What the host makes of it is in
//! `automations.rs`.

use ahp_types::state::AutomationEntry;
use sepulkit_link::automations::{DefinitionExtra, EntryExtra};
use sepulkit_tests::script::{call, prompt, say};
use serde_json::json;

use crate::{
    automations::block_saving,
    cli::{self, end, fine, new_session, sepulkit, start},
    pair::Pair,
    raw::Raw,
    rig::{Follower, Rig, Talk, text, turn_started},
};

const NEWS: &str = if cfg!(windows) {
    "Get-Content news.txt"
} else {
    "cat news.txt"
};

fn automation(rig: &Rig, arguments: &[&str]) -> String {
    fine(rig, &[&["automation"], arguments].concat())
}

/// What the user hears if it doesn't work.
fn refused(rig: &Rig, arguments: &[&str]) -> String {
    let done = sepulkit(rig, &[&["automation"], arguments].concat());
    assert_eq!(done.code, 1, "{arguments:?}: {done:?}");
    done.err
}

fn all(rig: &Rig) -> Vec<AutomationEntry> {
    serde_json::from_value(cli::json(rig, &["automation"])).unwrap()
}

#[test]
fn the_user_can_do_everything_with_automations() {
    let rig = Rig::with_host();
    let none = automation(&rig, &[]);
    assert!(none.starts_with("There are no automations yet."), "{none}");

    let hello = prompt("Look at the issues", &[say("**Two** new issues.")]);
    let add = |name: &str, when: &str| {
        let arguments = ["add", name, "--when", when, &hello];
        sepulkit(&rig, &[&["automation"], &arguments[..]].concat())
    };
    let added = add("New issues", "every weekday at 9");
    assert_eq!(added.code, 0, "{added:?}");
    let first = added.out.lines().next().unwrap();
    assert_eq!(first, "New issues: every weekday at 9:00");
    assert!(added.out.contains("\n  Next: "), "{added:?}");
    let again = add("new issues", "every hour").err;
    assert!(
        again.contains("There's an automation \"new issues\" already"),
        "{again}"
    );
    let when = add("Other", "now and then").err;
    assert!(when.contains("now and then"), "{when}");

    // It says what the agent has said, like every other prompt.
    assert_eq!(
        automation(&rig, &["run", "issues"]),
        "**Two** new issues.\n\n"
    );
    let shown = automation(&rig, &[]);
    let expected = "\n  Last run: now, \"Two new issues.\", 0.02 credits\n";
    assert!(shown.contains(expected), "{shown}");
    assert_eq!(automation(&rig, &["list"]), shown);
    let shown = automation(&rig, &["show", "New issues"]);
    for expected in [
        "  A new session each time, in ",
        "  It has cost 0.02 credits today and 0.02 credits in the last 30 days, at most 200 credits a day",
        "  Set up by you\n",
        "Prompt:\n  Look at the issues\n",
    ] {
        assert!(shown.contains(expected), "{expected}: {shown}");
    }
    // Its session is there for whoever wants to go on with it.
    let session = cli::json(&rig, &["automation", "run", "issues", "--no-wait"]);
    let session = session["primarySession"].as_str().unwrap().to_owned();
    fine(
        &rig,
        &["wait", session.strip_prefix("ahp-session:/").unwrap()],
    );

    let changed = automation(
        &rig,
        &[
            "change",
            "issues",
            "--name",
            "News",
            "--when",
            "every day at 8",
            "--limit",
            "none",
        ],
    );
    assert!(
        changed.starts_with("News: every day at 8:00\n"),
        "{changed}"
    );
    let limit = |rig: &Rig| DefinitionExtra::of(&all(rig)[0].definition).limit;
    assert_eq!(limit(&rig), None);
    automation(&rig, &["change", "News", "--limit", "5"]);
    assert_eq!(limit(&rig), Some(5));
    let nothing = refused(&rig, &["change", "News"]);
    assert!(
        nothing.contains("Say what should be different"),
        "{nothing}"
    );
    let same = refused(&rig, &["change", "News", "--when", "every day at 8"]);
    assert!(
        same.contains("It already runs every day at 8:00."),
        "{same}"
    );
    let much = refused(&rig, &["change", "News", "--limit", "much"]);
    assert!(much.contains("\"much\" isn't a limit"), "{much}");

    let paused = automation(&rig, &["pause", "News"]);
    assert!(paused.contains("\n  Paused.\n"), "{paused}");
    let same = refused(&rig, &["change", "News", "--when", "every day at 8"]);
    let expected = "It's for every day at 8:00 already, but it's paused. `sepulkit automation \
                    resume` lets it go on.";
    assert!(same.contains(expected), "{same}");
    // Another name doesn't switch it on again.
    for (old, new) in [("News", "The news"), ("The news", "News")] {
        let renamed = automation(&rig, &["change", old, "--name", new]);
        assert!(renamed.starts_with(new), "{renamed}");
        assert!(renamed.contains("\n  Paused.\n"), "{renamed}");
    }
    let resumed = automation(&rig, &["resume", "News"]);
    assert!(resumed.contains("\n  Next: "), "{resumed}");
    assert_eq!(automation(&rig, &["remove", "news"]), "Removed: News\n");
    let gone = refused(&rig, &["remove", "news"]);
    let expected = "sepulkit: There's no automation \"news\". `sepulkit automation` shows all.\n";
    assert_eq!(gone, expected);
    assert_eq!(all(&rig), []);
}

#[test]
fn an_automation_says_what_its_command_has_found() {
    let rig = Rig::with_host();
    rig.file("news.txt", "");
    let add = |name: &str, more: &[&str]| {
        let arguments = [
            "add",
            name,
            "--when",
            "every hour",
            "--if",
            NEWS,
            "What's new?",
        ];
        automation(&rig, &[&arguments, more].concat())
    };
    let nothing = add("Nothing", &[]);
    let expected = "Its command has printed nothing. As soon as it does, the agent starts.";
    assert!(nothing.contains(expected), "{nothing}");
    rig.file("news.txt", "#1\n#2\n");
    let known = add("Known", &[]);
    let expected = format!("\n  Looks first: {NEWS}\n");
    assert!(known.contains(&expected), "{known}");
    let expected = "Its command has printed 2 lines now. With another one, the agent starts.";
    assert!(known.contains(expected), "{known}");
    let once = add("Once", &["--once"]);
    let expected = "Its command has printed something already, so the agent starts now.";
    assert!(once.contains(expected), "{once}");

    let broken = refused(&rig, &["change", "Known", "--if", "exit 3"]);
    assert!(broken.contains("Your change isn't saved"), "{broken}");
    let changed = automation(&rig, &["change", "Known", "--if", ""]);
    assert!(!changed.contains("Looks first"), "{changed}");

    // Whoever only says how often it should look still waits for the same.
    rig.file("news.txt", "");
    add("Build", &["--once"]);
    let changed = automation(&rig, &["change", "Build", "--when", "every 10 minutes"]);
    let expected = "Build: every 10 minutes, until it has run once\n";
    assert!(changed.starts_with(expected), "{changed}");
    // What it may cost in a day says nothing about a single run.
    let shown = automation(&rig, &["show", "Build"]);
    let expected = "\n  It has cost nothing today and nothing in the last 30 days\n";
    assert!(shown.contains(expected), "{shown}");
}

/// Its command can look for two minutes, and in the meantime, somebody removes it.
#[test]
fn nobody_waits_for_a_run_that_is_gone() {
    let rig = Rig::with_host();
    rig.file("go", "");
    let look = match cfg!(windows) {
        true => "while (!(Test-Path go)) { Start-Sleep -Milliseconds 50 }",
        false => "while ! [ -e go ]; do sleep 0.05; done",
    };
    automation(
        &rig,
        &["add", "Slow", "--when", "every hour", "--if", look, "Look"],
    );
    std::fs::remove_file(rig.project().join("go")).unwrap();
    let running = start(&mut rig.sepulkit(&["automation", "run", "Slow"]));
    crate::rig::wait_until("the run", || !all(&rig)[0].runs.is_empty());
    automation(&rig, &["remove", "Slow"]);
    let done = end(running);
    assert_eq!(done.code, 1, "{done:?}");
    assert!(done.err.contains("isn't there any more"), "{done:?}");
    rig.file("go", "");
}

/// It can go on in a session that knows everything about it. An agent means its own, unless it says
/// something else or it repeats.
#[test]
fn an_automation_can_go_on_in_a_session() {
    let rig = Rig::with_host();
    let session = new_session(&rig);
    let add = ["add", "Later", "--when", "tomorrow at 18:00", "Go on"];
    let here = refused(&rig, &[&add[..], &["--here"]].concat());
    assert!(here.contains("Only an agent has a session here"), "{here}");
    let model = [&add[..], &["--session", &session, "--model", "small"]].concat();
    let model = refused(&rig, &model);
    assert!(model.contains("its own model counts"), "{model}");

    let agent = |name: &str, when: &str, more: &[&str]| {
        let add = ["automation", "add", name, "--when", when, "Go on"];
        let mut agent = rig.sepulkit(&[&add[..], more].concat());
        agent
            .env("SEPULKIT_AGENT", "1")
            .env("SEPULKIT_SESSION", &session);
        let done = end(start(&mut agent));
        assert_eq!(done.code, 0, "{done:?}");
        done.out
    };
    for (name, when, more, expected) in [
        (
            "Later",
            "tomorrow at 18:00",
            &[][..],
            "Goes on in this session",
        ),
        (
            "Daily",
            "every day at 9:00",
            &["--here"],
            "Goes on in this session",
        ),
        (
            "News",
            "every day at 9:00",
            &[],
            "A new session each time, in ",
        ),
        (
            "Review",
            "in 2 hours",
            &["--folder", "."],
            "A new session, in ",
        ),
    ] {
        let said = agent(name, when, more);
        assert!(said.contains(&format!("\n  {expected}")), "{name}: {said}");
        let entries = all(&rig);
        let entry = entries.iter().find(|it| it.definition.title == name);
        let entry = entry.unwrap();
        let uri = Some(format!("ahp-session:/{session}"));
        let is_here = expected.starts_with("Goes on");
        let place = DefinitionExtra::of(&entry.definition).session;
        assert_eq!(place, uri.clone().filter(|_| is_here), "{name}");
        assert_eq!(EntryExtra::of(entry).set_up_in, uri, "{name}");
    }
    let shown = automation(&rig, &["show", "Later"]);
    let short = &session[session.len() - 8..];
    for expected in [
        "Later: tomorrow at 18:00\n",
        &format!("  Goes on in the session {short}\n"),
        &format!("  Set up by the agent of the session {short}\n"),
    ] {
        assert!(shown.contains(expected), "{expected}: {shown}");
    }

    // If each run gets a session of its own, there's a choice.
    automation(
        &rig,
        &["change", "Later", "--folder", ".", "--model", "large:high"],
    );
    let shown = automation(&rig, &["show", "Later"]);
    assert!(shown.contains(", with scripted-large\n"), "{shown}");
}

/// The user deletes a session, and maybe doesn't think of what goes on in there. So they hear of it at once, and how it
/// can go on.
#[test]
fn whoever_deletes_a_session_hears_what_went_on_in_there() {
    let rig = Rig::with_host();
    let (session, other) = (new_session(&rig), new_session(&rig));
    for (name, when) in [("Daily", "every day at 9:00"), ("Anna", "tomorrow at 9:00")] {
        automation(
            &rig,
            &["add", name, "--when", when, "--session", &session, "Hi"],
        );
    }
    assert_eq!(sepulkit(&rig, &["delete", &other]).err, "");
    let deleted = sepulkit(&rig, &["delete", &session]);
    assert_eq!((deleted.code, &*deleted.out), (0, ""), "{deleted:?}");
    for name in ["Daily", "Anna"] {
        let expected = format!(
            "! The automation \"{name}\" went on in there. `sepulkit automation show \"{name}\"` says how it can \
             still do so.\n"
        );
        assert!(deleted.err.contains(&expected), "{deleted:?}");
    }

    let folder = sepulkit_link::files::real_path(&rig.project()).unwrap();
    let way_out = |name: &str| {
        let folder = folder.display();
        format!("`sepulkit automation change \"{name}\" --folder \"{folder}\"` lets it go on in ")
    };
    crate::rig::wait_until("the end of its place", || {
        let shown = automation(&rig, &["show", "Daily"]);
        let expected = format!(
            "\n  ! It has stopped. Its session was deleted.\n    {}new sessions.\n",
            way_out("Daily")
        );
        shown.contains(&expected) && !shown.contains("Goes on in the session")
    });
    // This one is still on, but it can only fail when it's due.
    let shown = automation(&rig, &["show", "Anna"]);
    let expected = format!(
        "\n  ! Its session was deleted. {}a new session.\n",
        way_out("Anna")
    );
    assert!(
        shown.contains("\n  Next: tomorrow at 9:00.\n") && shown.contains(&expected),
        "{shown}"
    );
    // Then the user still hears why, whatever else they change about it.
    let later = automation(&rig, &["change", "Anna", "--when", "tomorrow at 10:00"]);
    assert!(later.contains("\n  Next: tomorrow at 10:00.\n"), "{later}");
    for what in ["run", "resume"] {
        let refused = refused(&rig, &[what, "Daily"]);
        assert!(refused.contains(&way_out("Daily")), "{refused}");
    }
    let changed = automation(
        &rig,
        &["change", "Daily", "--folder", folder.to_str().unwrap()],
    );
    assert!(
        changed.contains("\n  Next: ") && !changed.contains('!'),
        "{changed}"
    );
}

/// The run isn't over when its agent only waits for something.
#[test]
fn whoever_waits_for_a_run_sees_all_of_it() {
    let rig = Rig::with_host();
    rig.hold("tests");
    let steps = [
        call("run", json!({ "id": "tests", "background": "task" })),
        say("I'm testing."),
        say("All are green."),
    ];
    let tests = prompt("Test it", &steps);
    automation(&rig, &["add", "Tests", "--when", "every hour", &tests]);
    let running = start(&mut rig.sepulkit(&["automation", "run", "Tests"]));
    crate::rig::wait_until("the end of the first turn", || {
        let expected = "\n  Its agent waits for a command in the background, and goes on by itself when that \
                        has ended.";
        automation(&rig, &[]).contains(expected)
    });
    rig.release("tests");
    let done = end(running);
    let expected = (0, "I'm testing.\n\nAll are green.\n\n");
    assert_eq!((done.code, &*done.out), expected, "{done:?}");
}

/// The host only tells everybody that a run is over when it has saved that. Until then, another one couldn't begin.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_waits_for_a_run_can_start_the_next_one() {
    let rig = Rig::with_host();
    rig.hold("work");
    let steps = [call("run", json!({ "id": "work" })), say("Done.")];
    let work = prompt("Work", &steps);
    automation(&rig, &["add", "Work", "--when", "every hour", &work]);
    let running = start(&mut rig.sepulkit(&["automation", "run", "Work"]));
    rig.command("work").await;
    let in_the_way = block_saving(&rig).await;
    rig.release("work");
    let session = all(&rig)[0].runs[0].primary_session.clone().unwrap();
    let session = session.strip_prefix("ahp-session:/").unwrap();
    fine(&rig, &["wait", session]);
    let at_work = automation(&rig, &[]);
    assert!(at_work.contains("It's at work"), "{at_work}");
    std::fs::remove_dir(in_the_way).unwrap();
    let done = end(running);
    assert_eq!((done.code, &*done.out), (0, "Done.\n\n"), "{done:?}");
    assert_eq!(automation(&rig, &["run", "Work"]), "Done.\n\n");
}

/// An agent tries out what it has set up for later. That goes on in its own session, and there, its own
/// turn has to end first.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_does_not_wait_for_itself() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    rig.hold("build");
    let build = call("run", json!({ "id": "build" }));
    let build = prompt("Build", &[build, say("Built.")]);
    client.prompt(&talk, "build", &build).await.unwrap();
    rig.command("build").await;
    let agent = |arguments: &[&str]| {
        let mut agent = rig.sepulkit(&[&["automation"], arguments].concat());
        agent
            .env("SEPULKIT_AGENT", "1")
            .env("SEPULKIT_SESSION", talk.name());
        let done = end(start(&mut agent));
        assert_eq!(done.code, 0, "{done:?}");
        done.out
    };
    let merge = prompt("Merge it", &[say("Merged.")]);
    agent(&["add", "Merge", "--when", "tomorrow at 18:00", &merge]);
    let said = agent(&["run", "Merge"]);
    assert!(said.contains("If that's you, end your turn."), "{said}");
    let shown = automation(&rig, &[]);
    let expected =
        "\n  It comes next in its session, after what the agent is doing there now. sepulkit show ";
    assert!(shown.contains(expected), "{shown}");
    rig.release("build");
    client.end_of(&talk, "build").await;
    let merged = |it: &Follower| {
        let turn = it.chat(&talk).turns.get(1)?;
        Some(text(turn)).filter(|text| !text.is_empty())
    };
    assert_eq!(client.until("the run", merged).await, "Merged.");
}

/// The agent is on a server that goes by another clock than its user.
#[tokio::test(flavor = "multi_thread")]
async fn nine_o_clock_is_the_one_of_the_user() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let mut tokyo = Raw::connect(&rig).await;
    let hello = json!({
        "channel": "ahp-root://",
        "protocolVersions": ["1.1.0"],
        "clientId": "tokyo",
        "_meta": { "sepulkit": { "timeZone": "Asia/Tokyo" } },
    });
    tokyo.request("initialize", hello).await;
    let prompt = json!({
        "channel": talk.chat,
        "clientSeq": 1,
        "action": turn_started("a", "Look at the issues every day at 9:00"),
    });
    tokyo.notify("dispatchAction", prompt).await;
    client.end_of(&talk, "a").await;

    let add = [
        "automation",
        "add",
        "Issues",
        "--when",
        "every day at 9:00",
        "Look",
    ];
    let agent = |arguments: &[&str]| {
        let mut agent = rig.sepulkit(arguments);
        agent
            .env("SEPULKIT_AGENT", "1")
            .env("SEPULKIT_SESSION", talk.name())
            .env("SEPULKIT_TIME_ZONE", "Asia/Tokyo");
        let done = end(start(&mut agent));
        assert_eq!(done.code, 0, "{done:?}");
        done.out
    };
    // It says the same time as the user, and whose time that is.
    for said in [agent(&add), agent(&["automation"])] {
        assert!(said.starts_with("Issues: every day at 9:00\n"), "{said}");
        assert!(said.contains(" at 9:00 (Asia/Tokyo).\n"), "{said}");
    }
    let trigger = serde_json::to_value(&all(&rig)[0].definition.triggers[0]).unwrap();
    assert_eq!(trigger["schedule"]["expression"], "0 9 * * *");
    assert_eq!(trigger["schedule"]["timeZone"], "Asia/Tokyo");

    // A session that it starts works for the same user.
    let said = agent(&["new", "--no-wait", "--json", "Look at the issues"]);
    let said: serde_json::Value = serde_json::from_str(&said).unwrap();
    let started = Talk::named(said["session"].as_str().unwrap());
    client.open(&started, None).await;
    let zone = client.extra(&started).time_zone;
    assert_eq!(zone.as_deref(), Some("Asia/Tokyo"));
}

/// A server never sleeps, so that's where they belong.
#[tokio::test(flavor = "multi_thread")]
async fn automations_can_be_on_another_device() {
    let pair = Pair::new().await;
    let there = |arguments: &[&str]| {
        let done = end(start(
            &mut pair.sepulkit(&[&["automation"], arguments].concat()),
        ));
        (done.code, done.out + &done.err)
    };
    let add = ["add", "News", "--when", "every hour"];
    let (code, problem) = there(&[&add[..], &["Look"]].concat());
    assert_eq!(code, 1, "{problem}");
    assert!(problem.contains("Which folder on server?"), "{problem}");
    let folder = pair.server.project();
    let folder = folder.to_str().unwrap();
    let hello = prompt("Look", &[say("Nothing new.")]);
    let (code, added) = there(&[&add[..], &["--folder", folder, &hello]].concat());
    assert_eq!(code, 0, "{added}");
    assert!(added.starts_with("News: every hour\n"), "{added}");
    assert_eq!(there(&["run", "News"]), (0, "Nothing new.\n\n".into()));
    let (_, shown) = there(&["show", "News"]);
    assert!(shown.contains("(sepulkit --on server show "), "{shown}");
    assert_eq!(all(&pair.server).len(), 1);
}
