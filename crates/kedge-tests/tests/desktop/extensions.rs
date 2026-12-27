//! Extensions in the window: an agent makes one, and the user has it at once.

use std::{ops::Range, time::Duration};

use gpui_kit::{App, test::TestWindowExt as _};
use kedge_desktop::view::frame::Frame;
use kedge_panels::PanelName;
use kedge_tests::script::{Step, call, prompt, say};
use kedge_transcript::document::Content;
use serde_json::json;

use crate::{
    driver::{Driver, Part as Process, play as play_with},
    rig::Rig,
    tests::start,
};

const TODO: &str = include_str!("../../../kedge-extensions/api/examples/todo.ts");
const GALLERY: &str = include_str!("gallery.ts");

pub fn a_panel_comes_and_works() {
    let rig = Rig::with_extensions();
    rig.file("todo.ts", TODO);
    rig.start_host();
    Process::start(&rig, "extensions/panel").finish();
}

/// Everything that a panel can have.
pub fn a_panel_can_have_all_kinds_of_parts() {
    let rig = Rig::with_extensions();
    rig.file("gallery.ts", GALLERY);
    rig.start_host();
    Process::start(&rig, "extensions/gallery").finish();
}

pub fn play(part: &str) {
    match part {
        "extensions/panel" => play_with(panel),
        "extensions/gallery" => play_with(gallery),
        _ => panic!("nobody knows the part {part}"),
    }
}

fn publish(file: &str) -> Step {
    let arguments = json!({ "path": file }).to_string();
    call(
        "ext",
        json!({ "tool": "kedge.publish", "arguments": arguments }),
    )
}

/// What the user can read in the panel, row by row.
fn rows(frame: &Frame, cx: &App) -> Vec<String> {
    let Some(panel) = frame.area().read(cx).panel(cx) else {
        return Vec::new();
    };
    let rows = panel.read(cx).rows();
    let rows = rows.iter().map(|row| match &*row.content {
        Content::View(view) => view.copy(&(0..view.length())),
        content => content.text().map_or("", |text| text.text()).to_owned(),
    });
    rows.collect()
}

async fn panel(app: &mut Driver) {
    start(app).await;
    let script = [publish("todo.ts"), say("There it is.")];
    app.write(&prompt("Make a todo list", &script));
    app.press("enter");
    // Whoever has asked for it wants to see it.
    app.until_it("panel", |frame, cx| !rows(frame, cx).is_empty())
        .await;
    app.until_turns(1).await;
    app.picture("1-new");
    app.click_label("New todo");
    app.type_in("Buy milk");
    app.picture("2-written");
    app.press("enter");
    app.until_it("todo", |frame, cx| {
        rows(frame, cx).iter().any(|row| row.contains("1 open"))
    })
    .await;
    app.type_in("Call mum");
    app.click_label("Add");
    app.until_it("second todo", |frame, cx| {
        rows(frame, cx).iter().any(|row| row.contains("2 open"))
    })
    .await;
    app.picture("3-two");
}

/// Whether some row of the panel says this.
fn says(frame: &Frame, cx: &App, text: &str) -> bool {
    rows(frame, cx).iter().any(|row| row.contains(text))
}

/// Shows another panel of the gallery.
async fn show(app: &mut Driver, panel: &str) {
    let name = PanelName {
        extension: "gallery".into(),
        panel: panel.into(),
    };
    let area = app.frame_now(|frame, _| frame.area().clone());
    app.window(|_, cx| area.update(cx, |area, cx| area.open(name, cx)));
    app.until_it("panel", |frame, cx| !rows(frame, cx).is_empty())
        .await;
}

async fn gallery(app: &mut Driver) {
    start(app).await;
    let script = [publish("gallery.ts"), say("There it is.")];
    app.write(&prompt("Show me everything", &script));
    app.press("enter");
    app.until_it("panel", |frame, cx| says(frame, cx, "A heading"))
        .await;
    app.until_turns(1).await;
    app.picture("1-texts");
    show(app, "controls").await;
    app.picture("2-controls");
    app.click_label("Normal");
    app.until_it("click", |frame, cx| says(frame, cx, "1 clicks, 3 left"))
        .await;

    // What can't be undone needs a yes. Whoever presses Enter twice hasn't read the question.
    let answers: [(&[&str], _); 3] = [
        (&["escape"], "3 left"),
        (&["enter"], "3 left"),
        (&["tab", "enter"], "2 left"),
    ];
    for (keys, left) in answers {
        app.click_label("Delete one");
        app.until_dialog(true).await;
        app.picture("3-asks");
        for key in keys {
            app.press(key);
        }
        app.until_dialog(false).await;
        app.until_it(left, |frame, cx| says(frame, cx, left)).await;
    }

    app.click_label("Takes a while");
    app.wait(Duration::from_millis(600)).await;
    app.picture("4-slow");
    app.until_it("slow click", |frame, cx| says(frame, cx, "11 clicks"))
        .await;
    app.click_label("Fails");
    app.until_it("problem", |frame, cx| {
        let panel = frame.area().read(cx).panel(cx).unwrap();
        let failed = panel.read(cx).failed();
        failed.is_some_and(|failed| failed.contains("The printer is on fire."))
    })
    .await;
    app.picture("5-failed");

    // The extension only wants digits here.
    app.click_label("Name");
    app.type_in("a1b2");
    app.until_it("digits", |frame, cx| says(frame, cx, "name 12,"))
        .await;
    app.until_field("Name", "12").await;
    // It hears about this one when it's done.
    app.press("tab");
    app.press("ctrl-a");
    app.type_in("Three");
    app.press("enter");
    app.type_in("lines");
    app.press("ctrl-enter");
    app.until_it("notes", |frame, cx| says(frame, cx, "notes 11,"))
        .await;
    app.until_field("Notes", "Three\nlines").await;

    // Back to the choice, with the keyboard only.
    app.press("shift-tab");
    app.press("shift-tab");
    app.press("enter");
    app.wait(Duration::from_millis(300)).await;
    app.picture("6-menu");
    app.press("down");
    app.press("down");
    app.press("down");
    app.press("enter");
    app.until_it("size", |frame, cx| says(frame, cx, ", large"))
        .await;
    app.press("shift-tab");
    app.press("space");
    app.picture("7-changed");

    show(app, "lists").await;
    app.until_it("start", |frame, cx| visible(frame, cx).start == 0)
        .await;
    app.picture("8-lists");
    let tuesday = app.frame_now(|frame, cx| {
        let panel = frame.area().read(cx).panel(cx).unwrap();
        panel.read(cx).place_of("Tue", cx).unwrap()
    });
    app.window(|window, cx| window.drag(tuesday, tuesday, cx));
    app.until_it("choice", |frame, cx| says(frame, cx, "Chosen: Tue"))
        .await;
    app.press("end");
    app.until_it("last rows", |frame, cx| says(frame, cx, "Number 2000"))
        .await;
    app.press("up");
    app.press("up");
    app.press("enter");
    app.until_it("choice", |frame, cx| says(frame, cx, "Chosen: 19"))
        .await;
    app.picture("9-end");
    show(app, "drawings").await;
    app.picture("10-drawings");
}

/// The numbers of the visible rows.
fn visible(frame: &Frame, cx: &App) -> Range<usize> {
    let panel = frame.area().read(cx).panel(cx);
    panel.map_or(0..0, |panel| panel.read(cx).visible(cx))
}
