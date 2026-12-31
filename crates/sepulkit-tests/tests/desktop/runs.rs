//! The runs of an automation in the list of sessions, after nobody has looked at them for a while.

use std::time::Duration;

use gpui_kit::App;
use sepulkit_desktop::{
    message::last_words,
    sessions::{Entry, State},
    view::frame::Frame,
};
use sepulkit_tests::script::{Step, call, prompt, say};
use serde_json::json;

use crate::{
    automations::{add, sepulkit},
    driver::{Driver, Part, Test, play as play_with},
    rig::Rig,
    tests::{release, send, tell_the_rig},
};

pub const ALL: &[Test] = &[
    ("runs_that_nobody_has_read_are_one_row", || {
        let rig = Rig::with_host();
        add_automation(&rig, "Backups");
        run(&rig, "Backups", "All of them are there.");
        add_news(&rig);
        Part::start(&rig, "runs/read").finish();
    }),
    ("all_runs_in_a_row_can_be_read_or_archived_at_once", || {
        let rig = Rig::with_host();
        add_news(&rig);
        let part = Part::start(&rig, "runs/all");
        rig.wait_for_file("read");
        rig.hold("look");
        let look = call("run", json!({ "id": "look" }));
        say_next(&rig, "News", &[look, say("Four new issues.")]);
        sepulkit(&rig, &["run", "News", "--no-wait"]);
        part.finish();
    }),
];

fn add_automation(rig: &Rig, name: &str) {
    add(rig, &[name, "--when", "every weekday at 9:00", "Look"]);
}

/// One with three runs.
fn add_news(rig: &Rig) {
    add_automation(rig, "News");
    for count in ["One new issue.", "Two new issues.", "Three new issues."] {
        run(rig, "News", count);
    }
}

/// What the agent of the next run does.
fn say_next(rig: &Rig, name: &str, steps: &[Step]) {
    sepulkit(rig, &["change", name, &prompt(name, steps)]);
}

/// Runs it once, and this is what comes of it.
fn run(rig: &Rig, name: &str, result: &str) {
    say_next(rig, name, &[say(result)]);
    sepulkit(rig, &["run", name]);
}

/// Plays the part with this name.
pub fn play(part: &str) {
    match part {
        "runs/read" => play_with(read_them),
        "runs/all" => play_with(clear_up),
        _ => panic!("nobody knows the part {part}"),
    }
}

/// Menus move for a moment when they come and go, and the second click of two comes within this time.
const MOVE: Duration = Duration::from_millis(400);

/// The row of the news is below the name of the project, and so is its button.
const NEWS: (&str, usize) = ("runs", 1);
const BUTTON: (&str, usize) = ("toggle-runs", 1);

/// What has come of the run in this row.
fn result(row: usize) -> (&'static str, usize) {
    ("result", row)
}

/// Waits until this is the answer on the screen.
async fn until_shown(app: &mut Driver, answer: &str) {
    app.until_chat(answer, |chat| last_words(chat).as_deref() == Some(answer))
        .await;
}

async fn read_them(app: &mut Driver) {
    app.until_label(BUTTON, "Show all runs, 3 new").await;
    app.until_label(result(1), "Three new issues.").await;
    // This one is alone.
    assert_eq!(app.label(result(2)), "All of them are there.");
    assert!(!app.is_there(("toggle-runs", 2_usize)) && app.is_there(("automatic", 2_usize)));
    app.picture("unread");
    // Whoever only wants to see what's new sees the same two rows.
    let only_new = ("only", 2_usize);
    app.click(only_new);
    app.until_label(("toggle-runs", 0_usize), "Show all runs, 3 new")
        .await;
    assert_eq!(app.label(result(1)), "All of them are there.");
    assert!(!app.is_there(result(2)));
    app.picture("only-new");
    app.click(only_new);
    app.until_there(BUTTON).await;
    // Without the list, a button counts them in the same way.
    app.press("ctrl-shift-l");
    app.until_label("urgent", "2 new").await;
    app.press("ctrl-shift-l");

    // Whoever has waited longest comes first.
    app.press("f8");
    until_shown(app, "All of them are there.").await;
    app.press("f8");
    until_shown(app, "One new issue.").await;
    app.until_label(BUTTON, "Show all runs, 2 new").await;
    app.picture("one-of-them");
    // From there, the keys go on as from any other row.
    app.press("ctrl-pagedown");
    until_shown(app, "All of them are there.").await;
    app.press("ctrl-pageup");
    until_shown(app, "Three new issues.").await;
    app.until_label(BUTTON, "Show all runs, 1 new").await;

    // Each click leads to the next new one, but the second click of two doesn't.
    app.click_again(NEWS);
    app.wait(MOVE).await;
    assert_eq!(app.label(BUTTON), "Show all runs, 1 new");
    app.click(NEWS);
    until_shown(app, "Two new issues.").await;
    app.until_label(BUTTON, "Show all runs").await;
    assert_eq!(app.label(result(1)), "Three new issues.");

    app.click(BUTTON);
    app.until_label(BUTTON, "Hide the others").await;
    let all = [2, 3, 4, 5].map(|row| app.label(result(row)));
    let expected = [
        "Three new issues.",
        "Two new issues.",
        "One new issue.",
        "All of them are there.",
    ];
    assert_eq!(all, expected);
    app.picture("open");
    app.press("ctrl-pagedown");
    until_shown(app, "One new issue.").await;
    app.click(("session", 2_usize));
    until_shown(app, "Three new issues.").await;
    app.press("ctrl-pageup");
    app.press("ctrl-pagedown");
    until_shown(app, "Two new issues.").await;
    app.click(BUTTON);
    app.until_gone(result(3)).await;
    assert_eq!(app.label(BUTTON), "Show all runs");

    // Whoever goes on with one of them has a session like any other, and it moves up.
    app.until_editor().await;
    send(app, "Which ones?", &[say("The latest two.")]).await;
    app.until_turns(2).await;
    app.until_there(("toggle-runs", 2_usize)).await;
    assert!(app.is_there(("automatic", 1_usize)) && !app.is_there(result(1)));
    app.picture("taken");
}

/// Everything that's in the list.
fn listed(frame: &Frame, cx: &App) -> Vec<Entry> {
    let entries = frame.hosts().read(cx).entries();
    entries.filter(|entry| entry.is_listed()).cloned().collect()
}

/// They aren't open while this happens.
async fn clear_up(app: &mut Driver) {
    app.until_label(BUTTON, "Show all runs, 3 new").await;

    app.choose_in_menu(NEWS, 0).await;
    app.until_label(BUTTON, "Hide the others, 3 new").await;
    app.wait(MOVE).await;
    app.choose_in_menu(NEWS, 0).await;
    app.until_label(BUTTON, "Show all runs, 3 new").await;
    app.wait(MOVE).await;
    app.choose_in_menu(NEWS, 1).await;
    app.until_label(BUTTON, "Show all runs").await;
    let are_read = app.frame_now(|frame, cx| listed(frame, cx).iter().all(|it| it.is_read));
    assert!(are_read);
    app.picture("read");

    // When the next run begins, the last one goes into the archive by itself.
    tell_the_rig("read");
    app.until_it("a run at work", |frame, cx| {
        let all = listed(frame, cx);
        all.len() == 3 && all.iter().any(|it| it.state == State::Works)
    })
    .await;
    app.until_label(result(1), "Two new issues.").await;
    app.picture("works");
    app.choose_in_menu(NEWS, 1).await;
    app.until_it("only one run", |frame, cx| listed(frame, cx).len() == 1)
        .await;
    let left = app.frame_now(|frame, cx| listed(frame, cx).remove(0));
    assert!(left.state == State::Works && !left.is_archived);
    // It goes on, and has a row like any other session.
    release("look");
    app.until_label(result(1), "Four new issues.").await;
    assert!(app.is_there(("automatic", 1_usize)) && !app.is_there(BUTTON));
    app.picture("alone");
    // In the archive, it doesn't need anybody any more, although it's still new.
    app.choose_in_menu(("session", 1_usize), 3).await;
    app.until_it("an empty list", |frame, cx| listed(frame, cx).is_empty())
        .await;
    app.press("f8");
    app.wait(MOVE).await;
    assert!(app.frame_now(|frame, _| frame.pane().is_none()));
}
