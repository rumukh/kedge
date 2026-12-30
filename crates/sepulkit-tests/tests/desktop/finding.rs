//! Looking for a text in a conversation of which only the end is loaded, here and on another device.

use std::{
    fs,
    time::{Duration, Instant},
};

use sepulkit_link::devices::Rights;
use sepulkit_tests::script::{call, prompt, say};
use serde_json::json;

use crate::{
    copilot::Copilot,
    devices::{find, in_the_background, with_server},
    driver::{Driver, Part, Test, play as play_with},
    extensions::{TODO, choose_in_list, publish, transcript, until_panel},
    rig::Rig,
    tests::{draft, start, state_of},
};

pub const PART: &str = "finding";
pub const LONG_PART: &str = "finding/long";
pub const PANEL_PART: &str = "finding/panel";

/// More turns than the window keeps in the background.
const LONG: usize = 150;

pub const ALL: &[Test] = &[
    ("a_text_is_found_wherever_it_is", || {
        in_the_background(async || {
            let rig = Rig::with_host();
            make_session(&rig).await;
            Part::start(&rig, PART).finish();
        });
    }),
    ("a_text_is_found_on_another_device", || {
        with_server(Rights::ViewOnly, async |pair| {
            make_session(&pair.server).await;
            Part::start(&pair.laptop, PART).finish();
        });
    }),
    ("a_text_is_found_beside_a_panel", || {
        let rig = Rig::with_extensions();
        rig.file("todo.ts", TODO);
        rig.start_host();
        Part::start(&rig, PANEL_PART).finish();
    }),
    (
        "a_long_session_is_only_there_as_long_as_somebody_needs_it",
        || {
            let copilot = Copilot::new();
            let rig = Rig::with_copilot(copilot.home());
            write_long_session(&copilot, &rig);
            rig.start_host();
            Part::start(&rig, LONG_PART).finish();
        },
    ),
];

fn write_long_session(copilot: &Copilot, rig: &Rig) {
    let mut log = copilot.session(1);
    let folder = rig.project();
    let about = format!(
        "id: {}\ncwd: {}\nclient_name: github/cli\nname: The long one\n",
        log.id,
        folder.display()
    );
    fs::write(log.folder.join("workspace.yaml"), about).unwrap();
    for number in 0..LONG {
        log.prompt(&format!("Question {number}"));
        log.reply(&format!("Answer {number}."));
    }
}

/// The pearl is in its first turn, in an output that's too long for the state of the chat.
async fn make_session(rig: &Rig) {
    let sea = (1..=300).map(|line| match line {
        150 => "Here's a pearl.\n".to_owned(),
        _ => format!("Only water in line {line}.\n"),
    });
    rig.file("sea.txt", &sea.collect::<String>());
    let mut client = rig.client().await;
    let talk = client.new_session(rig).await;
    let read = call("read", json!({ "path": "sea.txt" }));
    let first = prompt("Read it", &[read, say("I've read it.")]);
    client.ask(&talk, &first).await;
    for number in 1..=14 {
        let answer = say(&format!("Answer {number}."));
        client.ask(&talk, &prompt("Go on", &[answer])).await;
    }
}

pub fn play() {
    play_with(find_a_pearl);
}

pub fn play_long() {
    play_with(leave_a_long_session);
}

pub fn play_beside_a_panel() {
    play_with(find_beside_a_panel);
}

/// Waits until the field says this.
async fn until_found(app: &mut Driver, text: &str) {
    let start = Instant::now();
    loop {
        let says = app.is_there("found").then(|| app.label("found"));
        if says.as_deref() == Some(text) {
            return;
        }
        assert!(start.elapsed() < app.patience, "{text}: {says:?}");
        app.wait(Duration::from_millis(5)).await;
    }
}

/// The search loads all of its turns. That's a lot of memory for something that nobody looks at.
async fn leave_a_long_session(app: &mut Driver) {
    const TITLE: &str = "The long one";
    let leave = async |app: &mut Driver| {
        app.press("ctrl-n");
        app.until_pane("a new page", |pane, _| pane.is_new()).await;
    };
    app.until_it("the session", |frame, cx| {
        state_of(frame, TITLE, cx).is_some()
    })
    .await;
    find(app, "long", TITLE).await;
    app.until_turns(10).await;
    app.press("ctrl-f");
    app.write("answer 3.");
    until_found(app, "1 of 1").await;
    app.press("escape");
    app.until_gone("found").await;

    // Whoever reads something in the middle finds it again.
    let place = app.look(|pane, cx| pane.place(cx)).flatten();
    leave(app).await;
    find(app, "long", TITLE).await;
    app.until_turns(LONG).await;
    assert_eq!(app.look(|pane, cx| pane.place(cx)).flatten(), place);
    app.press("f6");
    app.press("end");
    app.until_pane("the end", |pane, cx| pane.place(cx) == Some(None))
        .await;
    leave(app).await;
    find(app, "long", TITLE).await;
    app.until_turns(10).await;
}

/// The keys go back to the panel after a search.
async fn find_beside_a_panel(app: &mut Driver) {
    start(app).await;
    let answer = say("Your list is at the side. It's a pearl.");
    let script = [publish("todo.ts"), answer];
    app.write(&prompt("Make a todo list", &script));
    app.press("enter");
    until_panel(app, Some("0 open")).await;
    app.until_turns(1).await;
    app.click_label("New todo");
    app.type_in("Buy");
    app.press("ctrl-f");
    app.write("pearl");
    until_found(app, "1 of 2").await;
    app.press("enter");
    until_found(app, "2 of 2").await;
    app.press("escape");
    app.until_gone("found").await;
    app.type_in(" milk");
    app.press("enter");
    until_panel(app, Some("1 open")).await;
    app.press("f3");
    until_found(app, "1 of 2").await;
    app.type_in("Call mum");
    app.press("enter");
    until_panel(app, Some("2 open")).await;
    app.picture("light");

    // A dialog has the keys for itself.
    app.press("ctrl-,");
    app.until_dialog(true).await;
    app.click_label("Dark");
    app.press("escape");
    app.until_dialog(false).await;
    until_found(app, "1 of 2").await;
    app.picture("dark");
}

async fn find_a_pearl(app: &mut Driver) {
    app.until_it("the session", |frame, cx| {
        state_of(frame, "Read it", cx).is_some()
    })
    .await;
    find(app, "read it", "Read it").await;
    app.until_turns(10).await;
    app.press("ctrl-f");
    app.write("PEARL");
    until_found(app, "1 of 1").await;
    app.until_pane("the pearl", |pane, cx| {
        let rows = transcript(pane, cx);
        rows.iter().any(|row| row.contains("Here's a pearl."))
    })
    .await;
    app.picture("a-pearl");

    // What's in the field is selected, and the next text is looked for from here on. The prompts have
    // these words, too, because they tell the model what to say.
    app.press("ctrl-f");
    app.write("answer 1");
    until_found(app, "1 of 12").await;
    app.press("enter");
    until_found(app, "2 of 12").await;
    app.press("shift-enter");
    app.press("shift-f3");
    until_found(app, "12 of 12").await;
    app.picture("the-last-answer");
    let place = app.look(|pane, cx| pane.place(cx)).flatten();
    app.press("escape");
    app.until_gone("found").await;
    assert_eq!(app.look(|pane, cx| pane.place(cx)).flatten(), place);

    // F3 goes on from there, and leaves the keys where they are.
    app.press("shift-f3");
    until_found(app, "11 of 12").await;
    let can_write = app.look(|pane, cx| pane.can_write(cx));
    if can_write {
        app.until_editor().await;
        app.write("Hello");
        assert_eq!(app.look(draft), "Hello");
    }
    app.press("escape");
    app.until_gone("found").await;

    // There are more ways to get there, and then the field has the keys, too.
    choose_in_list(app, "find in the conversation");
    app.write("nowhere");
    until_found(app, "Nothing found").await;
    app.picture("nothing");
    app.press("escape");
    app.until_gone("found").await;
    app.click("session-menu");
    app.press("down");
    app.picture("menu");
    app.press("enter");
    app.write("pearl");
    until_found(app, "1 of 1").await;
    app.press("escape");
    app.until_gone("found").await;
    if can_write {
        app.until_editor().await;
    }
}
