//! What a turn has changed is its last line. The real host finds that out and has the list behind it.

use std::fs;

use gpui_kit::App;
use sepulkit_desktop::view::pane::Pane;
use sepulkit_tests::{
    REAL_TOOLS,
    script::{call, say},
};
use sepulkit_transcript::document::Content;
use serde_json::json;

use crate::{
    driver::{Driver, Part, play as play_with},
    rig::Rig,
    tests::{send, start},
};

const LINE: [&str; 3] = ["1 file changed", "+1 −1", "rustfmt --check main.rs passed"];
/// The first line has both, too, but not next to each other.
const FILE: [&str; 1] = ["main.rs +1 −1"];

pub fn a_turn_ends_with_what_it_has_changed() {
    let rig = Rig::new();
    fs::write(rig.project().join("main.rs"), code("old")).unwrap();
    rig.commit_project();
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    Part::start(&rig, "outcome/new").finish();
    // By now, somebody else could have changed the file again. The list still says what the turn has done.
    fs::write(rig.project().join("main.rs"), code("newest")).unwrap();
    rig.kill_host();
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    Part::start(&rig, "outcome/later").finish();
}

pub fn play(part: &str) {
    match part {
        "outcome/new" => play_with(use_the_keyboard),
        "outcome/later" => play_with(use_the_mouse),
        part => panic!("no part is called {part}"),
    }
}

fn code(name: &str) -> String {
    format!("fn main() {{\n    {name}();\n}}\n")
}

async fn use_the_keyboard(app: &mut Driver) {
    start(app).await;
    let steps = [
        call(
            "write",
            json!({ "path": "main.rs", "content": code("new") }),
        ),
        call("shell", json!({ "command": "rustfmt --check main.rs" })),
        say("It's called `new` now."),
    ];
    send(app, "Rename it", &steps).await;
    until_line(app, &LINE).await;
    app.picture("1-line");
    for key in ["f6", "end", "shift-tab", "enter"] {
        app.press(key);
    }
    until_line(app, &FILE).await;
    until_line(app, &["rustfmt --check main.rs", "passed"]).await;
    app.picture("2-list");
    app.press("tab");
    app.press("enter");
    until_difference(app).await;
    app.picture("3-difference");
}

async fn use_the_mouse(app: &mut Driver) {
    for line in [&LINE[..], &FILE] {
        let label = until_line(app, line).await;
        app.click_label(&label);
    }
    until_difference(app).await;
}

/// Waits until a line of the conversation says all of this. Returns what it says.
async fn until_line(app: &mut Driver, all: &[&str]) -> String {
    app.until(&format!("a line with {all:?}"), |frame, cx| {
        let mut lines = lines(frame.pane()?.read(cx), cx).into_iter();
        lines.find(|line| all.iter().all(|it| line.contains(it)))
    })
    .await
}

fn lines(pane: &Pane, cx: &App) -> Vec<String> {
    let Some(transcript) = pane.transcript() else {
        return Vec::new();
    };
    let rows = transcript.read(cx).document().rows().iter();
    let lines = rows.filter_map(|row| match &*row.content {
        Content::Line(line) => Some(format!("{} {}", line.title.text(), line.note)),
        _ => None,
    });
    lines.collect()
}

async fn until_difference(app: &mut Driver) {
    app.until_pane("the difference", |pane, cx| {
        let rows = pane.transcript().map(|it| it.read(cx).document().rows());
        let mut texts = rows
            .into_iter()
            .flatten()
            .filter_map(|row| match &*row.content {
                content @ Content::Detail(_) => content.text(),
                _ => None,
            });
        texts.any(|text| text.text().contains("old();") && text.text().contains("new();"))
    })
    .await;
}
