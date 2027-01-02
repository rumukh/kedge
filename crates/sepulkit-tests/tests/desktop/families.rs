//! Sessions that agents have started, below the ones of those agents, and several sessions that go at once.

use std::{
    process::Output,
    time::{Duration, Instant},
};

use gpui_kit::{App, Modifiers, point, px, test::TestWindowExt as _};
use sepulkit_desktop::{message::last_words, sessions::State, view::frame::Frame};
use sepulkit_link::{AGENT_MARK, SESSION_MARK};
use sepulkit_tests::script::{call, prompt, say};
use serde_json::json;

use crate::{
    driver::{Driver, Part, Test, play as play_with},
    rig::Rig,
    tests::{is_called, release, state_of, tell_the_rig},
};

pub const ALL: &[Test] = &[
    ("a_family_is_still_open_after_a_restart", || {
        let rig = with_a_family();
        Part::start(&rig, "families/open").finish();
        Part::start(&rig, "families/again").finish();
    }),
    ("nothing_moves_while_somebody_selects", || {
        let rig = with_a_family();
        let part = Part::start(&rig, "families/select");
        wake_the_old_one(&rig, "selects");
        part.finish();
    }),
    ("a_row_stays_below_the_mouse", || {
        let rig = with_a_family();
        let part = Part::start(&rig, "families/mouse");
        wake_the_old_one(&rig, "moves");
        part.finish();
    }),
    ("a_session_goes_with_everything_below_it", || {
        let rig = with_a_family();
        Part::start(&rig, "families/go").finish();
    }),
];

const OLD: &str = "Long ago";
const PLAN: &str = "Plan it";
const BELL: &str = "You can listen to audio. Is it a bell?";
const DRUM: &str = "You can listen to audio. Is it a drum?";
const CHECK: &str = "Look it up";
const OTHER: &str = "Something else";

/// From the one that's last in the list to the first one: an old session, one with three others below it, and one more.
fn with_a_family() -> Rig {
    let rig = Rig::with_host();
    start(&rig, None, "old", OLD);
    start(&rig, None, "plan", PLAN);
    start(&rig, Some("plan"), "bell", BELL);
    start(&rig, Some("plan"), "drum", DRUM);
    start(&rig, Some("drum"), "check", CHECK);
    start(&rig, None, "other", OTHER);
    rig
}

/// The user starts it, or the agent of this session. Returns when its own agent is done.
fn start(rig: &Rig, by: Option<&str>, id: &str, title: &str) {
    let mut command = rig.sepulkit(&["new", "--id", id, &prompt(title, &[say("Done.")])]);
    if let Some(by) = by {
        command.env(AGENT_MARK, "1").env(SESSION_MARK, by);
    }
    is_fine(&command.output().unwrap());
}

fn is_fine(done: &Output) {
    assert!(done.status.success(), "{done:?}");
}

/// The agent of the old session works again, until the part lets it go on.
fn wake_the_old_one(rig: &Rig, when: &str) {
    rig.wait_for_file(when);
    rig.hold("old");
    let steps = [call("run", json!({ "id": "old" })), say("Done.")];
    let mut command = rig.sepulkit(&["prompt", "old", &prompt("Again", &steps)]);
    is_fine(&command.output().unwrap());
}

/// Plays the part with this name.
pub fn play(part: &str) {
    match part {
        "families/open" => play_with(open),
        "families/again" => play_with(again),
        "families/select" => play_with(select),
        "families/mouse" => play_with(mouse),
        "families/go" => play_with(go),
        _ => panic!("nobody knows the part {part}"),
    }
}

/// The button that shows what's below the session in this row.
fn opener(row: usize) -> (&'static str, usize) {
    ("toggle-below", row)
}

fn session(row: usize) -> (&'static str, usize) {
    ("session", row)
}

/// What's in the list, from top to bottom, without what isn't painted yet. The first row has the name of the project.
fn names(app: &mut Driver) -> Vec<String> {
    let rows = 1..app.list().read_with(app.context(), |list, _| list.count());
    let rows: Vec<_> = rows.filter(|row| app.is_there(("name", *row))).collect();
    rows.iter().map(|row| app.label(("name", *row))).collect()
}

pub async fn until_names(app: &mut Driver, names: &[&str]) {
    let start = Instant::now();
    loop {
        let found = self::names(app);
        if found == names {
            return;
        }
        if start.elapsed() > app.patience {
            app.picture("trouble");
            panic!("{found:?} instead of {names:?}");
        }
        app.wait(Duration::from_millis(20)).await;
    }
}

const CLOSED: [&str; 3] = [OTHER, PLAN, OLD];

async fn until_shown(app: &mut Driver, title: &str) {
    app.until_pane(title, |pane, cx| is_called(pane, title, cx))
        .await;
}

/// The same, and the user has seen it. If they left before it was there, it would still be new.
async fn until_read(app: &mut Driver, title: &str) {
    until_shown(app, title).await;
    app.until_it("a session that was read", |frame, cx| {
        state_of(frame, title, cx) == Some(State::Quiet)
    })
    .await;
}

async fn open(app: &mut Driver) {
    until_names(app, &CLOSED).await;
    app.until_label(opener(2), "3 sessions below it: 3 are new")
        .await;
    assert!(!app.is_there(opener(1)) && !app.is_there(opener(3)));
    app.picture("closed");
    app.click(opener(2));
    until_names(app, &[OTHER, PLAN, DRUM, BELL, OLD]).await;
    assert_eq!(app.label(opener(2)), "Hide the 3 sessions below it");
    assert_eq!(app.label(opener(3)), "1 session below it: 1 is new");
    app.picture("open");
    // The keys go from row to row, whatever those are below.
    app.click(session(2));
    until_read(app, PLAN).await;
    app.press("ctrl-pagedown");
    until_read(app, DRUM).await;
    app.press("ctrl-pagedown");
    until_read(app, BELL).await;
    // One without a row is still the next one that's new.
    app.press("f8");
    until_read(app, OLD).await;
    app.press("f8");
    until_shown(app, CHECK).await;
    app.until_label(opener(3), "1 session below it").await;
    // A search finds each of them alone.
    app.press("ctrl-k");
    app.write("audio");
    app.until_gone(("head", 0_usize)).await;
    let found = [0_usize, 1].map(|row| app.label(("name", row)));
    assert_eq!(found, [DRUM, BELL]);
    assert!(app.is_there(("from-agent", 0_usize)));
    app.press("escape");
    app.press("escape");
    until_names(app, &[OTHER, PLAN, DRUM, BELL, OLD]).await;
}

async fn again(app: &mut Driver) {
    until_names(app, &[OTHER, PLAN, DRUM, BELL, OLD]).await;
    app.click(opener(2));
    until_names(app, &CLOSED).await;
    assert_eq!(app.label(opener(2)), "3 sessions below it");
}

/// How many the user has selected.
async fn until_selected(app: &mut Driver, number: usize) {
    app.until_label("selected", &format!("{number} selected"))
        .await;
}

async fn select(app: &mut Driver) {
    until_names(app, &CLOSED).await;
    let ctrl = app.window(|_, cx| Modifiers::secondary_key(cx));
    // A closed row stands for everything below it.
    app.click_with(ctrl, session(2));
    until_selected(app, 4).await;
    app.picture("closed");
    // The user has a look at another one before they decide, and nothing of what they've selected is lost.
    app.click(session(1));
    until_shown(app, OTHER).await;
    until_selected(app, 4).await;

    // The rest works with the keys, from there on.
    app.press_exactly("down");
    app.press_exactly("right");
    let open = [OTHER, PLAN, DRUM, BELL, OLD];
    until_names(app, &open).await;
    app.press_exactly("space");
    until_selected(app, 3).await;
    app.press_exactly("down");
    app.press_exactly("space");
    // That one is closed, so the one below it isn't selected any more either.
    until_selected(app, 1).await;
    app.picture("open");

    // Meanwhile, an agent begins to work. Its session goes to the top as soon as this is over.
    tell_the_rig("selects");
    app.until_it("an agent at work", |frame, cx| {
        state_of(frame, OLD, cx) == Some(State::Works)
    })
    .await;
    app.wait(Duration::from_millis(1_500)).await;
    assert_eq!(names(app), open);
    app.click_with(Modifiers::shift(), session(1));
    until_selected(app, 5).await;
    app.press_exactly("escape");
    app.until_gone("selected").await;
    until_names(app, &[OLD, OTHER, PLAN, DRUM, BELL]).await;
    release("old");
    app.until_it("its end", |frame, cx| {
        state_of(frame, OLD, cx) == Some(State::New)
    })
    .await;

    // Whoever presses Enter twice hasn't read the question.
    app.click(("session", 1_usize));
    until_shown(app, OLD).await;
    app.click_with(ctrl, session(1));
    app.click(("select", 5_usize));
    until_selected(app, 2).await;
    app.press_exactly("delete");
    app.until_dialog(true).await;
    app.picture("question");
    let said = app.question("Delete 2 sessions?");
    let gone = "Their conversations will be gone for good.";
    assert!(said.starts_with(gone), "{said}");
    app.press("enter");
    app.until_dialog(false).await;
    until_selected(app, 2).await;
    app.click("delete-selected");
    app.until_dialog(true).await;
    app.press("tab");
    app.press("enter");
    until_names(app, &[OTHER, PLAN, DRUM]).await;
    app.until_gone("selected").await;
    assert!(app.frame_now(|frame, _| frame.pane().is_none()));

    // What the user can take back doesn't need a question.
    app.click_with(ctrl, session(1));
    until_selected(app, 1).await;
    app.click("archive-selected");
    until_names(app, &[PLAN, DRUM]).await;
}

async fn mouse(app: &mut Driver) {
    until_names(app, &CLOSED).await;
    let place = app.window(|window, _| window.find(session(1)).bounds().center());
    tell_the_rig("moves");
    let is_at_work = |frame: &Frame, cx: &App| state_of(frame, OLD, cx) == Some(State::Works);
    let mut since = 0;
    while since < 20 {
        let step = px((since % 2) as f32);
        app.move_to(place + point(step, step));
        assert_eq!(names(app), CLOSED);
        app.wait(Duration::from_millis(50)).await;
        // It goes on for another second.
        since += usize::from(app.frame_now(is_at_work));
    }
    until_names(app, &[OLD, OTHER, PLAN]).await;
    release("old");
}

/// Menus move for a moment when they come and go.
const MOVE: Duration = Duration::from_millis(400);

/// What's next to go, in the menu of a session and in the one of what's left over.
const ARCHIVE: usize = 3;
const ARCHIVE_BELOW: usize = 4;
pub const DELETE: usize = 5;
const DELETE_ALL: usize = 4;

async fn go(app: &mut Driver) {
    until_names(app, &CLOSED).await;
    app.choose_in_menu(session(2), ARCHIVE).await;
    app.until_dialog(true).await;
    let title = format!("Archive “{PLAN}” and the 3 sessions below it?");
    let said = app.question(&title);
    assert!(said.contains("take them back from there"), "{said}");
    // It stays as long as something below it does, and the rest can follow.
    app.click("only-this");
    app.until_there(("in-archive", 2_usize)).await;
    assert_eq!(names(app), CLOSED);
    app.picture("archived");
    app.choose_in_menu(session(2), ARCHIVE_BELOW).await;
    until_names(app, &[OTHER, OLD]).await;
    app.press("f8");
    until_shown(app, OLD).await;

    // The archive has the same rows, and the same menu brings them back.
    let list = app.list();
    app.window(|_, cx| list.update(cx, |list, cx| list.show_archived(true, cx)));
    until_names(app, &[PLAN]).await;
    app.until_label(opener(1), "3 sessions below it: 3 are new")
        .await;
    app.choose_in_menu(session(1), ARCHIVE).await;
    app.until_dialog(true).await;
    app.click("ok");
    app.until_gone(("name", 1_usize)).await;
    app.window(|_, cx| list.update(cx, |list, cx| list.show_archived(false, cx)));
    until_names(app, &CLOSED).await;

    app.choose_in_menu(session(2), DELETE).await;
    app.until_dialog(true).await;
    app.picture("family");
    let title = format!("Delete “{PLAN}” and the 3 sessions below it?");
    app.question(&title);
    // Enter never does any of it by accident.
    app.press("enter");
    app.until_dialog(false).await;
    app.wait(MOVE).await;
    assert_eq!(names(app), CLOSED);
    app.choose_in_menu(session(2), DELETE).await;
    app.until_dialog(true).await;
    app.click("only-this");
    until_names(app, &[OTHER, "Left over from deleted sessions", OLD]).await;
    let about = format!(
        "3 sessions that were started by the agent of “{PLAN}”, which was deleted: 3 are new"
    );
    assert_eq!(app.label(opener(2)), about);
    app.click(("lost", 2_usize));
    let open = [OTHER, "Left over from deleted sessions", DRUM, BELL, OLD];
    until_names(app, &open).await;
    app.picture("left-over");
    app.choose_in_menu(("lost", 2_usize), DELETE_ALL).await;
    app.until_dialog(true).await;
    app.question("Delete 3 sessions?");
    app.press("tab");
    app.press("enter");
    until_names(app, &[OTHER, OLD]).await;
    // The others are as they were.
    app.click(session(1));
    until_shown(app, OTHER).await;
    app.until_chat("its answer", |chat| {
        last_words(chat).as_deref() == Some("Done.")
    })
    .await;
}
