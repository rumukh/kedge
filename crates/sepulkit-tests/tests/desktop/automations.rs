//! The page about automations, with real ones.

use std::time::Duration;

use ahp_types::state::{AutomationEntry, AutomationRunLifecycle, ChatState};
use gpui_kit::{App, ElementId, SharedString};
use sepulkit_desktop::{
    automations::Key,
    host::Host,
    key::HostId,
    sessions::State,
    view::{frame::Frame, hosts::Hosts},
};
use sepulkit_link::{
    automations::{DefinitionExtra, describe_fully},
    devices::Rights,
};
use sepulkit_tests::script::{call, prompt, say};
use serde_json::json;

use crate::{
    devices::with_server,
    driver::{Driver, Part, Test, play as play_with},
    pair::Weather,
    rig::Rig,
    tests::{
        asked, hold, install, is_called, release, send, start, state_of, tell_the_rig,
        waiting_prompts,
    },
};

pub const ALL: &[Test] = &[
    ("automations_are_on_one_page", || {
        let rig = Rig::with_host();
        #[cfg(windows)]
        crate::lists::add_launcher(&rig.place.folder);
        let news = prompt("News", &[say("Two new issues.")]);
        add(&rig, &["News", "--when", "every weekday at 9:00", &news]);
        Part::start(&rig, "automations/page").finish();
        let all = String::from_utf8(sepulkit(&rig, &[])).unwrap();
        assert!(all.starts_with("There are no automations"), "{all}");
    }),
    ("an_automation_that_asks_leads_to_its_question", || {
        let rig = Rig::with_host();
        let asks = call("run", json!({ "id": "asks", "ask": true }));
        let asks = prompt("May I?", &[asks, say("Thanks.")]);
        add(&rig, &["Careful", "--when", "every weekday at 9:00", &asks]);
        Part::start(&rig, "automations/asks").finish();
        assert_eq!(rig.ledger()["asks"], (1, 1));
    }),
    (
        "whoever_does_not_wait_for_a_change_still_hears_what_came_of_it",
        || {
            let rig = Rig::with_host();
            let look = ["--if", "echo news"];
            let add_it = [
                "News",
                "--when",
                "every weekday at 9:00",
                look[0],
                look[1],
                "News",
            ];
            add(&rig, &add_it);
            let part = Part::start(&rig, "automations/closed");
            rig.wait_for_file("closed");
            rig.file("go", "");
            part.finish();
            let all = String::from_utf8(sepulkit(&rig, &[])).unwrap();
            assert!(all.contains("Looks first: echo news"), "{all}");
        },
    ),
    // Elsewhere, nobody can go to another window without a person.
    #[cfg(windows)]
    ("only_a_run_with_a_result_disturbs_anybody", || {
        let rig = Rig::with_host();
        let quiet = prompt("Quiet", &[say("Nothing to report.")]);
        let news = prompt(
            "News",
            &[say("Two new issues.\n\nThe first one is urgent.")],
        );
        for (name, prompt) in [("Quiet", quiet), ("News", news)] {
            add(&rig, &[name, "--when", "every weekday at 9:00", &prompt]);
        }
        let part = Part::start(&rig, "automations/away");
        rig.wait_for_file("away");
        for name in ["Quiet", "News"] {
            sepulkit(&rig, &["run", name]);
        }
        // Another one looks for something in the session that has the news, and finds nothing.
        rig.wait_for_file("told");
        let all: serde_json::Value = serde_json::from_slice(&sepulkit(&rig, &["--json"])).unwrap();
        let mut all = all.as_array().unwrap().iter();
        let news = all.find(|it| it["definition"]["title"] == "News").unwrap();
        let session = news["runs"][0]["primarySession"].as_str().unwrap();
        let quiet = prompt("Again", &[say("Nothing to report.")]);
        let when = "every weekday at 9:00";
        add(
            &rig,
            &["Again", "--when", when, "--session", session, &quiet],
        );
        sepulkit(&rig, &["run", "Again"]);
        // These only run once, and as soon as they're done, they're not in the list any more.
        rig.wait_for_file("again");
        let once = ["--when", "every minute", "--once", "--if", "echo x"];
        let there = ["--session", session, &quiet];
        add(&rig, &[&["Once"][..], &once, &there].concat());
        until_none(&rig, "Once");
        let remind = prompt("Remind me", &[say("Call Anna.")]);
        add(&rig, &[&["Anna"][..], &once, &[&remind]].concat());
        until_none(&rig, "Anna");
        part.finish();
    }),
    ("what_the_user_has_stopped_waits_next_to_a_run", || {
        let rig = Rig::with_host();
        let part = Part::start(&rig, "automations/stopped");
        rig.wait_for_file("stopped");
        let list = rig.sepulkit(&["list", "--json"]).output().unwrap().stdout;
        let list: serde_json::Value = serde_json::from_slice(&list).unwrap();
        let session = list[0]["resource"].as_str().unwrap();
        rig.hold("look");
        let look = call("run", json!({ "id": "look" }));
        let look = prompt("Look", &[look, say("Nothing new.")]);
        let when = "every weekday at 9:00";
        add(&rig, &["Look", "--when", when, "--session", session, &look]);
        sepulkit(&rig, &["run", "Look", "--no-wait"]);
        part.finish();
    }),
    ("automations_on_other_devices_are_there_too", || {
        with_server(Rights::Full, async |pair| {
            let run = call("run", json!({ "id": "there" }));
            let backups = prompt("Backups", &[run, say("All of them are there.")]);
            add(
                &pair.server,
                &["Backups", "--when", "every day at 3:00", &backups],
            );
            let part = Part::start(&pair.laptop, "automations/there");
            pair.laptop.wait_for_file("ran");
            assert!(pair.server.ledger().contains_key("there"));
            assert!(pair.laptop.ledger().is_empty());
            pair.line.set(Weather::Gone);
            pair.laptop.wait_for_file("alone");
            pair.line.set(Weather::Fine);
            part.finish();
        });
    }),
];

/// Waits until this one isn't in the list any more.
#[cfg(windows)]
fn until_none(rig: &Rig, name: &str) {
    let start = std::time::Instant::now();
    loop {
        let all = String::from_utf8(sepulkit(rig, &[])).unwrap();
        if !all.contains(name) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "{all}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Dialogs move for a moment when they come and go.
const MOVE: Duration = Duration::from_millis(400);

/// Plays the part with this name.
pub fn play(part: &str) {
    match part {
        "automations/page" => play_with(use_the_page),
        "automations/asks" => play_with(answer_it),
        "automations/closed" => play_with(close_it),
        #[cfg(windows)]
        "automations/away" => play_with(hear_of_it),
        "automations/stopped" => play_with(go_on_next_to_it),
        "automations/there" => play_with(use_it_there),
        _ => panic!("nobody knows the part {part}"),
    }
}

/// What `sepulkit automation` says.
fn sepulkit(rig: &Rig, arguments: &[&str]) -> Vec<u8> {
    let mut command = rig.sepulkit(&[&["automation"], arguments].concat());
    let done = command.output().unwrap();
    assert!(done.status.success(), "{arguments:?}: {done:?}");
    done.stdout
}

fn add(rig: &Rig, arguments: &[&str]) {
    sepulkit(rig, &[&["add"], arguments].concat());
}

fn all(hosts: &Hosts) -> impl Iterator<Item = (&Host, &AutomationEntry)> {
    hosts.iter().flat_map(|host| {
        let entries = host.automations.iter().flat_map(|it| &it.entries);
        entries.map(move |entry| (host, entry))
    })
}

/// The automation with this name, as the window knows it.
fn find(frame: &Frame, name: &str, cx: &App) -> Option<AutomationEntry> {
    let mut all = all(frame.hosts().read(cx));
    let found = all.find(|(_, entry)| entry.definition.title == name);
    found.map(|(_, entry)| entry.clone())
}

/// A button of the automation with this name.
fn button(app: &Driver, what: &str, name: &str) -> ElementId {
    let entry = app.frame_now(|frame, cx| find(frame, name, cx));
    let entry = entry.unwrap_or_else(|| panic!("there's no {name}"));
    let key = Key::new(&HostId::here(), &entry.resource);
    SharedString::from(format!("{what}-{}", key.id())).into()
}

/// Waits until the page is there.
async fn until_page(app: &mut Driver) {
    app.until_there("tell-an-agent").await;
    app.until_dialog(true).await;
}

async fn until_ran(app: &mut Driver, name: &str) {
    app.until_it("the end of a run", |frame, cx| {
        let entry = find(frame, name, cx);
        entry.is_some_and(|entry| {
            let run = entry.runs.first();
            run.is_some_and(|run| matches!(run.lifecycle, AutomationRunLifecycle::Completed(_)))
        })
    })
    .await;
}

/// Writes something else into a field.
fn write_into(app: &mut Driver, field: &str, text: &str) {
    app.click_label(field);
    app.press("ctrl-a");
    app.write(text);
}

async fn use_the_page(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    let _runtime = install(app);
    app.until_there("automations").await;
    app.click("automations");
    until_page(app).await;
    app.picture("page");
    app.click(button(app, "run", "News"));
    until_ran(app, "News").await;
    let last = button(app, "last", "News");
    app.until_there(last.clone()).await;
    app.picture("ran");
    app.click(last);
    app.until_pane("the session of the run", |pane, cx| {
        is_called(pane, "News", cx) && asked(pane, cx) == ["News"]
    })
    .await;
    app.until_dialog(false).await;

    app.press("ctrl-shift-r");
    until_page(app).await;
    app.click(button(app, "pause", "News"));
    let resume = button(app, "resume", "News");
    app.until_there(resume.clone()).await;
    app.picture("paused");
    app.click(resume);
    app.until_there(button(app, "pause", "News")).await;

    app.click(button(app, "change", "News"));
    app.until_there("save-automation").await;
    app.until_field("When", "every weekday at 9:00").await;
    app.until_field("At most", "200").await;
    app.wait(MOVE).await;
    app.picture("change");
    write_into(app, "When", "now and then");
    app.press("enter");
    app.picture("wrong");
    assert!(app.is_there("save-automation"), "it says what's wrong");
    write_into(app, "When", "every Monday at 7:00");
    // Tab leads on, also out of a field with several lines.
    app.click_label("What the agent should do");
    app.press("tab");
    app.press("tab");
    app.press("ctrl-a");
    app.press("backspace");
    app.press("ctrl-enter");
    app.until_gone("save-automation").await;
    let new = app.frame_now(|frame, cx| find(frame, "News", cx).unwrap());
    assert!(describe_fully(&new.definition).starts_with("every Monday at 7:00"));
    assert_eq!(DefinitionExtra::of(&new.definition).limit, None);
    assert!(app.is_there("tell-an-agent"), "the page is still there");
    app.wait(MOVE).await;
    app.picture("changed");

    // Whoever gives up only leaves the page on top.
    app.click(button(app, "change", "News"));
    app.until_there("save-automation").await;
    app.wait(MOVE).await;
    write_into(app, "Name", "Something else");
    app.press("escape");
    app.until_gone("save-automation").await;
    assert!(app.is_there("tell-an-agent"));

    #[cfg(windows)]
    {
        let [off, on] = [0_usize, 1].map(|button| ("start-with-windows", button));
        app.until_chosen(off).await;
        app.click(on);
        app.until_chosen(on).await;
        app.picture("starts-with-windows");
    }

    app.click(button(app, "remove", "News"));
    app.until_there("ok").await;
    app.wait(MOVE).await;
    app.picture("remove");
    app.click("ok");
    app.until_gone("automations").await;
    app.wait(MOVE).await;
    app.picture("none");
    app.click("tell-an-agent");
    app.until_pane("a new session", |pane, _| pane.is_new())
        .await;
    app.until_dialog(false).await;
}

async fn answer_it(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.press("ctrl-shift-r");
    until_page(app).await;
    app.click(button(app, "run", "Careful"));
    app.until_it("a question", |frame, cx| {
        state_of(frame, "Careful", cx) == Some(State::Asks)
    })
    .await;
    let show = button(app, "show", "Careful");
    app.until_there(show.clone()).await;
    app.picture("asks");
    app.click(show);
    app.until_pane("its session", |pane, cx| is_called(pane, "Careful", cx))
        .await;
    app.until_dialog(false).await;
    app.answer(true).await;
    until_ran(app, "Careful").await;
}

/// The new command looks once before it's saved, and that can take two minutes.
async fn close_it(app: &mut Driver) {
    let slow = match cfg!(windows) {
        true => "while (!(Test-Path go)) { Start-Sleep -Milliseconds 50 }; exit 3",
        false => "while ! [ -e go ]; do sleep 0.05; done; exit 3",
    };
    app.until_there("automations").await;
    app.press("ctrl-shift-r");
    until_page(app).await;
    app.click(button(app, "change", "News"));
    app.until_there("save-automation").await;
    app.wait(MOVE).await;
    write_into(app, "Only if this command prints something new", slow);
    app.press("ctrl-enter");
    app.picture("saves");
    app.press("escape");
    app.until_gone("save-automation").await;
    let problem = button(app, "problem", "News");
    assert!(!app.is_there(problem.clone()));
    app.wait(MOVE).await;
    app.picture("closed");
    tell_the_rig("closed");
    app.until_there(problem.clone()).await;
    let problem = app.label(problem);
    assert!(problem.contains("exit code 3"), "{problem}");
    app.until_enabled(button(app, "change", "News")).await;
    app.picture("problem");
}

#[cfg(windows)]
async fn hear_of_it(app: &mut Driver) {
    app.until_there("automations").await;
    app.leave().await;
    tell_the_rig("away");
    app.until_it("a notification", |frame, _| !frame.alerts().is_empty())
        .await;
    let alerts = app.frame_now(|frame, _| frame.alerts().to_vec());
    let [alert] = &alerts[..] else {
        panic!("{alerts:?}");
    };
    assert_eq!((&*alert.title, &*alert.text), ("News", "Two new issues."));
    // As long as the user hasn't seen that, it's still what matters there.
    tell_the_rig("told");
    until_ran(app, "Again").await;
    app.wait(Duration::from_secs(3)).await;
    assert_eq!(app.frame_now(|frame, _| frame.alerts().to_vec()), alerts);
    tell_the_rig("again");
    app.until_it("a second notification", |frame, _| frame.alerts().len() > 1)
        .await;
    let alerts = app.frame_now(|frame, _| frame.alerts().to_vec());
    let alerts = alerts.iter().map(|it| (&*it.title, &*it.text));
    let expected = [("News", "Two new issues."), ("Anna", "Call Anna.")];
    assert_eq!(alerts.collect::<Vec<_>>(), expected);
}

async fn go_on_next_to_it(app: &mut Driver) {
    start(app).await;
    hold("long");
    let long = call("run", json!({ "id": "long" }));
    send(app, "Work", &[long, say("Never.")]).await;
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    app.write(&prompt("Next", &[say("Here it is.")]));
    app.press("alt-enter");
    app.until_pane("waiting prompt", |pane, cx| {
        waiting_prompts(pane, cx).len() == 1
    })
    .await;
    app.click("stop");
    let is_idle = |chat: &ChatState| chat.active_turn.is_none();
    app.until_chat("the end of the turn", is_idle).await;
    tell_the_rig("stopped");
    app.until_chat("the run", |chat| chat.active_turn.is_some())
        .await;
    // It doesn't come by itself after this turn.
    app.until_there(("start", 0_usize)).await;
    assert!(!app.is_there(("when", 0_usize)));
    app.picture("next-to-a-run");
    app.click(("start", 0_usize));
    app.until_there(("when", 0_usize)).await;
    release("look");
    app.until_turns(3).await;
    assert_eq!(app.look(asked), ["Work", "Look", "Next"]);
}

async fn use_it_there(app: &mut Driver) {
    app.until_there("automations").await;
    app.press("ctrl-shift-r");
    until_page(app).await;
    app.picture("page");
    app.click(button(app, "run", "Backups"));
    until_ran(app, "Backups").await;
    let place = app.frame_now(|frame, cx| {
        let mut all = all(frame.hosts().read(cx));
        all.find_map(|(host, _)| host.place().map(str::to_owned))
    });
    assert_eq!(place.as_deref(), Some("server"));
    app.picture("ran");
    tell_the_rig("ran");
    // Nobody can change anything there until it's back.
    let pause = button(app, "pause", "Backups");
    app.until_gone(pause.clone()).await;
    app.picture("away");
    tell_the_rig("alone");
    app.until_there(pause.clone()).await;
    app.click(pause);
    app.until_there(button(app, "resume", "Backups")).await;
}
