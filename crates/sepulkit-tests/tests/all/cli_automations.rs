//! `sepulkit automation`, used the way people and scripts use it. What the host makes of it is in
//! `automations.rs`.

use ahp_types::state::AutomationEntry;
use sepulkit_link::automations::{DefinitionExtra, EntryExtra};
use sepulkit_tests::script::{prompt, say};
use serde_json::json;

use crate::{
    cli::{self, end, fine, new_session, sepulkit, start},
    pair::Pair,
    raw::Raw,
    rig::{Rig, turn_started},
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
    let much = refused(&rig, &["change", "News", "--limit", "much"]);
    assert!(much.contains("\"much\" isn't a limit"), "{much}");

    let paused = automation(&rig, &["pause", "News"]);
    assert!(paused.contains("\n  Paused.\n"), "{paused}");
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
    assert!(broken.contains("nothing has changed"), "{broken}");
    let changed = automation(&rig, &["change", "Known", "--if", ""]);
    assert!(!changed.contains("Looks first"), "{changed}");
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
    let mut agent = rig.sepulkit(&add);
    agent
        .env("SEPULKIT_AGENT", "1")
        .env("SEPULKIT_SESSION", talk.name());
    assert!(agent.output().unwrap().status.success());
    let trigger = serde_json::to_value(&all(&rig)[0].definition.triggers[0]).unwrap();
    assert_eq!(trigger["schedule"]["expression"], "0 9 * * *");
    assert_eq!(trigger["schedule"]["timeZone"], "Asia/Tokyo");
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
