//! "Allow all" in the runs of an automation. Each has a session of its own, but the user only has to say it once.

use sepulkit_link::{
    client::Event,
    extension::{ALLOW_ALL, AllowAll, HOST, SessionExtra},
};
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

/// The user has only read that it's about this run. In 0.7.0, that's always so.
async fn say_here(client: &Follower, talk: &Talk, on: Option<bool>, call: Option<&String>) {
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

/// What the page says about it. If there's only one run, and that has begun, it's in its session.
fn on_page(client: &Follower) -> Option<bool> {
    let about = EntryExtra::of(find(client, "build").unwrap());
    let session = about.only_session.as_ref();
    let session = session.and_then(|it| it.strip_prefix("ahp-session:/"));
    let there = |name: &str| client.extra(&Talk::named(name)).allows_all;
    session.map_or(about.allows_all, there)
}

/// What a session keeps about itself.
fn marks_of(rig: &Rig, talk: &Talk) -> serde_json::Value {
    let file = rusqlite::Connection::open(rig.file_of(talk)).unwrap();
    let marks = "SELECT value FROM info WHERE key = 'extra:host'";
    let marks: String = file.query_row(marks, [], |row| row.get(0)).unwrap();
    serde_json::from_str(&marks).unwrap()
}

/// As if 0.7.0 had saved this. All that it knows is one word for each session.
fn save_as_old(rig: &Rig, talk: &Talk, said: &serde_json::Value) {
    let mut marks = marks_of(rig, talk);
    marks.as_object_mut().unwrap().remove("allow_all_in_run");
    marks["allow_all"] = said.clone();
    let file = rusqlite::Connection::open(rig.file_of(talk)).unwrap();
    let save = "UPDATE info SET value = ? WHERE key = 'extra:host'";
    file.execute(save, [marks.to_string()]).unwrap();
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
    say_here(&client, &first, Some(true), Some(&question.1)).await;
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
    say_here(&client, &second, None, None).await;
    let is_only_here = |it: &Follower| (here(it, &second) == (None, false)).then_some(());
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
    say_here(&client, &last, None, Some(&question.1)).await;
    is_done(&mut client, 4).await;
    assert_eq!(on_page(&client), Some(false));
    assert_eq!(here(&client, &last), (None, false));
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
pub async fn change_by_agent(client: &Follower, agent: &Talk, action: StateAction) {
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

/// If there's only one run, neither the page nor its session says that it's about more than that. Wherever they say it,
/// the last word counts.
#[tokio::test(flavor = "multi_thread")]
async fn a_single_run_has_only_one_choice() {
    let (page, session, ask, allows) = (true, false, Some(false), Some(true));
    for (there, on_the_page, word) in [
        (allows, page, ask),
        // That's what clients say for "Ask again" if everything asks. It takes along nothing from there.
        (allows, session, None),
        (ask, session, allows),
    ] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host();
        let mut client = follow(&rig).await;
        let agent = client.new_session(&rig).await;
        allow(&client, &agent.session, there).await.unwrap();
        let build = define(&rig, "Build", "at 9:00", &slow_and_risky());
        add_by_agent(&client, &agent, build).await;
        assert_eq!(on_page_soon(&mut client, there).await, there);
        rig.hold("slow");
        set_clock(&rig, &at("08:59:59"));
        let run = at_work(&rig, &mut client, 1).await;
        client.open(&run, None).await;
        let about = client.extra(&run);
        assert_eq!((about.allows_all, about.for_all_runs), (there, false));
        let only = EntryExtra::of(find(&client, "build").unwrap()).only_session;
        assert_eq!(only.as_ref(), Some(&run.session));
        if on_the_page {
            allow(&client, BUILD, word).await.unwrap();
        } else {
            say_here(&client, &run, word, None).await;
        }
        let is_said = |it: &Follower| (it.extra(&run).allows_all == word).then_some(());
        client.until("what they've said", is_said).await;
        rig.release("slow");
        if word != allows {
            client.question(&run).await;
            assert_eq!(on_page(&client), word);
            allow(&client, BUILD, Some(true)).await.unwrap();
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

/// It's due at 9:00, and the user lets it run at 8:00 as well. "Allow all in this run" is only about that one.
#[tokio::test(flavor = "multi_thread")]
async fn a_word_in_one_run_is_not_about_another_one_that_is_due() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let build = define(&rig, "Build", "at 9:00", &risky("build"));
    add(&client, "build", build).await.unwrap();
    let run = end(start(&mut rig.sepulkit(&[
        "automation",
        "run",
        "Build",
        "--no-wait",
    ])));
    assert_eq!(run.code, 0, "{run:?}");
    let (first, question) = asks(&mut client, 1).await;
    say_here(&client, &first, Some(true), Some(&question.1)).await;
    is_done(&mut client, 1).await;
    assert_eq!(on_page(&client), None);
    set_clock(&rig, &at("08:59:59"));
    asks(&mut client, 2).await;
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

/// They say it where the agent works that has set it up. A run takes along what counts there when it begins, or when it
/// goes on after a failure. A yes doesn't answer what it asks by then, because nobody has seen that. A no counts at once,
/// also for whoever works for this run.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_takes_along_what_counts_where_its_agent_works() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let agent = client.new_session(&rig).await;
    let build = define(&rig, "Build", "every hour", &slow_and_risky());
    add_by_agent(&client, &agent, build).await;
    let (yes, no) = (Some(true), Some(false));
    set_clock(&rig, &at("08:59:59"));
    let (first, _) = asks(&mut client, 1).await;
    allow(&client, &agent.session, yes).await.unwrap();
    assert_eq!(on_page_soon(&mut client, yes).await, yes);
    // Whatever they say here now is only about this one, so no client says anything else.
    let is_apart = |it: &Follower| (!it.extra(&first).for_all_runs).then_some(());
    client.until("a choice of its own", is_apart).await;
    let list = || String::from_utf8(rig.sepulkit(&["automation"]).output().unwrap().stdout);
    let from_next = "! Nothing asks you from its next run on.";
    assert!(list().unwrap().contains(from_next), "{:?}", list());
    later::settle(&mut client).await;
    client.question(&first).await;
    assert_eq!(rig.ledger().get("build"), None);
    say_here(&client, &first, yes, None).await;
    is_done(&mut client, 1).await;

    rig.hold("slow");
    set_clock(&rig, &at("09:59:59"));
    let second = at_work(&rig, &mut client, 2).await;
    client.open(&second, None).await;
    let about = client.extra(&second);
    assert_eq!((about.allows_all, about.for_all_runs), (yes, true));
    let new = define(&rig, "Later", "at 12:00", &risky("later"));
    let new = AutomationCreateRequestedAction {
        resource: "ahp-automation:/later".into(),
        definition: new,
    };
    let new = StateAction::AutomationCreateRequested(Box::new(new));
    change_by_agent(&client, &second, new).await;
    allow(&client, &agent.session, no).await.unwrap();
    let asks_now = |it: &Follower| {
        let about = it.extra(&second);
        (about.allows_all == no && about.for_all_runs).then_some(())
    };
    client.until("the no", asks_now).await;
    assert_eq!(on_page_soon(&mut client, no).await, no);
    rig.release("slow");
    client.question(&second).await;
    assert_eq!(rig.ledger()["build"].0, 1);
    // What they've said about the first one is only about that one, so it still counts there.
    assert_eq!(
        text(&client.ask(&first, &risky("more")).await),
        "more is done."
    );
}

/// They want to be asked again where the agent works that has set it up. That counts for whatever comes from there: the
/// run that's at work, what its agent has set up in turn, and also a run that was over already, if somebody goes on with
/// it. It doesn't matter whether they've allowed everything there or everywhere.
#[tokio::test(flavor = "multi_thread")]
async fn a_no_where_its_agent_works_counts_for_whatever_comes_from_there() {
    let (yes, no) = (Some(true), Some(false));
    for (everywhere, there) in [(None, yes), (yes, None)] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host();
        let mut client = follow(&rig).await;
        allow(&client, HOST, everywhere.or(no)).await.unwrap();
        let agent = client.new_session(&rig).await;
        allow(&client, &agent.session, there).await.unwrap();
        let build = define(&rig, "Build", "every hour", &slow_and_risky());
        add_by_agent(&client, &agent, build).await;
        set_clock(&rig, &at("08:59:59"));
        is_done(&mut client, 1).await;
        let old = talk_of(&find(&client, "build").unwrap().runs[0]);

        rig.hold("slow");
        rig.hold("wait");
        set_clock(&rig, &at("09:59:59"));
        let run = at_work(&rig, &mut client, 2).await;
        let wait = call("run", json!({ "id": "wait" }));
        let asks = call("run", json!({ "id": "later", "ask": true }));
        let later = prompt("Later", &[wait, asks, say("later is done.")]);
        let new = AutomationCreateRequestedAction {
            resource: "ahp-automation:/later".into(),
            definition: define(&rig, "Later", "at 10:30", &later),
        };
        let new = StateAction::AutomationCreateRequested(Box::new(new));
        change_by_agent(&client, &run, new).await;
        set_clock(&rig, &at("10:29:59"));
        rig.command("wait").await;
        let session = |it: &Follower| {
            let run = find(it, "later")?.runs.first()?;
            run.primary_session.is_some().then(|| talk_of(run))
        };
        let theirs = client.until("the session of the other one", session).await;

        allow(&client, &agent.session, no).await.unwrap();
        for talk in [&run, &theirs] {
            client.open(talk, None).await;
            let is_no = |it: &Follower| (it.extra(talk).allows_all == no).then_some(());
            client.until("the no", is_no).await;
        }
        rig.release("slow");
        rig.release("wait");
        for talk in [&run, &theirs] {
            client.question(talk).await;
        }
        client.open(&old, None).await;
        client.prompt(&old, "more", &risky("more")).await.unwrap();
        client.question(&old).await;
        let ledger = rig.ledger();
        let ran = ["build", "later", "more"].map(|id| ledger.get(id).map_or(0, |it| it.0));
        assert_eq!(ran, [1, 0, 0]);
    }
}

/// What it was for is over, but its agent goes on in the same session later. By then, they want to be asked again where the
/// first agent works.
#[tokio::test(flavor = "multi_thread")]
async fn a_no_where_its_agent_works_still_counts_when_it_is_over() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let agent = client.new_session(&rig).await;
    allow(&client, &agent.session, Some(true)).await.unwrap();
    rig.hold("slow");
    let build = define(&rig, "Build", "at 9:00", &slow_and_risky());
    add_by_agent(&client, &agent, build).await;
    set_clock(&rig, &at("08:59:59"));
    let run = at_work(&rig, &mut client, 1).await;
    let later = define_in(&rig, &run, "Later", "at 9:30", &risky("later"));
    let new = AutomationCreateRequestedAction {
        resource: "ahp-automation:/later".into(),
        definition: later,
    };
    let new = StateAction::AutomationCreateRequested(Box::new(new));
    change_by_agent(&client, &run, new).await;
    rig.release("slow");
    let is_over = |it: &Follower| find(it, "build").is_none().then_some(());
    client.until("the end of the first one", is_over).await;
    assert_eq!(rig.ledger()["build"], (1, 1));

    allow(&client, &agent.session, Some(false)).await.unwrap();
    client.open(&run, None).await;
    let is_no = |it: &Follower| (it.extra(&run).allows_all == Some(false)).then_some(());
    client.until("the no", is_no).await;
    set_clock(&rig, &at("09:29:59"));
    client.question(&run).await;
    assert_eq!(rig.ledger().get("later"), None);
}

/// The host dies right after they've said it, so the automation hasn't heard of it. The next one looks there before the
/// run goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_no_where_its_agent_works_outlasts_a_crash() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let agent = client.new_session(&rig).await;
    allow(&client, &agent.session, Some(true)).await.unwrap();
    let build = define(&rig, "Build", "every hour", &slow_and_risky());
    add_by_agent(&client, &agent, build).await;
    rig.hold("slow");
    set_clock(&rig, &at("08:59:59"));
    let run = at_work(&rig, &mut client, 1).await;
    rig.kill_host();
    save_as_old(&rig, &agent, &json!({ "on": false }));
    rig.release("slow");
    rig.start_host();
    let mut client = follow(&rig).await;
    client.open(&run, None).await;
    client.question(&run).await;
    assert_eq!(rig.ledger().get("build"), None);
}

/// There's no connection at 9:00, or the model doesn't want to help. By the time that the run goes on, they've said
/// something else there. If that's a yes, nobody has seen what this one asks.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_goes_on_only_asks_more_than_before() {
    let (yes, no) = (Some(true), Some(false));
    for (everywhere, there, later, goes_on_by_itself) in [
        (no, yes, no, true),
        (no, yes, no, false),
        (no, None, yes, true),
        (no, None, yes, false),
        (yes, None, no, true),
        (yes, None, no, false),
        // That's like a yes there.
        (yes, no, None, true),
        (yes, no, None, false),
    ] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host_with(&[(RETRIES, "0")]);
        let mut client = follow(&rig).await;
        allow(&client, HOST, everywhere).await.unwrap();
        let agent = client.new_session(&rig).await;
        allow(&client, &agent.session, there).await.unwrap();
        let error = match goes_on_by_itself {
            true => script::Failure::Connection,
            false => script::Failure::Rejected("It's broken.".into()),
        };
        let fails = Step {
            fail: 1,
            error: Some(error),
            ..call("run", json!({ "id": "build", "ask": true }))
        };
        let build = prompt("Build", &[fails, say("build is done.")]);
        let build = define(&rig, "Build", "at 9:00", &build);
        add_by_agent(&client, &agent, build).await;
        set_clock(&rig, &at("08:59:59"));
        let has_failed = async || match goes_on_by_itself {
            true => saved(&rig, "build")?["runs"][0]["again"].as_str().map(drop),
            false => saved(&rig, "build")?["problem"].as_str().map(drop),
        };
        eventually("the failure", has_failed).await;
        allow(&client, &agent.session, later).await.unwrap();
        match goes_on_by_itself {
            true => set_clock(&rig, &at("09:30:00")),
            false => {
                let resume = &["automation", "resume", "Build"];
                assert_eq!(end(start(&mut rig.sepulkit(resume))).code, 0);
            }
        }
        asks(&mut client, 1).await;
        assert!(rig.ledger().is_empty(), "{:?}", rig.ledger());
    }
}

/// Its folder is gone, and its session says so. The user wants to be asked in this run. Then it begins in another folder,
/// and that's still the same run.
#[tokio::test(flavor = "multi_thread")]
async fn a_word_in_a_run_that_could_not_begin_still_counts_when_it_does() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let agent = client.new_session(&rig).await;
    allow(&client, &agent.session, Some(true)).await.unwrap();
    let old = rig.project().join("old");
    fs::create_dir(&old).unwrap();
    let mut build = define(&rig, "Build", "at 9:00", &risky("build"));
    build.session.working_directories = Some(vec![files::uri(&old)]);
    add_by_agent(&client, &agent, build).await;
    fs::remove_dir(&old).unwrap();
    set_clock(&rig, &at("08:59:59"));
    let first = talk_of(&ran(&mut client, "build", 1).await);
    client.open(&first, None).await;
    say_here(&client, &first, None, None).await;
    let old = find(&client, "build").unwrap().definition.clone();
    let mut new = old.clone();
    automations::set_folder(&mut new, Some(files::uri(&rig.project())));
    new.enabled = true;
    let new = automations::difference(&old, new);
    update(&client, "build", new).await.unwrap();
    let is_elsewhere = |it: &Follower| {
        let run = find(it, "build")?.runs.first()?;
        let session = run.primary_session.as_ref()?;
        (*session != first.session).then(|| talk_of(run))
    };
    let second = client.until("the new session", is_elsewhere).await;
    client.open(&second, None).await;
    client.question(&second).await;
}

/// The agent of a run sets something up for later. Then the user wants to be asked in this run, and only in this one.
/// That counts for what comes of it, too, and also in the next host.
#[tokio::test(flavor = "multi_thread")]
async fn a_no_in_one_run_counts_for_what_its_agent_has_set_up() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let agent = client.new_session(&rig).await;
    allow(&client, &agent.session, Some(true)).await.unwrap();
    let first = define(
        &rig,
        "First",
        "every hour",
        &prompt("First", &[say("Done.")]),
    );
    let new = |id: &str, definition: AutomationDefinition| AutomationCreateRequestedAction {
        resource: format!("{AUTOMATION}{id}"),
        definition,
    };
    let new = |id: &str, it| StateAction::AutomationCreateRequested(Box::new(new(id, it)));
    change_by_agent(&client, &agent, new("first", first)).await;
    set_clock(&rig, &at("08:59:59"));
    let run = talk_of(&ran(&mut client, "first", 1).await);
    let build = define(&rig, "Build", "at 9:30", &risky("build"));
    change_by_agent(&client, &run, new("build", build)).await;
    assert_eq!(on_page_soon(&mut client, Some(true)).await, Some(true));

    say_here(&client, &run, None, None).await;
    assert_eq!(on_page_soon(&mut client, None).await, None);
    rig.kill_host();
    // As if that one had died before the automation heard of it.
    let file = rig.place.folder.join("automations.json");
    let saved = fs::read_to_string(&file).unwrap();
    let mut saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    saved["automations"][1]["allow_all"] = json!({ "of_agent": { "on": true } });
    fs::write(&file, saved.to_string()).unwrap();
    set_clock(&rig, &at("09:30:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let (build, _) = asks(&mut client, 1).await;

    // What they say about all runs of the first one counts there, too. But this one has begun before that.
    let later = define(&rig, "Later", "at 12:00", &risky("later"));
    change_by_agent(&client, &run, new("later", later)).await;
    let is_on = |it: &Follower| EntryExtra::of(find(it, "later")?).allows_all;
    assert_eq!(is_on(&client), None);
    let first = "ahp-automation:/first";
    allow(&client, first, Some(true)).await.unwrap();
    assert!(client.until("the yes in the next one", is_on).await);
    later::settle(&mut client).await;
    client.question(&build).await;
}

/// The file with the automations is damaged, so nobody knows any more what they've said about all runs. But the session of
/// the one that asks still knows that it's a no.
#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_file_is_no_yes() {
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
    let no = json!({ "on": false });
    let is_saved = async || (marks_of(&rig, &run)["allow_all"] == no).then_some(());
    eventually("the no in the session", is_saved).await;
    rig.kill_host();
    fs::write(rig.place.folder.join("automations.json"), "{").unwrap();
    rig.start_host();
    let mut client = follow(&rig).await;
    client.open(&run, None).await;
    let question = client.question(&run).await;
    assert!(rig.ledger().is_empty(), "{:?}", rig.ledger());
    say_here(&client, &run, None, Some(&question.1)).await;
    assert_eq!(turn_of(&mut client, &run).await, "build is done.");
}

/// The user goes back to 0.7.0, or comes from there. It knows one word for each session, and nothing about all runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_no_is_still_there_in_an_older_version_and_after_it() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let agent = client.new_session(&rig).await;
    let build = define(&rig, "Build", "every hour", &risky("build"));
    add_by_agent(&client, &agent, build).await;
    allow(&client, HOST, Some(true)).await.unwrap();
    allow(&client, BUILD, Some(false)).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let (run, _) = asks(&mut client, 1).await;
    // Otherwise, 0.7.0 would answer this question with yes, because nothing asks anywhere else.
    let no = json!({ "on": false });
    let is_saved = async || (marks_of(&rig, &run)["allow_all"] == no).then_some(());
    eventually("the no in the session", is_saved).await;

    rig.kill_host();
    save_as_old(&rig, &run, &no);
    let file = rig.place.folder.join("automations.json");
    let mut old: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    old["automations"][0]
        .as_object_mut()
        .unwrap()
        .remove("allow_all");
    fs::write(&file, old.to_string()).unwrap();
    rig.start_host();
    let mut client = follow(&rig).await;
    client.open(&run, None).await;
    let question = client.question(&run).await;
    assert_eq!(on_page_soon(&mut client, None).await, None);
    // The button in there helps, although nothing else says no.
    answer(&client, &run.session, Some(true), &question)
        .await
        .unwrap();
    is_done(&mut client, 1).await;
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

/// What the list of sessions says about this one, as clients have heard it last.
fn in_list(client: &Follower, talk: &Talk) -> Option<Option<bool>> {
    client.events.iter().rev().find_map(|event| match event {
        Event::SessionChanged { session, changes } if *session == talk.session => {
            from_meta::<SessionExtra>(changes.meta.as_ref()).map(|it| it.allows_all)
        }
        _ => None,
    })
}

/// Somebody who works for a run looks at something again later, in the same session. And something that only runs once has
/// failed. Nobody has these sessions open when the user says something. The page says what counts there, and it goes by
/// the list.
#[tokio::test(flavor = "multi_thread")]
async fn clients_also_hear_what_counts_in_a_session_that_is_closed() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(LINGER, "100")]);
    let mut client = follow(&rig).await;
    let done = |title: &str| prompt(title, &[say("Done.")]);
    let build = define(&rig, "Build", "every hour", &done("Build"));
    add(&client, "build", build).await.unwrap();
    let fails = Step {
        fail: 1,
        error: Some(script::Failure::Rejected("It's broken.".into())),
        ..say("Done.")
    };
    let once = define(&rig, "Once", "at 9:00", &prompt("Once", &[fails]));
    add(&client, "once", once).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let run = talk_of(&ran(&mut client, "build", 1).await);
    let failed = talk_of(&ran(&mut client, "once", 1).await);
    let mut helper = rig.sepulkit(&["new", "--id", "helper", &done("Helper")]);
    assert_eq!(as_agent(run.name(), &mut helper).code, 0);
    let helper = Talk::named("helper");
    let later = define_in(&rig, &helper, "Later", "every day at 12:00", "Look");
    add(&client, "later", later).await.unwrap();
    later::settle(&mut client).await;
    for (automation, session) in [("build", &helper), ("once", &failed)] {
        let automation = format!("{AUTOMATION}{automation}");
        for on in [Some(true), Some(false)] {
            allow(&client, &automation, on).await.unwrap();
            let is_said = |it: &Follower| (in_list(it, session) == Some(on)).then_some(());
            let what = format!("{on:?} of {automation} in the list");
            client.until(&what, is_said).await;
        }
    }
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
    say_here(&laptop, &first, Some(true), Some(&question.1)).await;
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
    // Once it's off everywhere, there's nothing left of it: that was never about this one.
    allow(&client, HOST, Some(false)).await.unwrap();
    let again = &mut rig.sepulkit(&["prompt", "d", &risky("later")]);
    assert_eq!(as_agent(run.name(), again).code, asks);
}

/// They say no in the session of somebody who works for a run, or that it should be like everywhere there. It stays like
/// that without the automation.
#[tokio::test(flavor = "multi_thread")]
async fn a_word_where_somebody_works_for_a_run_outlasts_its_automation() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let build = define(
        &rig,
        "Build",
        "every hour",
        &prompt("Build", &[say("Done.")]),
    );
    add(&client, "build", build).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let run = talk_of(&ran(&mut client, "build", 1).await);
    let new = |id: &str| {
        let mut command = rig.sepulkit(&["new", "--id", id, &prompt(id, &[say("Done.")])]);
        assert_eq!(as_agent(run.name(), &mut command).code, 0);
        Talk::named(id)
    };
    let (asks, like_all) = (new("asks"), new("like-all"));
    for talk in [&asks, &like_all] {
        client.open(talk, None).await;
    }
    allow(&client, HOST, Some(true)).await.unwrap();
    // They've said something about all runs before that, and taken it back.
    for on in [Some(true), None] {
        allow(&client, BUILD, on).await.unwrap();
    }
    say_here(&client, &asks, Some(false), None).await;
    say_here(&client, &like_all, None, None).await;
    let resource = BUILD.into();
    let remove = StateAction::AutomationRemoved(AutomationRemovedAction { resource });
    change(&client, remove).await.unwrap();
    client.prompt(&asks, "a", &risky("a")).await.unwrap();
    client.question(&asks).await;
    assert_eq!(
        text(&client.ask(&like_all, &risky("b")).await),
        "b is done."
    );
    allow(&client, HOST, Some(false)).await.unwrap();
    client.prompt(&like_all, "c", &risky("c")).await.unwrap();
    client.question(&like_all).await;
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
    let session = |it: &Follower| {
        let run = find(it, "build")?.runs.first()?;
        run.primary_session.is_some().then(|| talk_of(run))
    };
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
