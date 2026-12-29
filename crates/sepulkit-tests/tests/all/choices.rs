//! What a host only does by itself if the user wants it, because it costs something.

use std::fs;

use sepulkit_link::{
    AGENT_MARK,
    choices::{CHOOSE, Choice, Choices, What},
    client::Failure,
    extension::HOST,
};
use sepulkit_tests::script::{SHORT_CACHE, Step, prompt, say};
use serde_json::{Value, json};

use crate::{
    cli::{self, end, fine, start},
    copilot::Copilot,
    imports::{is_copied, new_log, talk_of},
    rig::{Follower, Rig, eventually, wait_until},
    sessions::refreshed,
};

fn choices(it: &Follower) -> Option<Choices> {
    it.mirror.host.as_ref()?.choices.clone()
}

/// How both are, as far as this client has heard.
async fn now(client: &mut Follower) -> [Choice; 2] {
    let choices = client.until("the choices", choices).await;
    What::ALL.map(|what| choices.of(what))
}

fn missing_copies(it: &Follower) -> Option<u32> {
    Some(choices(it)?.not_copied.map_or(0, |it| it.sessions))
}

async fn choose(client: &Follower, what: What, choice: Choice) -> Result<Value, Failure> {
    let params = json!({ "channel": HOST, "what": what, "choice": choice });
    client.client.request(CHOOSE, params).await
}

async fn copies(client: &mut Follower) -> usize {
    let list = client.list().await;
    list.iter().filter(|it| is_copied(it)).count()
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_that_costs_happens_before_the_user_says_yes() {
    let copilot = Copilot::new();
    let rig = Rig::of_new_user(copilot.home());
    fs::write(rig.place.folder.join(SHORT_CACHE), "").unwrap();
    let mut logs = [1, 2, 3].map(|number| new_log(&copilot, &rig, number));
    logs.iter_mut().for_each(|log| log.prompt("Hi"));
    rig.start_host();
    let mut client = rig.client().await;
    let are_known = |it: &Follower| {
        let choices = choices(it)?;
        (choices.questions("").len() == 2).then_some(choices)
    };
    let known = client.until("both questions", are_known).await;
    assert_eq!(now(&mut client).await, [Choice::Open; 2]);
    assert_eq!(known.not_copied.unwrap().sessions, 3);
    let keeping = known.keeping.unwrap();
    // With more tokens, each of them would cost twice as much.
    let costs = [keeping.cost.nanos, keeping.saved.nanos];
    assert_eq!(
        (keeping.tokens, costs),
        (90_000, [1_800_000_000, 70_200_000_000])
    );

    // Whoever doesn't answer works like everybody else. What they open is copied, and nothing else.
    client.open_all(&talk_of(&logs[0])).await;
    client
        .until("one copy", |it| (missing_copies(it)? == 2).then_some(()))
        .await;
    let (long, small) = (
        client.new_session(&rig).await,
        client.new_session(&rig).await,
    );
    let yes = Step {
        tokens: 60_000,
        ..say("Yes.")
    };
    client.ask(&long, &prompt("Long", &[yes])).await;
    for _ in 0..2 {
        client.ask(&small, &prompt("Small", &[say("Yes.")])).await;
    }
    client.import(false).await;
    assert_eq!(refreshed(&rig), [""; 0]);
    assert_eq!(copies(&mut client).await, 1);

    // That they've seen a question doesn't change anything, but there's no way back from it.
    choose(&client, What::KeepCache, Choice::Asked)
        .await
        .unwrap();
    assert_eq!(now(&mut client).await, [Choice::Open, Choice::Asked]);
    let back = choose(&client, What::KeepCache, Choice::Open).await;
    assert!(back.is_err(), "{back:?}");

    // A yes counts at once.
    for what in What::ALL {
        choose(&client, what, Choice::On).await.unwrap();
    }
    assert_eq!(now(&mut client).await, [Choice::On; 2]);
    let is_kept = async || (refreshed(&rig) == ["Long"; 4]).then_some(());
    eventually("the requests that keep it", is_kept).await;
    client
        .until("all copies", |it| (missing_copies(it)? == 0).then_some(()))
        .await;
    assert_eq!(copies(&mut client).await, 3);

    // The next host knows it, too, and so does a no that comes later.
    rig.kill_host();
    rig.start_host();
    let mut client = rig.client().await;
    assert_eq!(now(&mut client).await, [Choice::On; 2]);
    choose(&client, What::ImportAll, Choice::Off).await.unwrap();
    choose(&client, What::KeepCache, Choice::Asked)
        .await
        .unwrap();
    assert_eq!(now(&mut client).await, [Choice::Off, Choice::On]);
    new_log(&copilot, &rig, 4).prompt("Hi");
    client.import(false).await;
    client
        .until("a new session", |it| {
            (missing_copies(it)? == 1).then_some(())
        })
        .await;
    assert!(choices(&client).unwrap().questions("").is_empty());
}

/// They have a folder from an earlier version, maybe even from when Sepulkit had another name.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_was_here_before_keeps_what_they_have() {
    let copilot = Copilot::new();
    let rig = Rig::of_new_user(copilot.home());
    let memory = json!({ "trusted_folders": [], "has_imported": false });
    fs::write(rig.place.folder.join("host.json"), memory.to_string()).unwrap();
    for number in [1, 2] {
        new_log(&copilot, &rig, number).prompt("Hi");
    }
    rig.start_host();
    assert_eq!(now(&mut rig.client().await).await, [Choice::On; 2]);
    let are_copied = async || (copies(&mut rig.client().await).await == 2).then_some(());
    eventually("both copies", are_copied).await;
    assert!(!rig.place.folder.join("settings.json").exists());
}

#[test]
fn a_command_shows_and_changes_the_settings() {
    let copilot = Copilot::new();
    let rig = Rig::of_new_user(copilot.home());
    for number in [1, 2] {
        new_log(&copilot, &rig, number).prompt("Hi");
    }
    // The host has only just started, but there are numbers.
    let shown = fine(&rig, &["settings", "import-all"]);
    assert!(shown.contains("the other 2 would need"), "{shown}");
    // A script isn't asked, and the user still is after that.
    let done = cli::talk(&rig, &[], &["Hello"]);
    assert_eq!(done.code, 0, "{done:?}");
    assert!(!format!("{done:?}").contains("recommended"), "{done:?}");
    let settings = cli::json(&rig, &["settings"]);
    assert_eq!(
        [&settings["importAll"], &settings["keepCache"]],
        ["open"; 2]
    );
    let shown = fine(&rig, &["settings"]);
    let import = "Copy all sessions of Copilot: off\n  Only those that you open are copied. \
                  Copies of the other 2 would need about 1 MB.\n  \
                  `sepulkit settings import-all on` switches it on.\n";
    let keep = "Keep long conversations ready: off\n  Scripted large forgets a conversation";
    assert!(shown.starts_with(&format!("{import}{keep}")), "{shown}");

    let shown = fine(&rig, &["settings", "import-all", "on"]);
    assert!(
        shown.starts_with("Copy all sessions of Copilot: on\n"),
        "{shown}"
    );
    assert!(!shown.contains("conversations"), "{shown}");
    let is_done = || cli::json(&rig, &["settings"]).get("notCopied").is_none();
    wait_until("all copies", is_done);

    // The same in a conversation.
    let lines = ["/settings keep-cache on", "/settings keep-cache maybe"];
    let done = cli::talk(&rig, &[], &lines);
    let shown = "Keep long conversations ready: on\n  They stay ready while you're away, for almost \
                 five hours. With Scripted large and 90,000 tokens, that costs about 1.8 AI credits \
                 per hour, and saves about 70 when you come back.\n  \
                 `/settings keep-cache off` switches it off.\n";
    assert!(done.out.contains(shown), "{done:?}");
    assert!(done.out.contains("! It's /settings NAME on"), "{done:?}");

    // An agent can look, but it's the user's money.
    let mut agent = rig.sepulkit(&["settings", "keep-cache", "off"]);
    let refused = end(start(agent.env(AGENT_MARK, "1")));
    assert_eq!(refused.code, 1, "{refused:?}");
    let settings = cli::json(&rig, &["settings", "keep-cache"]);
    assert_eq!([&settings["importAll"], &settings["keepCache"]], ["on"; 2]);
}
