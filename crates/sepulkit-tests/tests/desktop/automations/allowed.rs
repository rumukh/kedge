//! "Allow all" in the runs of automations. Whoever has said it once isn't asked by the next run either, and the page
//! says so.

use super::*;

pub const ALL: &[Test] = &[
    ("whoever_allows_all_in_a_run_says_it_for_all_runs", || {
        let rig = Rig::with_host();
        add(&rig, &["Careful", "--when", WHEN, &careful()]);
        add(&rig, &["Once", "--when", "tomorrow at 9:00", &careful()]);
        Part::start(&rig, "automations/allowed/runs").finish();
        assert_eq!(rig.ledger()["asks"], (5, 5));
    }),
    ("runs_can_ask_although_their_agent_does_not", || {
        let rig = Rig::with_host();
        let part = Part::start(&rig, "automations/allowed/agent");
        rig.wait_for_file("made");
        let session = first_session(&rig);
        let project = rig.project();
        let once = ["Once", "--when", "tomorrow at 9:00", "--folder"];
        let once = [&once[..], &[project.to_str().unwrap()]].concat();
        for new in [&["Careful", "--when", WHEN][..], &once] {
            let mut by_agent = rig.sepulkit(&["automation", "add"]);
            by_agent.args(new).arg(careful()).env(AGENT_MARK, "1");
            by_agent.env(SESSION_MARK, session.rsplit('/').next().unwrap());
            let added = by_agent.output().unwrap();
            assert!(added.status.success(), "{added:?}");
        }
        let there = ["--session", &session, "Look"];
        add(&rig, &[&["Here", "--when", WHEN], &there[..]].concat());
        part.finish();
        assert_eq!(rig.ledger()["asks"], (3, 3));
    }),
    ("whoever_only_watches_runs_cannot_make_them_ask", || {
        with_server(Rights::ViewOnly, async |pair| {
            add(&pair.server, &["Careful", "--when", WHEN, &careful()]);
            let allow = &["allow-all", "on", "Careful"];
            let allowed = pair.server.sepulkit(allow).output().unwrap();
            assert!(allowed.status.success(), "{allowed:?}");
            Part::start(&pair.laptop, "automations/allowed/watch").finish();
        });
    }),
];

pub fn play(part: &str) {
    match part {
        "automations/allowed/runs" => play_with(say_it_once),
        "automations/allowed/agent" => play_with(ask_only_in_its_runs),
        "automations/allowed/watch" => play_with(only_see_it),
        _ => panic!("nobody knows the part {part}"),
    }
}

const WHEN: &str = "every weekday at 9:00";

/// It asks once in each run.
fn careful() -> String {
    let asks = call("run", json!({ "id": "asks", "ask": true }));
    prompt("May I?", &[asks, say("Thanks.")])
}

/// What the page says as long as nothing asks there.
const IN_ITS_RUNS: &str = "Allow all: nothing asks you in its runs.";

/// The same below the prompt.
const ALL_RUNS: &str = "Allow all in all runs";
const TRUST: &str = "Trusted";

fn on_page(app: &mut Driver, name: &str) -> Option<String> {
    let line = button(app, "allows-all", name);
    app.is_there(line.clone()).then(|| app.label(line))
}

/// Runs it from the page. The last run is over a moment after its turn, and there's no such button before that.
async fn run(app: &mut Driver, name: &str) {
    let run = button(app, "run", name);
    app.until_there(run.clone()).await;
    app.click(run);
}

/// Runs it from the page, and goes to its session once its agent asks there.
async fn run_until_asked(app: &mut Driver, name: &str) {
    run(app, name).await;
    let show = button(app, "show", name);
    app.until_there(show.clone()).await;
    app.click(show);
    app.until_pane("a question", |pane, cx| pane.is_asking(cx))
        .await;
    app.until_dialog(false).await;
}

/// Runs it from the page, and nothing asks there.
async fn run_to_its_end(app: &mut Driver, number: usize) {
    run(app, "Careful").await;
    app.until_it("the end of another run", |frame, cx| {
        let runs = find(frame, "Careful", cx).unwrap().runs;
        runs.len() == number && matches!(runs[0].lifecycle, AutomationRunLifecycle::Completed(_))
    })
    .await;
}

/// Opens the menu below the prompt, and takes the entry at this place.
async fn choose(app: &mut Driver, place: usize) {
    app.click("trust");
    app.wait(MOVE).await;
    app.picture("menu");
    for _ in 0..=place {
        app.press("down");
    }
    app.press("enter");
}

async fn ask_again(app: &mut Driver, name: &str) {
    let ask = button(app, "ask-again", name);
    app.click(ask.clone());
    app.until_gone(ask).await;
    assert_eq!(on_page(app, name), None);
}

async fn say_it_once(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    open_page(app).await;
    assert_eq!(on_page(app, "Careful"), None);
    run_until_asked(app, "Careful").await;
    app.until_there("allow-all").await;
    app.hover("allow-all");
    app.wait(MOVE * 3).await;
    app.picture("tip");
    app.until_enabled("allow-all").await;
    app.click("allow-all");
    app.until_turns(1).await;
    app.until_label("trust", ALL_RUNS).await;
    app.picture("all-runs");

    open_page(app).await;
    assert_eq!(on_page(app, "Careful").as_deref(), Some(IN_ITS_RUNS));
    run_to_its_end(app, 2).await;
    app.picture("page");
    ask_again(app, "Careful").await;
    // Whoever presses Enter once more doesn't want to run it.
    until_focus(app, button(app, "change", "Careful")).await;
    app.picture("asks-again");
    // And the second click of two may hit what has come to the place of the button.
    app.click_again(button(app, "last", "Careful"));
    app.wait(MOVE).await;
    run_until_asked(app, "Careful").await;
    app.until_label("trust", "Asks before changes").await;
    app.answer(true).await;
    app.until_turns(1).await;

    // Below the prompt, it's the same choice, and so is the way back.
    app.press("alt-a");
    app.until_label("trust", ALL_RUNS).await;
    choose(app, 1).await;
    app.until_label("trust", TRUST).await;
    app.press("f1");
    app.write("Allow all in all runs");
    app.wait(MOVE).await;
    app.picture("commands");
    app.press("enter");
    app.until_label("trust", ALL_RUNS).await;
    open_page(app).await;
    assert_eq!(on_page(app, "Careful").as_deref(), Some(IN_ITS_RUNS));
    run_to_its_end(app, 4).await;

    // This one has no other runs.
    run_until_asked(app, "Once").await;
    app.answer_with("alt-a").await;
    app.until_turns(1).await;
    app.until_label("trust", "Allow all in this run").await;
}

/// Its runs go by the session of the agent that has set it up, until the user says something else about them.
async fn ask_only_in_its_runs(app: &mut Driver) {
    start(app).await;
    // The folder of a test can be below one that's called "work", and the search finds that, too.
    send(app, "Chores", &[say("Done.")]).await;
    app.until_turns(1).await;
    app.press("alt-a");
    app.until_label("trust", "Allow all").await;
    tell_the_rig("made");
    app.until_it("all of them", |frame, cx| {
        let mut names = ["Careful", "Once", "Here"].into_iter();
        names.all(|name| find(frame, name, cx).is_some())
    })
    .await;
    open_page(app).await;
    assert_eq!(on_page(app, "Careful").as_deref(), Some(IN_ITS_RUNS));
    let in_session = "Allow all: nothing asks you in the session where it goes on.";
    assert_eq!(on_page(app, "Here").as_deref(), Some(in_session));
    app.picture("page");
    run_to_its_end(app, 1).await;
    let last = button(app, "last", "Careful");
    app.until_there(last.clone()).await;
    app.click(last);
    app.until_pane("its session", |pane, cx| is_called(pane, "Careful", cx))
        .await;
    app.until_dialog(false).await;
    app.until_label("trust", ALL_RUNS).await;
    // If this said nothing about them, they'd still go by the other session.
    choose(app, 1).await;
    app.until_label("trust", TRUST).await;
    open_page(app).await;
    assert_eq!(on_page(app, "Careful"), None);
    assert_eq!(on_page(app, "Here").as_deref(), Some(in_session));
    run_until_asked(app, "Careful").await;
    app.answer(true).await;
    app.until_turns(1).await;

    // That one is only due tomorrow. Below the prompt of this run, it's about nothing else.
    open_page(app).await;
    let in_its_run = "Allow all: nothing asks you in its run.";
    assert_eq!(on_page(app, "Once").as_deref(), Some(in_its_run));
    app.click(button(app, "run", "Once"));
    let last = button(app, "last", "Once");
    app.until_there(last.clone()).await;
    app.click(last);
    app.until_pane("its session", |pane, cx| is_called(pane, "Once", cx))
        .await;
    app.until_dialog(false).await;
    app.until_label("trust", "Allow all in this run").await;
    choose(app, 1).await;
    app.until_label("trust", TRUST).await;
    open_page(app).await;
    assert_eq!(on_page(app, "Once").as_deref(), Some(in_its_run));

    ask_again(app, "Here").await;
    app.press("escape");
    app.until_dialog(false).await;
    find_session(app, "Chores", "Chores").await;
    app.until_label("trust", TRUST).await;
}

async fn only_see_it(app: &mut Driver) {
    let key = |frame: &Frame, cx: &App| {
        let (host, entry) = all(frame.hosts().read(cx)).next()?;
        Some(Key::new(&host.id, &entry.resource))
    };
    let key = app.until("the automation of the server", key).await;
    let named = |what: &str| ElementId::from(SharedString::from(format!("{what}-{}", key.id())));
    open_page(app).await;
    app.until_label(named("allows-all"), IN_ITS_RUNS).await;
    app.picture("page");
    for what in ["ask-again", "run", "change"] {
        assert!(!app.is_there(named(what)), "that would be refused");
    }
}
