//! The page about automations, with real ones.

use std::time::Duration;

use ahp_types::state::{AutomationEntry, AutomationRunLifecycle, ChatState, PendingMessageKind};
use gpui_kit::{
    App, ElementId, Pixels, SharedString,
    component::WindowExt as _,
    px,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use sepulkit_desktop::{
    automations::{Field, Key},
    host::Host,
    key::HostId,
    sessions::State,
    view::{frame::Frame, hosts::Hosts, pane::Pane},
};
use sepulkit_link::{
    AGENT_MARK, SESSION_MARK, WORK_MARK,
    automations::{DefinitionExtra, EntryExtra, describe_fully},
    devices::Rights,
};
use sepulkit_tests::script::{Step, call, prompt, say};
use serde_json::json;

use crate::{
    devices::{find as find_session, make_session, server, with_server},
    driver::{Driver, Part, Test, play as play_with},
    extensions::until_note,
    pair::Weather,
    rig::{Rig, Talk, wait_until},
    tests::{
        asked, choose_folder, hold, install, is_called, release, send, start, state_of,
        tell_the_rig, until_told, waiting_prompts,
    },
};

#[path = "automations/allowed.rs"]
pub mod allowed;
#[path = "automations/gone.rs"]
pub mod gone;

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
    ("a_long_page_of_automations_stays_where_it_is", || {
        let rig = Rig::with_host();
        for number in 1..=10 {
            let when = format!("every day at {number}:00");
            add(
                &rig,
                &[&format!("Number {number}"), "--when", &when, "Look"],
            );
        }
        Part::start(&rig, "automations/many").finish();
    }),
    ("an_automation_that_goes_by_itself_keeps_its_place", || {
        let rig = Rig::with_host();
        rig.hold("first");
        let first = call("run", json!({ "id": "first" }));
        let first = prompt("First", &[first, say("Done.")]);
        add(&rig, &["First", "--when", "every day at 5:00", &first]);
        add(&rig, &["Second", "--when", "every day at 9:00", "Second"]);
        sepulkit(&rig, &["run", "First", "--no-wait"]);
        running(&rig, "First");
        let allowed = rig.sepulkit(&["allow-all", "on", "First"]).output();
        assert!(allowed.unwrap().status.success());
        let part = Part::start(&rig, "automations/goes");
        rig.wait_for_file("is-looking");
        sepulkit(&rig, &["remove", "First"]);
        part.finish();
    }),
    ("whoever_wants_a_new_automation_sees_what_to_say", || {
        Part::start(&Rig::with_host(), "automations/new").finish();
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
            rig.wait_for_file("failed");
            sepulkit(&rig, &["change", "News", "--when", "every day at 8:00"]);
            rig.wait_for_file("elsewhere");
            rig.file("go-on", "");
            part.finish();
            let all = String::from_utf8(sepulkit(&rig, &[])).unwrap();
            assert!(all.contains("Looks first: echo news"), "{all}");
        },
    ),
    ("an_automation_at_its_limit_leads_to_a_higher_one", || {
        let rig = Rig::with_host();
        rig.hold("wait");
        let much = Step {
            credits: 1,
            ..call("run", json!({ "id": "much" }))
        };
        let wait = call("run", json!({ "id": "wait" }));
        let much = prompt("Much", &[wait, much, say("Done with it.")]);
        let when = ["--when", "every weekday at 9:00"];
        add(&rig, &["Much", when[0], when[1], "--limit", "1", &much]);
        sepulkit(&rig, &["run", "Much", "--no-wait"]);
        // Its agent sets up another one, so that one shares its limit.
        let run = running(&rig, "Much");
        let session = run["primarySession"].as_str().unwrap();
        let session = session.rsplit('/').next().unwrap();
        let work = run["_meta"]["sepulkit"]["turn"].as_str().unwrap();
        let once = "every weekday at 9:00, until it has run once";
        let mut later = rig.sepulkit(&["automation", "add", "Later", "--when", once, "Look"]);
        later.env(AGENT_MARK, "1").env(SESSION_MARK, session);
        let later = later.env(WORK_MARK, work).output().unwrap();
        assert!(later.status.success(), "{later:?}");
        let part = Part::start(&rig, "automations/limit");
        rig.wait_for_file("is-looking");
        rig.release("wait");
        part.finish();
    }),
    (
        "a_session_comes_back_from_the_archive_for_its_automation",
        || {
            let rig = Rig::with_host();
            let part = Part::start(&rig, "automations/archived");
            rig.wait_for_file("made");
            let session = first_session(&rig);
            let when = "every weekday at 9:00";
            add(
                &rig,
                &["Look", "--when", when, "--session", &session, "Look"],
            );
            part.finish();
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
        rig.wait_for_file("waits");
        let session = first_session(&rig);
        rig.hold("look");
        let look = call("run", json!({ "id": "look" }));
        let look = prompt("Look", &[look, say("Nothing new.")]);
        let when = "every weekday at 9:00";
        add(
            &rig,
            &["Look", "--when", when, "--session", &session, &look],
        );
        sepulkit(&rig, &["run", "Look", "--no-wait"]);
        part.finish();
    }),
    ("a_prompt_that_comes_late_does_not_end_a_run", || {
        with_server(Rights::Full, async |pair| {
            let mut owner = pair.server.client().await;
            make_session(&mut owner, &pair.server, "Made there").await;
            let part = Part::start(&pair.laptop, "automations/late");
            pair.laptop.wait_for_file("open");
            pair.line.set(Weather::Gone);
            pair.laptop.wait_for_file("sent");
            // Meanwhile, an automation begins there and asks something, and the window can't know that.
            let session = owner.list().await[0].resource.clone();
            let talk = Talk::named(session.rsplit('/').next().unwrap());
            let look = call("run", json!({ "id": "look", "ask": true }));
            let look = prompt("Look", &[look, say("Nothing new.")]);
            let when = "every weekday at 9:00";
            add(
                &pair.server,
                &["Look", "--when", when, "--session", &session, &look],
            );
            sepulkit(&pair.server, &["run", "Look", "--no-wait"]);
            let question = owner.question(&talk).await;
            pair.line.set(Weather::Fine);
            pair.laptop.wait_for_file("arrived");
            owner.answer(&talk, &question, true, None).await.unwrap();
            part.finish();
            assert_eq!(pair.server.ledger()["look"], (1, 1));
        });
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
            pair.laptop.wait_for_file("paused");
            pair.line
                .set(Weather::Slow(Duration::from_millis(500), 1_000_000));
            pair.laptop.tell("far");
            part.finish();
        });
    }),
];

/// The latest run of the automation with this name, once its agent is at work.
fn running(rig: &Rig, name: &str) -> serde_json::Value {
    let mut run = None;
    wait_until("a run", || {
        let all = serde_json::from_slice::<serde_json::Value>(&sepulkit(rig, &["--json"])).unwrap();
        let mut all = all.as_array().unwrap().iter();
        let found = all.find(|it| it["definition"]["title"] == name).unwrap();
        run = found["runs"].get(0).cloned();
        run.as_ref()
            .is_some_and(|run| run["lifecycle"]["status"] == "running")
    });
    run.unwrap()
}

/// The one that the user has started in the window.
fn first_session(rig: &Rig) -> String {
    let list = rig.sepulkit(&["list", "--json"]).output().unwrap().stdout;
    let list: serde_json::Value = serde_json::from_slice(&list).unwrap();
    list[0]["resource"].as_str().unwrap().to_owned()
}

/// Waits until this one isn't in the list any more.
#[cfg(windows)]
fn until_none(rig: &Rig, name: &str) {
    wait_until("a list without it", || {
        let all = String::from_utf8(sepulkit(rig, &[])).unwrap();
        !all.contains(name)
    });
}

/// Dialogs move for a moment when they come and go.
const MOVE: Duration = Duration::from_millis(400);

/// Plays the part with this name.
pub fn play(part: &str) {
    match part {
        "automations/page" => play_with(use_the_page),
        "automations/many" => play_with(see_many),
        "automations/goes" => play_with(see_one_go),
        "automations/new" => play_with(want_a_new_one),
        "automations/asks" => play_with(answer_it),
        "automations/closed" => play_with(close_it),
        "automations/limit" => play_with(raise_limits),
        "automations/archived" => play_with(take_it_out),
        #[cfg(windows)]
        "automations/away" => play_with(hear_of_it),
        "automations/stopped" => play_with(go_on_next_to_it),
        "automations/late" => play_with(send_it_late),
        "automations/there" => play_with(use_it_there),
        part if part.starts_with("automations/allowed/") => allowed::play(part),
        part => gone::play(part),
    }
}

/// What `sepulkit automation` says.
pub fn sepulkit(rig: &Rig, arguments: &[&str]) -> Vec<u8> {
    let mut command = rig.sepulkit(&[&["automation"], arguments].concat());
    let done = command.output().unwrap();
    assert!(done.status.success(), "{arguments:?}: {done:?}");
    done.stdout
}

pub fn add(rig: &Rig, arguments: &[&str]) {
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

/// Opens the page, and waits until it's there.
async fn open_page(app: &mut Driver) {
    app.press("ctrl-shift-r");
    until_page(app).await;
}

async fn until_page(app: &mut Driver) {
    app.until_there("new-automation").await;
    app.until_dialog(true).await;
}

/// The sign of an automation in the list, if there's only one session, below the name of its folder.
const CLOCK: (&str, usize) = ("automatic", 1);

/// Whether the keys go to the field with this label.
fn has_focus(app: &mut Driver, field: &str) -> bool {
    app.window(|window, cx| {
        window.render_frame(cx);
        window.find_by_label(field).focused() == Some(true)
    })
}

/// Waits until this button is there and has the keys. From a question that closes, they only come back after that.
async fn until_focus(app: &mut Driver, button: ElementId) {
    app.until_enabled(button.clone()).await;
    app.until_focused(button).await;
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
    until_focus(app, button(app, "run", "News")).await;
    let last = button(app, "last", "News");
    app.until_there(last.clone()).await;
    app.picture("ran");
    app.click(last);
    app.until_pane("the session of the run", |pane, cx| {
        is_called(pane, "News", cx) && asked(pane, cx) == ["News"]
    })
    .await;
    app.until_dialog(false).await;
    // In the list, it doesn't look like one of the user's.
    assert_eq!(app.label(CLOCK), "From an automation");

    // The keys stay where they are.
    open_page(app).await;
    app.click(button(app, "pause", "News"));
    until_focus(app, button(app, "resume", "News")).await;
    app.click_again(button(app, "resume", "News"));
    app.wait(MOVE).await;
    assert!(app.is_there(button(app, "resume", "News")), "it's paused");
    app.picture("paused");
    app.press("enter");
    until_focus(app, button(app, "pause", "News")).await;

    app.click(button(app, "change", "News"));
    app.until_there("save-automation").await;
    app.until_field("When", "every weekday at 9:00").await;
    app.until_field("At most", "200").await;
    app.wait(MOVE).await;
    app.picture("change");
    // Whatever is wrong is below its field, and goes with the next key there.
    write_into(app, "When", "now and then");
    write_into(app, "At most", "a lot");
    app.press("enter");
    app.picture("wrong");
    let [when, limit] = [Field::When, Field::Limit].map(|field| ("mistake", field as usize));
    let mistake = app.label(when);
    assert!(mistake.contains("now and then"), "{mistake}");
    let mistake = app.label(limit);
    assert!(mistake.contains("isn't a limit"), "{mistake}");
    write_into(app, "At most", "200");
    assert!(!app.is_there(limit) && app.is_there(when));
    write_into(app, "When", "every Monday at 7:00");
    assert!(!app.is_there(when));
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
    assert!(app.is_there("new-automation"), "the page is still there");
    app.wait(MOVE).await;
    until_focus(app, button(app, "change", "News")).await;
    app.picture("changed");

    // Whoever gives up only leaves the page on top.
    app.click(button(app, "change", "News"));
    app.until_there("save-automation").await;
    app.wait(MOVE).await;
    write_into(app, "Name", "Something else");
    app.press("escape");
    app.until_gone("save-automation").await;
    assert!(app.is_there("new-automation"));
    // Before that, the next question would take the place of the keys from this page, and not from its own button.
    until_focus(app, button(app, "change", "News")).await;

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
    until_focus(app, "new-automation".into()).await;
    app.picture("none");

    // Without any, there's still a way to the page, whatever people call it.
    app.press("escape");
    app.until_dialog(false).await;
    app.press("f1");
    app.write("every day");
    app.press("enter");
    until_page(app).await;
    app.press("escape");
    app.until_dialog(false).await;
    app.press("ctrl-,");
    app.until_dialog(true).await;
    app.click("show-automations");
    until_page(app).await;
}

/// How high the page is in the window.
fn top(app: &mut Driver) -> Pixels {
    app.window(|window, cx| {
        window.render_frame(cx);
        window.find("surface").bounds().top()
    })
}

/// A new line must not move what somebody is about to click on.
async fn see_many(app: &mut Driver) {
    app.until_there("automations").await;
    open_page(app).await;
    app.wait(MOVE).await;
    app.picture("many");
    let height = app.window(|window, _| window.viewport_size().height);
    let top_of_many = top(app);
    // It begins with a whole pixel of the screen.
    let off = (top_of_many - height / 10.0).abs();
    assert!(off < px(1.0), "{top_of_many} of {height}");
    // As the page has them: by time.
    let names = app.frame_now(|frame, cx| {
        let entries = all(frame.hosts().read(cx)).map(|(_, entry)| entry);
        let mut entries: Vec<_> = entries.collect();
        entries.sort_by_key(|entry| entry.next_run_at.clone());
        let names = entries.iter().map(|entry| entry.definition.title.clone());
        names.collect::<Vec<_>>()
    });
    app.click(button(app, "pause", &names[6]));
    until_focus(app, button(app, "resume", &names[6])).await;
    assert_eq!(top(app), top_of_many);

    // The next one comes to the place of one that's gone, and the keys are there.
    app.click(button(app, "remove", &names[2]));
    app.until_there("ok").await;
    app.wait(MOVE).await;
    app.click("ok");
    app.until_it("the end of one", |frame, cx| {
        find(frame, &names[2], cx).is_none()
    })
    .await;
    app.wait(MOVE).await;
    until_focus(app, button(app, "remove", &names[3])).await;
    app.picture("one-less");
}

/// Somebody else has removed it just when the user wants to press a button there. That mustn't hit the next one.
async fn see_one_go(app: &mut Driver) {
    app.until_there("automations").await;
    open_page(app).await;
    let [first, second] = [("show", "First"), ("run", "Second")];
    let (show, run) = (
        button(app, first.0, first.1),
        button(app, second.0, second.1),
    );
    app.press("tab");
    until_focus(app, show.clone()).await;
    let place = |app: &mut Driver| {
        app.window(|window, cx| {
            window.render_frame(cx);
            window.find(run.clone()).bounds()
        })
    };
    let before = place(app);
    let ask = button(app, "ask-again", "First");
    assert!(app.is_there(ask.clone()));
    app.picture("before");
    tell_the_rig("is-looking");
    app.until_gone(show).await;
    assert_eq!(place(app), before);
    assert!(!app.is_there(ask), "nothing runs any more");
    until_focus(app, "new-automation".into()).await;
    app.picture("gone");
}

/// What an empty editor says to whoever wants a new one.
fn says_what_to_write(pane: &Pane, _: &App) -> bool {
    pane.placeholder()
        .starts_with("Say what should happen, and when.")
}

async fn want_a_new_one(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    open_page(app).await;
    app.click("new-automation");
    app.until_dialog(false).await;
    app.until_editor().await;
    assert!(app.look(says_what_to_write));
    app.picture("first");
    // Without a folder, Enter leads there. After that, the prompt is still there.
    send(app, "Every day", &[say("It's set up.")]).await;
    app.picture("folder");
    choose_folder(app).await;
    app.picture("trust");
    app.click("trust");
    app.until_editor().await;
    app.press("enter");
    app.until_turns(1).await;
    assert!(!app.look(says_what_to_write), "the user has said it");
    assert!(!app.is_there(CLOCK), "it's the user's own");

    // Now there's an agent already. The page opens with the keys on its first button.
    app.press("f6");
    open_page(app).await;
    until_focus(app, "new-automation".into()).await;
    app.press("enter");
    app.until_dialog(false).await;
    app.until_editor().await;
    assert!(app.look(says_what_to_write));
    app.picture("empty");
    app.write("Half a ");
    assert!(!app.look(says_what_to_write));
    // What the user has begun to write stays, and then it's above that.
    let hint = ("hide-hint", 0_usize);
    assert!(!app.is_there(hint));
    open_page(app).await;
    app.click("new-automation");
    app.until_dialog(false).await;
    app.until_editor().await;
    assert!(app.is_there(hint));
    app.picture("half-written");
    send(app, "sentence", &[say("Yes?")]).await;
    app.until_turns(2).await;
    assert_eq!(app.look(asked), ["Every day", "Half a sentence"]);
    assert!(!app.is_there(hint));

    // Whoever goes elsewhere doesn't want it any more.
    open_page(app).await;
    app.click("new-automation");
    app.until_dialog(false).await;
    assert!(app.look(says_what_to_write));
    app.press("ctrl-n");
    app.press("ctrl-tab");
    app.until_pane("the session", |pane, _| !pane.is_new())
        .await;
    assert!(!app.look(says_what_to_write));
}

async fn answer_it(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    open_page(app).await;
    app.click(button(app, "run", "Careful"));
    app.until_it("a question", |frame, cx| {
        state_of(frame, "Careful", cx) == Some(State::Asks)
    })
    .await;
    let show = button(app, "show", "Careful");
    app.until_there(show.clone()).await;
    app.picture("asks");
    app.click(show);
    app.until_pane("its session", |pane, cx| {
        is_called(pane, "Careful", cx) && pane.is_asking(cx)
    })
    .await;
    app.until_dialog(false).await;
    // Whatever the user wrote here would be the answer.
    open_page(app).await;
    app.click("new-automation");
    app.until_pane("a new session", |pane, _| pane.is_new())
        .await;
    app.until_dialog(false).await;
    app.press("ctrl-tab");
    app.until_pane("its session", |pane, cx| is_called(pane, "Careful", cx))
        .await;
    app.answer(true).await;
    until_ran(app, "Careful").await;
}

/// The new command looks once before it's saved, and that can take two minutes.
async fn close_it(app: &mut Driver) {
    let wait_for = |file: &str| match cfg!(windows) {
        true => format!("while (!(Test-Path {file})) {{ Start-Sleep -Milliseconds 50 }}; exit 3"),
        false => format!("while ! [ -e {file} ]; do sleep 0.05; done; exit 3"),
    };
    let slow = &wait_for("go");
    const LOOK: &str = "Only if this command prints something new";
    app.until_there("automations").await;
    open_page(app).await;
    app.click(button(app, "change", "News"));
    app.until_there("save-automation").await;
    app.wait(MOVE).await;
    write_into(app, LOOK, slow);
    app.press("ctrl-enter");
    app.picture("saves");
    app.click("cancel-automation");
    app.until_gone("save-automation").await;
    let problem = button(app, "problem", "News");
    assert!(!app.is_there(problem.clone()));
    let change = button(app, "change", "News");
    let is_busy = app.window(|window, cx| {
        window.render_frame(cx);
        window.find(change.clone()).disabled()
    });
    assert_eq!(is_busy, Some(true));
    app.wait(MOVE).await;
    app.picture("closed");
    tell_the_rig("closed");
    app.until_there(problem.clone()).await;
    let why = app.label(problem.clone());
    assert!(why.contains("exit code 3"), "{why}");
    app.until_enabled(change.clone()).await;
    app.picture("problem");

    // What the user has written is still there, also after they've closed the page. The next key takes the
    // reason away.
    app.press("escape");
    app.until_dialog(false).await;
    open_page(app).await;
    app.click(change.clone());
    app.until_there("save-automation").await;
    app.until_field(LOOK, slow).await;
    assert_eq!(app.label("why-not-saved"), why);
    app.wait(MOVE).await;
    app.picture("again");
    write_into(app, LOOK, "exit 4");
    assert!(!app.is_there("why-not-saved"));
    app.press("enter");
    app.press("escape");
    app.until_gone("save-automation").await;
    app.wait(MOVE).await;
    app.until_there(problem.clone()).await;
    tell_the_rig("failed");
    let definition = |frame: &Frame, cx: &App| find(frame, "News", cx).unwrap().definition;
    app.until_it("what somebody else has changed", |frame, cx| {
        describe_fully(&definition(frame, cx)).starts_with("every day")
    })
    .await;
    // That stays, and the user's own text is back. A change that works is the end of the problem.
    app.click(change.clone());
    app.until_there("save-automation").await;
    app.until_field("When", "every day at 8:00").await;
    app.until_field(LOOK, "exit 4").await;
    app.wait(MOVE).await;
    write_into(app, LOOK, "echo news");
    write_into(app, "At most", "300");
    app.press("enter");
    // The user goes on while it's being saved, so this stays here.
    write_into(app, "Name", "Old news");
    app.until_it("the change", |frame, cx| {
        DefinitionExtra::of(&definition(frame, cx)).limit == Some(300)
    })
    .await;
    app.until_enabled("save-automation").await;
    app.until_field("Name", "Old news").await;
    app.picture("has-more");

    // That's what a click on a notification does.
    app.window(|window, cx| window.close_all_dialogs(cx));
    app.until_dialog(false).await;
    open_page(app).await;
    assert!(!app.is_there(problem));
    app.click(change.clone());
    app.until_there("save-automation").await;
    app.until_field("Name", "Old news").await;
    app.until_field(LOOK, "echo news").await;
    app.wait(MOVE).await;
    app.picture("back");
    // Only this button forgets it.
    app.click("cancel-automation");
    app.until_gone("save-automation").await;
    app.wait(MOVE).await;
    app.click(change);
    app.until_there("save-automation").await;
    app.until_field("Name", "News").await;

    // Without the page, a note says it.
    app.wait(MOVE).await;
    write_into(app, LOOK, &wait_for("go-on"));
    app.press("enter");
    app.press("escape");
    app.until_gone("save-automation").await;
    app.wait(MOVE).await;
    app.press("escape");
    app.until_dialog(false).await;
    tell_the_rig("elsewhere");
    until_note(app).await;
    app.picture("elsewhere");
}

async fn raise_limits(app: &mut Driver) {
    app.until_there("automations").await;
    tell_the_rig("is-looking");
    open_page(app).await;
    let raise = button(app, "limit", "Much");
    app.until_there(raise.clone()).await;
    let share = button(app, "limit", "Later");
    app.until_there(share.clone()).await;
    app.wait(MOVE).await;
    app.picture("used-up");
    assert_eq!(app.label(raise.clone()), "Raise the limit…: Much");
    assert_eq!(app.label(share.clone()), "Give it a limit…: Later");
    for name in ["Much", "Later"] {
        assert!(
            !app.is_there(button(app, "run", name)),
            "that would only fail"
        );
    }
    // Also with the same number as before, it's one of its own.
    app.click(share.clone());
    app.until_field("At most", "200").await;
    assert!(has_focus(app, "At most"));
    app.press("enter");
    app.until_there(button(app, "run", "Later")).await;
    app.until_gone("save-automation").await;
    app.wait(MOVE).await;

    app.click(raise.clone());
    app.until_field("At most", "1").await;
    app.write("500");
    app.press("enter");
    app.until_gone(raise).await;
    until_ran(app, "Much").await;
    app.until_there(button(app, "run", "Much")).await;
}

/// Whoever archives a session is done with what repeats there. If not, this is the way back.
async fn take_it_out(app: &mut Driver) {
    start(app).await;
    send(app, "Work", &[say("Done.")]).await;
    app.until_turns(1).await;
    tell_the_rig("made");
    app.until_there("automations").await;
    app.press("ctrl-shift-a");
    open_page(app).await;
    let take_out = button(app, "unarchive", "Look");
    app.until_there(take_out.clone()).await;
    app.picture("archived");
    for what in ["run", "resume"] {
        assert!(
            !app.is_there(button(app, what, "Look")),
            "that would only fail"
        );
    }
    app.click(take_out.clone());
    app.until_gone(take_out).await;
    app.until_there(button(app, "pause", "Look")).await;
    let is_archived = app.frame_now(|frame, cx| {
        let mut entries = frame.hosts().read(cx).entries();
        entries.any(|entry| entry.is_archived)
    });
    assert!(!is_archived);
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
    let order = |app: &mut Driver| {
        app.window(|window, cx| {
            window.render_frame(cx);
            ["later", "send"].map(|id| window.find(id).bounds().left())
        })
    };
    let before = order(app);
    app.press("alt-enter");
    let is_waiting =
        |count: usize| move |pane: &Pane, cx: &App| waiting_prompts(pane, cx).len() == count;
    app.until_pane("waiting prompt", is_waiting(1)).await;
    tell_the_rig("waits");
    app.until_pane("the prompt of the run", is_waiting(2)).await;
    // It says whose it is, and never waits for the user.
    assert_eq!(app.label(("automation", 1_usize)), "An automation, “Look”");
    assert_eq!(app.label(("waits-for", 1_usize)), "comes after this turn");
    assert!(!app.is_there(("automation", 0_usize)));
    app.picture("before-a-run");
    app.click("stop");
    let is_run = |chat: &ChatState| {
        let turn = chat.active_turn.as_ref();
        turn.is_some_and(|turn| turn.message.text.starts_with("Look"))
    };
    app.until_chat("the run", is_run).await;
    // The other one doesn't come by itself after this turn.
    app.until_there(("start", 0_usize)).await;
    assert!(!app.is_there(("when", 0_usize)));
    app.picture("next-to-a-run");
    app.click(("start", 0_usize));
    app.until_there(("when", 0_usize)).await;
    // The second click of two would end the run.
    app.click_again(("when", 0_usize));
    app.wait(MOVE).await;
    let next = ("Next".to_owned(), PendingMessageKind::Queued);
    assert_eq!(app.look(waiting_prompts), [next]);

    // Enter doesn't stop the run, and the other key does.
    app.until_pane("a word about the run", |pane, _| {
        pane.placeholder().starts_with("An automation is at work.")
    })
    .await;
    send(app, "Last", &[say("That was it.")]).await;
    app.until_pane("a prompt for later", |pane, cx| {
        waiting_prompts(pane, cx).contains(&("Last".into(), PendingMessageKind::Queued))
    })
    .await;
    app.press("f1");
    app.write("which stops");
    app.press("enter");
    app.wait(MOVE).await;
    assert!(app.look(is_waiting(2)), "there was nothing to send");
    app.write(&prompt("At once", &[say("Yes.")]));
    app.picture("two-ways");
    // One of them has a border, and the other one doesn't.
    let mut moved = order(app).into_iter().zip(before);
    let is_near = |(now, before): (Pixels, Pixels)| (now - before).abs() < px(5.0);
    assert!(moved.all(is_near), "a click could hit the other one");
    app.press("alt-enter");
    app.until_pane("a prompt for now", |pane, cx| {
        waiting_prompts(pane, cx).contains(&("At once".into(), PendingMessageKind::Steering))
    })
    .await;
    release("look");
    app.until_turns(5).await;
    assert_eq!(app.look(asked), ["Work", "Look", "At once", "Next", "Last"]);
}

/// Whoever just sends something doesn't say when the agent should get it, with Enter or with a click.
async fn send_it_late(app: &mut Driver) {
    app.until_it("the session of the server", |frame, cx| {
        state_of(frame, "Made there", cx).is_some()
    })
    .await;
    find_session(app, "server", "Made there").await;
    app.until_turns(1).await;
    app.until_editor().await;
    tell_the_rig("open");
    app.until_it("the end of the connection", |frame, cx| {
        server(frame, cx).is_some_and(|host| !host.is_connected())
    })
    .await;
    send(app, "Also this", &[say("Fine.")]).await;
    app.write(&prompt("And this", &[say("This, too.")]));
    app.click("send");
    tell_the_rig("sent");
    let expected = ["Also this", "And this"];
    let expected = expected.map(|prompt| (prompt.to_owned(), PendingMessageKind::Queued));
    app.until_pane("both prompts at the server", |pane, cx| {
        waiting_prompts(pane, cx) == expected
    })
    .await;
    tell_the_rig("arrived");
    app.until_turns(4).await;
    let all = app.look(asked);
    assert_eq!(all[1..], ["Look", "Also this", "And this"]);
}

async fn use_it_there(app: &mut Driver) {
    app.until_there("automations").await;
    open_page(app).await;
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

    // The question is gone long before the answer is there. The keys still come to where they belong.
    tell_the_rig("paused");
    until_told(app, "far").await;
    app.click(button(app, "remove", "Backups"));
    app.until_there("ok").await;
    app.wait(MOVE).await;
    app.click("ok");
    app.until_gone("automations").await;
    until_focus(app, "new-automation".into()).await;
}
