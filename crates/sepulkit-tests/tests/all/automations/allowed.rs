//! "Allow all" in the runs of an automation. Each has a session of its own, but the user only has to say it once.

use super::*;
use crate::allow_all::{allow, answer, risky};

const BUILD: &str = "ahp-automation:/build";

/// Waits until this run asks the user. Returns its session, and the turn and the call that it's about.
async fn asks(client: &mut Follower, number: usize) -> (Talk, (String, String)) {
    let session = |it: &Follower| {
        let runs = &find(it, "build")?.runs;
        let run = runs.first().filter(|_| runs.len() == number)?;
        run.primary_session.is_some().then(|| talk_of(run))
    };
    let what = format!("the session of run {number}");
    let talk = client.until(&what, session).await;
    client.open(&talk, None).await;
    let question = client.question(&talk).await;
    (talk, question)
}

async fn is_done(client: &mut Follower, number: usize) {
    let run = ran(client, "build", number).await;
    assert_eq!(about(&run).said, "build is done.");
}

/// What the page says about it.
fn on_page(client: &Follower) -> Option<bool> {
    EntryExtra::of(find(client, "build").unwrap()).allows_all
}

/// Whoever says it at night doesn't want to be asked by the next run either. They can take it back on the page, and
/// then all of them ask again.
#[tokio::test(flavor = "multi_thread")]
async fn one_yes_is_for_all_runs() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let own = client.new_session(&rig).await;
    let build = define(&rig, "Build", "every hour", &risky("build"));
    add(&client, "build", build).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let (first, question) = asks(&mut client, 1).await;
    let about = client.extra(&first);
    assert!(about.for_all_runs && about.only_run && about.allows_all.is_none());
    assert_eq!(on_page(&client), None);
    answer(&client, &first.session, Some(true), &question)
        .await
        .unwrap();
    is_done(&mut client, 1).await;
    assert_eq!(on_page(&client), Some(true));
    let is_shown = |it: &Follower| it.extra(&first).allows_all;
    assert!(client.until("the line below the prompt", is_shown).await);

    set_clock(&rig, &at("09:59:59"));
    is_done(&mut client, 2).await;
    rig.kill_host();
    rig.start_host();
    let mut client = follow(&rig).await;
    set_clock(&rig, &at("10:59:59"));
    is_done(&mut client, 3).await;
    // It says nothing about any other session.
    client.open(&own, None).await;
    assert!(!client.extra(&own).for_all_runs);
    client.prompt(&own, "own", &risky("own")).await.unwrap();
    client.question(&own).await;

    allow(&client, BUILD, Some(false)).await.unwrap();
    set_clock(&rig, &at("11:59:59"));
    let (last, _) = asks(&mut client, 4).await;
    assert_eq!(
        (client.extra(&last).allows_all, on_page(&client)),
        (Some(false), Some(false))
    );
    // Said on the page, it's also the answer to what's open.
    allow(&client, BUILD, Some(true)).await.unwrap();
    is_done(&mut client, 4).await;
    // The list has it for all of them, also for those that nobody has open.
    let list = client.list().await;
    let runs = list.iter().filter(|it| it.origin.is_some());
    let allowed = runs.map(|it| it.meta.as_ref().unwrap()["sepulkit"]["allowsAll"].clone());
    assert_eq!(allowed.collect::<Vec<_>>(), [true; 4]);
}

/// What runs only once has no other runs for which it could count, and a session of the user goes by their choice
/// there. It's the same choice as without an automation.
#[tokio::test(flavor = "multi_thread")]
async fn a_single_run_and_a_session_of_the_user_keep_it_to_themselves() {
    for is_own in [false, true] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host();
        let mut client = follow(&rig).await;
        let talk = client.new_session(&rig).await;
        let build = match is_own {
            true => define_in(&rig, &talk, "Build", "every hour", &risky("build")),
            false => define(&rig, "Build", "at 9:00", &risky("build")),
        };
        add(&client, "build", build).await.unwrap();
        set_clock(&rig, &at("08:59:59"));
        let (talk, question) = asks(&mut client, 1).await;
        assert!(!client.extra(&talk).for_all_runs);
        let refused = allow(&client, BUILD, Some(true)).await.unwrap_err();
        assert!(refused.to_string().contains("Say it there"), "{refused}");
        answer(&client, &talk.session, Some(true), &question)
            .await
            .unwrap();
        assert_eq!(turn_of(&mut client, &talk).await, "build is done.");
        assert_eq!(client.extra(&talk).allows_all, Some(true));
        assert!(find(&client, "build").is_none() || on_page(&client).is_none());
    }
}

/// The text of the first turn, once it's complete.
async fn turn_of(client: &mut Follower, talk: &Talk) -> String {
    later::turn(client, talk, 1).await
}

/// An agent has set it up where the user has allowed everything, so nothing asks in its runs either. But what they say
/// about the runs comes first.
#[tokio::test(flavor = "multi_thread")]
async fn a_choice_about_the_runs_comes_before_the_one_of_the_agent() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let agent = client.new_session(&rig).await;
    allow(&client, &agent.session, Some(true)).await.unwrap();
    let new = AutomationCreateRequestedAction {
        resource: BUILD.into(),
        definition: define(&rig, "Build", "every hour", &risky("build")),
    };
    let params = ChangeAutomation {
        channel: AUTOMATIONS.into(),
        action: StateAction::AutomationCreateRequested(Box::new(new)),
        session: Some(agent.session.clone()),
        work: None,
        call: None,
    };
    let added = client
        .client
        .request::<ChangedAutomation>(CHANGE_AUTOMATION, params);
    added.await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    is_done(&mut client, 1).await;
    assert_eq!(on_page(&client), None);

    allow(&client, BUILD, Some(false)).await.unwrap();
    set_clock(&rig, &at("09:59:59"));
    let (second, _) = asks(&mut client, 2).await;
    let about = client.extra(&second);
    assert_eq!((about.allows_all, about.for_all_runs), (Some(false), true));
    // Now it's as if they had never said anything about the runs.
    allow(&client, &second.session, None).await.unwrap();
    is_done(&mut client, 2).await;
    assert_eq!(
        (on_page(&client), client.extra(&second).allows_all),
        (None, Some(true))
    );
}

/// A laptop has said it, and then it's locked out. So the next run asks again.
#[tokio::test(flavor = "multi_thread")]
async fn no_lost_device_keeps_it_on() {
    let (server, line) = pair::server().await;
    set_clock(&server, &at("08:00:00"));
    server.start_host();
    let pair = Pair::between(server, line, Rights::Full).await;
    let server = &pair.server;
    let (mut owner, mut laptop) = (follow(server).await, pair.client().await);
    let build = define(server, "Build", "every hour", &risky("build"));
    add(&owner, "build", build).await.unwrap();
    set_clock(server, &at("08:59:59"));
    let (first, question) = asks(&mut owner, 1).await;
    laptop.open(&first, None).await;
    answer(&laptop, &first.session, Some(true), &question)
        .await
        .unwrap();
    is_done(&mut owner, 1).await;
    assert_eq!(on_page(&owner), Some(true));

    let id = pair.laptop_id();
    let mut revoke = server.sepulkit(&["devices", "revoke", id.as_str()]);
    let ended = as_json(&mut revoke)["ended"].take();
    assert!(ended["automations"].is_null(), "it goes on: {ended}");
    let is_off = |it: &Follower| on_page(it).is_none().then_some(());
    owner.until("the choice to be gone", is_off).await;
    set_clock(server, &at("09:59:59"));
    asks(&mut owner, 2).await;
}

/// In a terminal, the name of the automation is enough, and the list of them says where nothing asks.
#[tokio::test(flavor = "multi_thread")]
async fn it_can_also_be_said_in_a_terminal() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let build = define(&rig, "Build", "every hour", &risky("build"));
    add(&client, "build", build).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let (first, _) = asks(&mut client, 1).await;
    let sepulkit = |arguments: &[&str]| {
        let done = end(start(&mut rig.sepulkit(arguments)));
        assert_eq!(done.code, 0, "{done:?}");
        done.out
    };
    let how_it_is = sepulkit(&["allow-all"]);
    assert!(how_it_is.starts_with("The agents ask you"), "{how_it_is}");
    // It's the title of all its sessions, and the start of one is enough, too.
    let on = sepulkit(&["allow-all", "on", "build"]);
    let expected = "Nothing asks you before a call in the runs of \"Build\". `sepulkit allow-all off` changes that.";
    assert_eq!(on.trim(), expected);
    is_done(&mut client, 1).await;
    let list = sepulkit(&["automation"]);
    let expected =
        "! Nothing asks you in its runs. `sepulkit allow-all off \"Build\"` changes that.";
    assert!(list.contains(expected), "{list}");
    set_clock(&rig, &at("09:59:59"));
    is_done(&mut client, 2).await;

    let off = sepulkit(&["allow-all", "off", first.name(), "--json"]);
    let off: serde_json::Value = serde_json::from_str(&off).unwrap();
    assert_eq!(off, json!({ "automation": BUILD, "allowsAll": false }));
    assert!(!sepulkit(&["automation"]).contains("Nothing asks"));
    let reset = sepulkit(&["allow-all", "reset", "Build"]);
    assert!(reset.starts_with("The agent asks you"), "{reset}");
    assert_eq!(on_page_soon(&mut client, None).await, None);
}

/// The same as [`on_page`], once it's like that.
async fn on_page_soon(client: &mut Follower, expected: Option<bool>) -> Option<bool> {
    let is_so = |it: &Follower| (on_page(it) == expected).then_some(expected);
    client.until("what the page says", is_so).await
}
