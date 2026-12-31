//! "Allow all" in the runs of an automation. Each has a session of its own, but the user only has to say it once.

use sepulkit_link::extension::{ALLOW_ALL, AllowAll, HOST};
use sepulkit_tests::LINGER;

use super::*;
use crate::allow_all::{allow, answer, as_agent, risky};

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

/// The user says it in 0.7.0. That one doesn't know yet that it's for all runs, so it has told them that it's only for
/// this one.
async fn say_in_old_app(client: &Follower, talk: &Talk, on: Option<bool>, call: Option<&String>) {
    let params = AllowAll {
        channel: talk.session.clone(),
        on,
        call: call.cloned(),
        for_all_runs: false,
    };
    let said = client
        .client
        .request::<serde_json::Value>(ALLOW_ALL, params);
    said.await.unwrap();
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

/// A yes only counts for what the user has read. In an older app, that's one run. Whatever they say about all of them
/// comes after that.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_app_only_speaks_about_one_run() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let build = define(&rig, "Build", "every hour", &risky("build"));
    add(&client, "build", build).await.unwrap();
    let here = |it: &Follower, talk: &Talk| {
        let about = it.extra(talk);
        (about.allows_all, about.for_all_runs)
    };
    set_clock(&rig, &at("08:59:59"));
    let (first, question) = asks(&mut client, 1).await;
    say_in_old_app(&client, &first, Some(true), Some(&question.1)).await;
    is_done(&mut client, 1).await;
    assert_eq!(on_page(&client), None);
    assert_eq!(here(&client, &first), (Some(true), false));
    // It's the same for whoever works for this run.
    let mut helper = rig.sepulkit(&["new", "--id", "helper", &risky("helper")]);
    assert_eq!(as_agent(first.name(), &mut helper).code, 0);

    set_clock(&rig, &at("09:59:59"));
    let (second, question) = asks(&mut client, 2).await;
    answer(&client, &second.session, Some(true), &question)
        .await
        .unwrap();
    is_done(&mut client, 2).await;
    let is_for_all = |it: &Follower| (here(it, &first) == (Some(true), true)).then_some(());
    client.until("a word about all runs", is_for_all).await;

    // This is how an older app says "Ask me again". So this one does, and all others don't.
    say_in_old_app(&client, &second, None, None).await;
    let is_only_here = |it: &Follower| (here(it, &second) == (Some(false), false)).then_some(());
    client.until("a word about this run", is_only_here).await;
    rig.kill_host();
    rig.start_host();
    let mut client = follow(&rig).await;
    client.open(&second, None).await;
    client
        .prompt(&second, "more", &risky("more"))
        .await
        .unwrap();
    client.question(&second).await;
    set_clock(&rig, &at("10:59:59"));
    is_done(&mut client, 3).await;
    allow(&client, BUILD, Some(true)).await.unwrap();
    let more = client.end_of(&second, "more").await;
    assert_eq!(text(&more), "more is done.");

    // If nothing asks anywhere else, it says "like there" for a yes.
    allow(&client, BUILD, Some(false)).await.unwrap();
    allow(&client, HOST, Some(true)).await.unwrap();
    set_clock(&rig, &at("11:59:59"));
    let (last, question) = asks(&mut client, 4).await;
    say_in_old_app(&client, &last, None, Some(&question.1)).await;
    is_done(&mut client, 4).await;
    assert_eq!(on_page(&client), Some(false));
    assert_eq!(here(&client, &last), (Some(true), false));
}

/// If it goes on in a session of the user, theirs counts there. It's the same choice as without an automation.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_of_the_user_keeps_it_to_itself() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    let build = define_in(&rig, &talk, "Build", "every hour", &risky("build"));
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
    assert_eq!(on_page(&client), None);
}

/// The text of the first turn, once it's complete.
async fn turn_of(client: &mut Follower, talk: &Talk) -> String {
    later::turn(client, talk, 1).await
}

/// The same as [`change`], but the agent of this session wants it.
async fn change_by_agent(client: &Follower, agent: &Talk, action: StateAction) {
    let params = ChangeAutomation {
        channel: AUTOMATIONS.into(),
        action,
        session: Some(agent.session.clone()),
        work: None,
        call: None,
    };
    let done = client
        .client
        .request::<ChangedAutomation>(CHANGE_AUTOMATION, params);
    done.await.unwrap();
}

async fn add_by_agent(client: &Follower, agent: &Talk, definition: AutomationDefinition) {
    let new = AutomationCreateRequestedAction {
        resource: BUILD.into(),
        definition,
    };
    let new = StateAction::AutomationCreateRequested(Box::new(new));
    change_by_agent(client, agent, new).await;
}

/// First it does something that takes a while, and then it asks.
fn slow_and_risky() -> String {
    let slow = call("run", json!({ "id": "slow" }));
    let asks = call("run", json!({ "id": "build", "ask": true }));
    prompt("Build", &[slow, asks, say("build is done.")])
}

/// The session of its newest run, once that's at work on the slow part.
async fn at_work(rig: &Rig, client: &mut Follower, number: usize) -> Talk {
    let session = |it: &Follower| {
        let runs = &find(it, "build")?.runs;
        runs.first()
            .filter(|_| runs.len() == number)?
            .primary_session
            .clone()
    };
    client.until("the session of the run", session).await;
    rig.command("slow").await;
    talk_of(&find(client, "build").unwrap().runs[0])
}

/// If there's only one run, it's the same choice on the page and in its session, and neither says that it's about more
/// than that.
#[tokio::test(flavor = "multi_thread")]
async fn a_single_run_has_the_choice_of_its_automation() {
    for asks_again in [true, false] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host();
        let mut client = follow(&rig).await;
        let agent = client.new_session(&rig).await;
        allow(&client, &agent.session, Some(asks_again))
            .await
            .unwrap();
        let build = define(&rig, "Build", "at 9:00", &slow_and_risky());
        add_by_agent(&client, &agent, build).await;
        assert_eq!(
            on_page_soon(&mut client, Some(asks_again)).await,
            Some(asks_again)
        );
        rig.hold("slow");
        set_clock(&rig, &at("08:59:59"));
        let run = at_work(&rig, &mut client, 1).await;
        client.open(&run, None).await;
        let about = client.extra(&run);
        assert_eq!(
            (about.allows_all, about.for_all_runs),
            (Some(asks_again), false)
        );
        let (page, session) = (BUILD, &*run.session);
        // They say the opposite, wherever they are.
        let where_they_say_it = if asks_again { page } else { session };
        allow(&client, where_they_say_it, Some(!asks_again))
            .await
            .unwrap();
        let is_said = |it: &Follower| {
            let is_same = on_page(it) == it.extra(&run).allows_all;
            (is_same && on_page(it) == Some(!asks_again)).then_some(())
        };
        client.until("the same everywhere", is_said).await;
        rig.release("slow");
        if asks_again {
            client.question(&run).await;
            allow(&client, page, Some(true)).await.unwrap();
        }
        assert_eq!(turn_of(&mut client, &run).await, "build is done.");
        // That one is gone now, but its run is still allowed what it was.
        let is_over = |it: &Follower| find(it, "build").is_none().then_some(());
        client.until("the end of the automation", is_over).await;
        assert_eq!(
            text(&client.ask(&run, &risky("more")).await),
            "more is done."
        );
    }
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
    let build = define(&rig, "Build", "every hour", &risky("build"));
    add_by_agent(&client, &agent, build).await;
    set_clock(&rig, &at("08:59:59"));
    is_done(&mut client, 1).await;
    assert_eq!(on_page(&client), Some(true));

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
        (Some(true), Some(true))
    );
}

/// They say it where the agent works that has set it up. A no also reaches the run that's at work. A yes doesn't answer
/// what that one asks, because they haven't seen that, but the next one doesn't ask any more.
#[tokio::test(flavor = "multi_thread")]
async fn a_word_where_its_agent_works_reaches_the_runs() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let agent = client.new_session(&rig).await;
    let build = define(&rig, "Build", "every hour", &slow_and_risky());
    add_by_agent(&client, &agent, build).await;
    set_clock(&rig, &at("08:59:59"));
    let (first, _) = asks(&mut client, 1).await;
    allow(&client, &agent.session, Some(true)).await.unwrap();
    assert_eq!(on_page_soon(&mut client, Some(true)).await, Some(true));
    // Whatever they say here now is only about this one, so no client says anything else.
    let is_apart = |it: &Follower| (!it.extra(&first).for_all_runs).then_some(());
    client.until("a choice of its own", is_apart).await;
    later::settle(&mut client).await;
    client.question(&first).await;
    assert_eq!(rig.ledger().get("build"), None);
    say_in_old_app(&client, &first, Some(true), None).await;
    is_done(&mut client, 1).await;

    rig.hold("slow");
    set_clock(&rig, &at("09:59:59"));
    let second = at_work(&rig, &mut client, 2).await;
    client.open(&second, None).await;
    assert!(client.extra(&second).for_all_runs);
    allow(&client, &agent.session, Some(false)).await.unwrap();
    let is_no = |it: &Follower| (it.extra(&second).allows_all == Some(false)).then_some(());
    client.until("the no", is_no).await;
    rig.release("slow");
    client.question(&second).await;
    assert_eq!(rig.ledger()["build"].0, 1);
}

/// Nothing asks anywhere else. An agent makes a single one of it, and that needs no question. Then the user does the
/// same and takes it back, while a run asks. Their no is still a no.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_gets_around_a_no() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let agent = client.new_session(&rig).await;
    let build = |when: &str| define(&rig, "Build", when, &risky("build"));
    let becomes = |new: AutomationDefinition| {
        let changes = AutomationDefinitionPatch {
            triggers: Some(new.triggers),
            disable_conditions: Some(new.disable_conditions.unwrap_or_default()),
            meta: new.meta,
            ..Default::default()
        };
        let resource = BUILD.into();
        let update = AutomationUpdateRequestedAction { resource, changes };
        StateAction::AutomationUpdateRequested(Box::new(update))
    };
    add(&client, "build", build("every hour")).await.unwrap();
    allow(&client, HOST, Some(true)).await.unwrap();
    allow(&client, BUILD, Some(false)).await.unwrap();
    change_by_agent(&client, &agent, becomes(build("at 9:00"))).await;
    set_clock(&rig, &at("08:59:59"));
    let (run, _) = asks(&mut client, 1).await;
    for when in ["every hour", "tomorrow at 9:00", "every hour"] {
        change(&client, becomes(build(when))).await.unwrap();
    }
    later::settle(&mut client).await;
    client.question(&run).await;
    assert!(rig.ledger().is_empty(), "{:?}", rig.ledger());
    assert_eq!(on_page(&client), Some(false));
}

/// Nobody has the session of a run open while the user says no and then removes its automation. It still knows that,
/// also in the next host.
#[tokio::test(flavor = "multi_thread")]
async fn a_no_also_reaches_a_session_that_is_closed() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(LINGER, "100")]);
    let mut client = follow(&rig).await;
    let build = prompt("Build", &[say("build is done.")]);
    let build = define(&rig, "Build", "every hour", &build);
    add(&client, "build", build).await.unwrap();
    allow(&client, HOST, Some(true)).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let run = talk_of(&ran(&mut client, "build", 1).await);
    let is_closed = async || rig.log().contains("closed a session").then_some(());
    eventually("the end of its session", is_closed).await;
    allow(&client, BUILD, Some(false)).await.unwrap();
    let resource = BUILD.into();
    let remove = StateAction::AutomationRemoved(AutomationRemovedAction { resource });
    change(&client, remove).await.unwrap();
    rig.kill_host();
    rig.start_host();
    let mut client = follow(&rig).await;
    client.open(&run, None).await;
    client.prompt(&run, "more", &risky("more")).await.unwrap();
    client.question(&run).await;
    let about = client.extra(&run);
    assert_eq!((about.allows_all, about.for_all_runs), (Some(false), false));
}

/// A laptop has said it, and then it's locked out. So the next run asks again, and so does the session where it has said
/// that.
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
    owner.prompt(&first, "more", &risky("more")).await.unwrap();
    owner.question(&first).await;
}

/// The same with an older app, where it's only about one run.
#[tokio::test(flavor = "multi_thread")]
async fn no_lost_device_keeps_it_on_in_one_run() {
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
    say_in_old_app(&laptop, &first, Some(true), Some(&question.1)).await;
    is_done(&mut owner, 1).await;

    let id = pair.laptop_id();
    as_json(&mut server.sepulkit(&["devices", "revoke", id.as_str()]));
    owner.prompt(&first, "more", &risky("more")).await.unwrap();
    owner.question(&first).await;
    let about = owner.extra(&first);
    assert_eq!((about.allows_all, about.for_all_runs), (None, true));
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
    let sepulkit = |arguments: &[&str]| {
        let done = end(start(&mut rig.sepulkit(arguments)));
        assert_eq!(done.code, 0, "{done:?}");
        done.out
    };
    // Its first run is still to come, and the only session that this could mean is another one.
    let own = client.new_session(&rig).await;
    let title = "Build the app every hour";
    client.ask(&own, &prompt(title, &[say("Done.")])).await;
    sepulkit(&["allow-all", "on", "Build"]);
    assert_eq!(on_page_soon(&mut client, Some(true)).await, Some(true));
    sepulkit(&["allow-all", "off", "Build"]);
    assert_eq!(client.extra(&own).allows_all, None);
    set_clock(&rig, &at("08:59:59"));
    let (first, _) = asks(&mut client, 1).await;
    let how_it_is = sepulkit(&["allow-all"]);
    assert!(how_it_is.starts_with("The agents ask you"), "{how_it_is}");
    // It's the title of all its sessions, and the start of one is enough, too.
    let on = sepulkit(&["allow-all", "on", "build"]);
    let expected = "Nothing asks you before a call in the runs of \"Build\". `sepulkit allow-all off \"Build\"` changes that.";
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

/// The agent of a run lets another one do a part of it. That one gets what the user has said about the runs: at night,
/// nobody would answer it, and if they've said no, it would be a way around that.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_works_for_a_run_gets_the_same() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let build = define(&rig, "Build", "every hour", &risky("build"));
    add(&client, "build", build).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let (run, question) = asks(&mut client, 1).await;
    let new = |id: &str| {
        let mut command = rig.sepulkit(&["new", "--id", id, &risky(id)]);
        as_agent(run.name(), &mut command).code
    };
    let (asks, free) = (3, 0);
    assert_eq!(new("a"), asks);
    answer(&client, &run.session, Some(true), &question)
        .await
        .unwrap();
    is_done(&mut client, 1).await;
    assert_eq!(new("b"), free);

    allow(&client, HOST, Some(true)).await.unwrap();
    allow(&client, BUILD, Some(false)).await.unwrap();
    assert_eq!(new("c"), asks);
    // If the run gives something else to the one from before, that isn't free any more either.
    let again = &mut rig.sepulkit(&["prompt", "b", &risky("again")]);
    assert_eq!(as_agent(run.name(), again).code, asks);
    allow(&client, BUILD, None).await.unwrap();
    assert_eq!(new("d"), free);
}

/// Nothing asks anywhere, except in the runs of this automation. One of them asks, the user is alarmed, and removes the
/// automation or makes something else of it. That's no yes. And if the host dies right then, it isn't one either.
#[tokio::test(flavor = "multi_thread")]
async fn a_no_outlasts_its_automation() {
    for removes in [true, false] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host();
        let mut client = follow(&rig).await;
        let own = client.new_session(&rig).await;
        let build = define(&rig, "Build", "every hour", &risky("build"));
        add(&client, "build", build).await.unwrap();
        allow(&client, HOST, Some(true)).await.unwrap();
        allow(&client, BUILD, Some(false)).await.unwrap();
        set_clock(&rig, &at("08:59:59"));
        let (run, _) = asks(&mut client, 1).await;
        if removes {
            let resource = BUILD.into();
            let remove = StateAction::AutomationRemoved(AutomationRemovedAction { resource });
            change(&client, remove).await.unwrap();
        } else {
            let there = define_in(&rig, &own, "Build", "every hour", "Go on");
            let there = AutomationDefinitionPatch {
                session: Some(there.session),
                meta: there.meta,
                ..Default::default()
            };
            update(&client, "build", there).await.unwrap();
        }
        let is_apart = |it: &Follower| (!it.extra(&run).for_all_runs).then_some(());
        client.until("a choice of its own", is_apart).await;
        assert_eq!(client.extra(&run).allows_all, Some(false));
        for restarts in [true, false] {
            client.question(&run).await;
            assert!(rig.ledger().is_empty(), "{removes}: {:?}", rig.ledger());
            if restarts {
                rig.kill_host();
                rig.start_host();
                client = follow(&rig).await;
                client.open(&run, None).await;
            }
        }
        // Only what they say now is a yes.
        allow(&client, &run.session, Some(true)).await.unwrap();
        assert_eq!(turn_of(&mut client, &run).await, "build is done.");
    }
}

/// The same with a yes: the run that's at work goes on as before, and isn't left alone with a question.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_goes_on_without_questions_when_its_automation_is_removed() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let slow = call("run", json!({ "id": "slow" }));
    let asks = call("run", json!({ "id": "build", "ask": true }));
    let build = prompt("Build", &[slow, asks, say("build is done.")]);
    let build = define(&rig, "Build", "every hour", &build);
    add(&client, "build", build).await.unwrap();
    allow(&client, BUILD, Some(true)).await.unwrap();
    rig.hold("slow");
    set_clock(&rig, &at("08:59:59"));
    rig.command("slow").await;
    let session = |it: &Follower| Some(talk_of(find(it, "build")?.runs.first()?));
    let run = client.until("the session of the run", session).await;
    client.open(&run, None).await;
    let resource = BUILD.into();
    let remove = StateAction::AutomationRemoved(AutomationRemovedAction { resource });
    change(&client, remove).await.unwrap();
    rig.release("slow");
    assert_eq!(turn_of(&mut client, &run).await, "build is done.");
}

/// Another program has the file with the automations, so nobody knows what the user has said about their runs. Until
/// somebody does, a session of a run asks. But it doesn't stand still.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_asks_as_long_as_nobody_knows_what_was_said() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let build = define(&rig, "Build", "every hour", &risky("build"));
    add(&client, "build", build).await.unwrap();
    allow(&client, HOST, Some(true)).await.unwrap();
    allow(&client, BUILD, Some(false)).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let (run, _) = asks(&mut client, 1).await;
    rig.kill_host();

    let back = without_automations(&rig);
    rig.start_host();
    let mut client = rig.client().await;
    client.open(&run, None).await;
    let question = client.question(&run).await;
    assert!(rig.ledger().is_empty(), "{:?}", rig.ledger());
    let refused = allow(&client, &run.session, Some(true)).await.unwrap_err();
    assert!(
        refused.to_string().contains("nothing has changed"),
        "{refused}"
    );
    let said = end(start(&mut rig.sepulkit(&["allow-all", "on", run.name()])));
    assert_eq!(said.code, 1, "{said:?}");
    assert!(said.err.contains("nothing has changed"), "{said:?}");
    // Each piece of a reply is something to do for the session.
    let begin = Instant::now();
    let long = Step {
        pieces: 40,
        ..say(&"All of this comes bit by bit. ".repeat(20))
    };
    client.stop(&run, &question.0).await.unwrap();
    client.ask(&run, &prompt("Go on", &[long])).await;
    let time = begin.elapsed();
    assert!(time < Duration::from_secs(10), "it has taken {time:?}");
    back();
    client.client.subscribe(AUTOMATIONS, None).await.unwrap();
    let is_there = |it: &Follower| it.mirror.automations.as_ref().map(drop);
    client.until("the automations", is_there).await;
    allow(&client, &run.session, Some(true)).await.unwrap();
}
