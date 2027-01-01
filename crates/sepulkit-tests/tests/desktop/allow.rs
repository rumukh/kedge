//! "Allow all": whoever is tired of saying yes says it once.

use std::{path::PathBuf, time::Duration};

use gpui_kit::{App, MouseButton, test::TestWindowExt as _};
use sepulkit_desktop::{
    folder::Folder,
    host::is_asking,
    settings::Appearance,
    view::{change_settings, frame::Frame},
};
use sepulkit_link::{
    devices::Rights,
    extension::{ALLOW_ALL, AllowAll},
};
use sepulkit_tests::script::{Step, call, say};
use serde_json::{Value, json};

use crate::{
    devices::{find, make_session, server, with_server},
    driver::{Driver, Part, Test, pictures, play as play_with},
    pair::Weather,
    rig::{Rig, Talk, calls},
    tests::{choose_folder, is_called, project, send, state_of, tell_the_rig, until_told},
};

pub const ALL: &[Test] = &[
    ("everything_is_allowed_from_a_question_on", || {
        let rig = Rig::with_host();
        Part::start(&rig, "allow/session").finish();
        for call in ["1", "2", "3", "4", "5", "6"] {
            assert_eq!(rig.ledger()[call], (1, 1), "{call}");
        }
    }),
    ("everything_is_allowed_in_all_sessions", || {
        let rig = Rig::with_host();
        Part::start(&rig, "allow/everywhere").finish();
        for call in ["1", "2", "3", "4", "5"] {
            assert_eq!(rig.ledger()[call], (1, 1), "{call}");
        }
    }),
    ("everything_is_allowed_on_another_device", || {
        with_server(Rights::Full, async |pair| {
            let mut owner = pair.server.client().await;
            make_session(&mut owner, &pair.server, "Made there").await;
            Part::start(&pair.laptop, "allow/there").finish();
            for call in ["1", "2", "3"] {
                assert_eq!(pair.server.ledger()[call], (1, 1), "{call}");
            }
            assert!(pair.laptop.ledger().is_empty());
        });
    }),
    ("allow_all_does_not_count_after_a_no", || {
        with_server(Rights::Full, async |pair| {
            let mut owner = pair.server.client().await;
            make_session(&mut owner, &pair.server, "Made there").await;
            let part = Part::start(&pair.laptop, "allow/late");
            pair.laptop.wait_for_file("asks");
            let session = owner.list().await[0].resource.clone();
            let talk = Talk::named(session.rsplit('/').next().unwrap());
            let question = owner.question(&talk).await;
            // Nobody in the window knows yet that nothing gets through any more.
            pair.line.set(Weather::Gone);
            std::fs::write(pair.laptop.place.folder.join("gone"), "").unwrap();
            pair.laptop.wait_for_file("clicked");
            owner.answer(&talk, &question, false, None).await.unwrap();
            pair.line.set(Weather::Fine);
            part.finish();
            assert_eq!(pair.server.ledger().get("1"), None);
        });
    }),
    ("trust_does_not_wait_for_a_device", || {
        with_server(Rights::Full, async |pair| {
            let mut owner = pair.server.client().await;
            make_session(&mut owner, &pair.server, "Made there").await;
            let part = Part::start(&pair.laptop, "allow/trust");
            let folder = &pair.laptop.place.folder;
            pair.laptop.wait_for_file("open");
            // Nobody in the window knows yet that nothing gets through any more.
            pair.line.forget();
            pair.line.set(Weather::Gone);
            std::fs::write(folder.join("gone"), "").unwrap();
            pair.laptop.wait_for_file("heard");
            pair.line.set(Weather::Fine);
            pair.laptop.wait_for_file("trusted");
            pair.line.forget();
            std::fs::write(folder.join("gone-again"), "").unwrap();
            part.finish();
        });
    }),
    ("whoever_only_watches_sees_that_nothing_asks", || {
        with_server(Rights::ViewOnly, async |pair| {
            let mut owner = pair.server.client().await;
            make_session(&mut owner, &pair.server, "Watch me").await;
            let part = Part::start(&pair.laptop, "allow/watch");
            pair.laptop.wait_for_file("asks");
            let params = AllowAll {
                channel: owner.list().await[0].resource.clone(),
                on: Some(true),
                call: None,
                for_all_runs: false,
            };
            let allowed = owner.client.request::<Value>(ALLOW_ALL, params);
            allowed.await.unwrap();
            std::fs::write(pair.laptop.place.folder.join("allowed"), "").unwrap();
            part.finish();
        });
    }),
];

pub fn play(part: &str) {
    match part {
        "allow/session" => play_with(in_a_session),
        "allow/everywhere" => play_with(in_all_sessions),
        "allow/there" => play_with(on_another_device),
        "allow/late" => play_with(too_late),
        "allow/trust" => play_with(trust_there),
        "allow/watch" => play_with(only_watched),
        _ => panic!("nobody knows the part {part}"),
    }
}

/// Menus and dialogs move for a moment when they come and go.
const MOVE: Duration = Duration::from_millis(400);

const ALLOW: &str = "Allow all";
const ASK: &str = "Asks before changes";
const TRUST: &str = "Trusted";

/// The switch in the settings.
fn switch(host: usize, is_on: bool) -> (&'static str, usize) {
    let ids = ["allow-all-0", "allow-all-1"];
    (ids[host], usize::from(is_on))
}

/// A call that asks, also in a folder that's trusted.
fn asks(id: &str) -> Step {
    call("run", json!({ "id": id, "ask": true }))
}

/// Light and dark. After that, the buttons of a question have to wait again.
async fn picture(app: &mut Driver, name: &str) {
    if pictures().is_none() {
        return;
    }
    for (look, appearance) in [("light", Appearance::Light), ("dark", Appearance::Dark)] {
        app.window(|_, cx| change_settings(cx, |settings| settings.appearance = appearance));
        app.wait(MOVE).await;
        app.picture(&format!("{name}-{look}"));
    }
}

/// The first session, in a folder that the user doesn't trust.
async fn begin(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    choose_folder(app).await;
    app.until_there("ask").await;
    app.click("ask");
    app.until_editor().await;
}

async fn until_asked(app: &mut Driver) {
    app.until_pane("a question", |pane, cx| pane.is_asking(cx))
        .await;
}

/// Waits until this is below the prompt.
async fn until_says(app: &mut Driver, text: &str) {
    app.until_label("trust", text).await;
}

/// Opens the menu below the prompt, and takes the entry at this place.
async fn choose(app: &mut Driver, place: usize, name: &str) {
    app.click("trust");
    app.wait(MOVE).await;
    picture(app, name).await;
    for _ in 0..=place {
        app.press("down");
    }
    app.press("enter");
}

/// Finds a command in the list of all of them.
async fn run(app: &mut Driver, command: &str) {
    app.press("f1");
    app.until_there(("choice", 0_usize)).await;
    app.write(command);
    app.press("enter");
    app.until_gone(("choice", 0_usize)).await;
}

async fn in_a_session(app: &mut Driver) {
    begin(app).await;
    send(app, "Tidy up", &[asks("1"), asks("2"), say("It's tidy.")]).await;
    until_asked(app).await;
    until_says(app, ASK).await;
    app.until_there("allow-all").await;
    picture(app, "question").await;
    app.hover("allow-all");
    app.wait(MOVE * 3).await;
    app.picture("tip");
    app.until_enabled("allow-all").await;
    app.click("allow-all");
    // The second one doesn't ask any more.
    app.until_turns(1).await;
    until_says(app, ALLOW).await;
    app.assert_visible("trust");
    picture(app, "on").await;

    // Below the prompt, it's also how to get back.
    choose(app, 0, "menu").await;
    until_says(app, ASK).await;
    // The second click of a double click doesn't choose anything.
    app.click("trust");
    app.wait(MOVE).await;
    let button = app.window(|window, _| window.find("trust").bounds().center());
    app.click_at(button, MouseButton::Left, 2);
    app.wait(MOVE).await;
    send(app, "Once more", &[asks("3"), asks("4"), say("Done.")]).await;
    until_asked(app).await;
    until_says(app, ASK).await;
    app.answer_with("alt-a").await;
    app.until_turns(2).await;
    until_says(app, ALLOW).await;

    // Each of it is a command, too. The list of them may be above the question.
    run(app, "Ask again in this").await;
    until_says(app, ASK).await;
    send(app, "And again", &[asks("5"), say("Done.")]).await;
    until_asked(app).await;
    run(app, "Allow all in this").await;
    app.until_turns(3).await;
    until_says(app, ALLOW).await;

    // Whoever trusts the folder is asked before what can't be undone.
    choose(app, 1, "menu-again").await;
    until_says(app, TRUST).await;
    // If they also trust one above it, they hear why it stays like that when they take it back.
    let link = app.frame_now(|frame, cx| frame.hosts().read(cx).here().link.clone());
    let project = PathBuf::from(project());
    let above = Folder::from_path(project.parent().unwrap());
    link.trust(&above, true).await.unwrap();
    assert!(!app.is_there(("hide", 0_usize)));
    choose(app, 0, "menu-with-another").await;
    app.until_there(("hide", 0_usize)).await;
    app.picture("still-trusted");
    app.until_it("one folder less", |frame, cx| {
        let about = frame.hosts().read(cx).here().about.as_ref();
        about.is_some_and(|about| about.trusted_folders.len() == 1)
    })
    .await;
    until_says(app, TRUST).await;
    // If nothing is asked, the key only counts from now on.
    app.press("alt-a");
    until_says(app, ALLOW).await;
    send(app, "The last one", &[asks("6"), say("Done.")]).await;
    app.until_turns(4).await;
}

async fn in_all_sessions(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    let allows_all = |frame: &Frame, cx: &App| frame.hosts().read(cx).here().allows_all();
    app.press("ctrl-,");
    app.until_there(switch(0, true)).await;
    app.wait(MOVE).await;
    picture(app, "settings-off").await;
    app.click(switch(0, true));
    app.until_it("the switch", allows_all).await;
    picture(app, "settings").await;
    app.press("escape");
    app.until_dialog(false).await;

    // Whether what's in a folder can be trusted is another question.
    choose_folder(app).await;
    app.until_there("ask").await;
    picture(app, "page").await;
    app.click("ask");
    app.until_editor().await;
    assert!(app.is_there("allows-all"));
    send(app, "Tidy up", &[asks("1"), say("It's tidy.")]).await;
    app.until_turns(1).await;
    until_says(app, ALLOW).await;

    // One session can be different.
    choose(app, 0, "menu").await;
    until_says(app, ASK).await;
    send(app, "Ask me", &[asks("2"), say("Done.")]).await;
    until_asked(app).await;
    app.until_enabled("allow-all").await;
    app.answer(true).await;
    app.until_turns(2).await;
    assert!(app.frame_now(allows_all));
    // Whoever takes that back wants it to be like all others.
    choose(app, 2, "menu-of-another").await;
    until_says(app, ALLOW).await;
    // The same goes for the button in a question.
    choose(app, 0, "menu-once-more").await;
    until_says(app, ASK).await;
    send(app, "Ask me again", &[asks("5"), say("Done.")]).await;
    until_asked(app).await;
    app.until_enabled("allow-all").await;
    app.click("allow-all");
    app.until_turns(3).await;
    until_says(app, ALLOW).await;

    // Off means that everything asks again. It's also off where somebody has allowed all once more.
    app.press("ctrl-n");
    app.press("enter");
    app.until_there("ask").await;
    app.click("ask");
    app.until_editor().await;
    send(app, "Another one", &[asks("3"), say("Done.")]).await;
    app.until_turns(1).await;
    app.press("alt-a");
    app.press("ctrl-,");
    app.until_there(switch(0, false)).await;
    app.wait(MOVE).await;
    app.click(switch(0, false));
    app.until_it("the switch", |frame, cx| !allows_all(frame, cx))
        .await;
    app.press("escape");
    app.until_dialog(false).await;
    until_says(app, ASK).await;
    send(app, "Ask me", &[asks("4"), say("Done.")]).await;
    until_asked(app).await;
    app.answer(true).await;
    app.until_turns(2).await;
    app.press("ctrl-tab");
    app.until_pane("the first session", |pane, cx| {
        is_called(pane, "Tidy up", cx)
    })
    .await;
    until_says(app, ASK).await;
}

async fn on_another_device(app: &mut Driver) {
    app.until_it("the session of the server", |frame, cx| {
        state_of(frame, "Made there", cx).is_some()
    })
    .await;
    find(app, "server", "Made there").await;
    app.until_turns(1).await;
    send(app, "Tidy up", &[asks("1"), asks("2"), say("It's tidy.")]).await;
    until_asked(app).await;
    app.until_there("allow-all").await;
    picture(app, "question").await;
    app.until_enabled("allow-all").await;
    app.click("allow-all");
    app.until_turns(2).await;
    until_says(app, ALLOW).await;
    choose(app, 0, "menu").await;
    until_says(app, ASK).await;

    // Each device has a switch of its own.
    let allows_all = |frame: &Frame, cx: &App| {
        let here = frame.hosts().read(cx).here().allows_all();
        (here, server(frame, cx).is_some_and(|it| it.allows_all()))
    };
    app.press("ctrl-,");
    app.until_there(switch(1, true)).await;
    app.wait(MOVE).await;
    app.click(switch(1, true));
    app.until_it("the switch of the server", |frame, cx| {
        allows_all(frame, cx) == (false, true)
    })
    .await;
    picture(app, "settings").await;
    app.press("escape");
    app.until_dialog(false).await;
    until_says(app, ALLOW).await;
    send(app, "Once more", &[asks("3"), say("Done.")]).await;
    app.until_turns(3).await;
}

/// They click here, and then they say no at the other device. That's what counts there.
async fn too_late(app: &mut Driver) {
    app.until_it("the session of the server", |frame, cx| {
        state_of(frame, "Made there", cx).is_some()
    })
    .await;
    find(app, "server", "Made there").await;
    app.until_turns(1).await;
    send(app, "Tidy up", &[asks("1"), asks("2"), say("It's tidy.")]).await;
    until_asked(app).await;
    app.until_enabled("allow-all").await;
    tell_the_rig("asks");
    until_told(app, "gone").await;
    app.click("allow-all");
    tell_the_rig("clicked");
    app.until_chat("the second question", |chat| {
        let turn = chat.active_turn.as_ref();
        let calls = turn.map(|turn| calls(&turn.response_parts).count());
        calls == Some(2) && is_asking(chat)
    })
    .await;
    until_says(app, ASK).await;
    app.answer(true).await;
    app.until_turns(2).await;
    until_says(app, ASK).await;
}

/// If nothing gets through, more only counts right away, and less as soon as it can.
async fn trust_there(app: &mut Driver) {
    app.until_it("the session of the server", |frame, cx| {
        state_of(frame, "Made there", cx).is_some()
    })
    .await;
    find(app, "server", "Made there").await;
    app.until_turns(1).await;
    choose(app, 2, "menu").await;
    until_says(app, ALLOW).await;
    tell_the_rig("open");
    until_told(app, "gone").await;
    choose(app, 1, "menu").await;
    app.until_there(("hide", 0_usize)).await;
    app.picture("lost");
    tell_the_rig("heard");
    // Whatever has waited goes out before this.
    let link = app.frame_now(|frame, cx| server(frame, cx).unwrap().link.clone());
    let another = Folder::new(project());
    link.trust(&another, false).await.unwrap();
    link.arrived().await;
    // Trust hasn't got there, but there are questions again.
    until_says(app, ASK).await;
    choose(app, 1, "menu").await;
    until_says(app, TRUST).await;
    tell_the_rig("trusted");
    until_told(app, "gone-again").await;
    choose(app, 0, "menu").await;
    until_says(app, ASK).await;
}

async fn only_watched(app: &mut Driver) {
    app.until_it("the session of the server", |frame, cx| {
        state_of(frame, "Watch me", cx).is_some()
    })
    .await;
    find(app, "server", "Watch me").await;
    app.until_turns(1).await;
    app.until_there("asks").await;
    tell_the_rig("asks");
    until_told(app, "allowed").await;
    app.until_there("allows-all").await;
    picture(app, "on").await;
    // They can't change it, neither with a key nor in the settings.
    app.press("alt-a");
    app.press("ctrl-,");
    app.until_there(switch(0, true)).await;
    assert!(!app.is_there(switch(1, true)));
}
