//! Extensions in the window: an agent makes one, and the user has it at once.

use gpui_kit::App;
use kedge_desktop::view::frame::Frame;
use kedge_tests::script::{Step, call, prompt, say};
use kedge_transcript::document::Content;
use serde_json::json;

use crate::{
    driver::{Driver, Part as Process, play as play_with},
    rig::Rig,
    tests::start,
};

const TODO: &str = include_str!("../../../kedge-extensions/api/examples/todo.ts");

pub fn a_panel_comes_and_works() {
    let rig = Rig::with_extensions();
    rig.file("todo.ts", TODO);
    rig.start_host();
    Process::start(&rig, "extensions/panel").finish();
}

pub fn play(part: &str) {
    match part {
        "extensions/panel" => play_with(panel),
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
