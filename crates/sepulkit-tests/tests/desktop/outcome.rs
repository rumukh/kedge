//! What a turn has changed is its last line. The real host finds that out and has the list behind it.

use std::{fs, path::PathBuf};

use gpui_kit::App;
use sepulkit_desktop::view::pane::Pane;
use sepulkit_tests::{
    REAL_TOOLS,
    script::{Step, call, say},
};
use sepulkit_transcript::{call::Detail, document::Content};
use serde_json::json;

use crate::{
    driver::{Driver, Part, play as play_with},
    rig::{Rig, wait_until},
    tests::{hold, project, release, send, start, until_told},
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

/// What was there before stays, and so does what somebody else has changed since.
pub fn what_an_agent_has_changed_can_be_taken_back() {
    let rig = Rig::new();
    fs::write(rig.project().join("main.rs"), long("a", "b")).unwrap();
    fs::write(rig.project().join("notes.txt"), "Mine\n").unwrap();
    rig.commit_project();
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    let part = Part::start(&rig, "outcome/back");
    wait_until("both edits", || rig.project().join("more.rs").exists());
    // Nobody can say what a command has changed if nobody has looked before it. Whoever asks gets the answer after a look.
    let asked = rig.sepulkit(&["changes", "last"]).output().unwrap();
    assert!(asked.status.success(), "{asked:?}");
    rig.tell("looked");
    part.finish();
}

pub fn play(part: &str) {
    match part {
        "outcome/back" => play_with(take_back),
        "outcome/new" => play_with(use_the_keyboard),
        "outcome/later" => play_with(use_the_mouse),
        part => panic!("no part is called {part}"),
    }
}

fn code(name: &str) -> String {
    format!("fn main() {{\n    {name}();\n}}\n")
}

/// Two places that are so far apart that they're two changes.
fn long(first: &str, other: &str) -> String {
    let between: String = (1..=20)
        .map(|line| format!("    step({line});\n"))
        .collect();
    format!("fn main() {{\n    {first}();\n{between}    {other}();\n}}\n")
}

fn file(name: &str) -> PathBuf {
    PathBuf::from(project()).join(name)
}

async fn take_back(app: &mut Driver) {
    start(app).await;
    let steps = [
        call(
            "write",
            json!({ "path": "main.rs", "content": long("new", "newer") }),
        ),
        call(
            "write",
            json!({ "path": "more.rs", "content": "fn more() {}\n" }),
        ),
        Step {
            held: Some("look".into()),
            ..call("shell", json!({ "command": "echo Its >> notes.txt" }))
        },
        say("Done."),
    ];
    hold("look");
    send(app, "Rename both", &steps).await;
    until_told(app, "looked").await;
    release("look");
    let line = until_line(app, &["3 files changed"]).await;
    app.click_label(&line);
    let main = until_line(app, &["main.rs +2 −2"]).await;
    app.click_label(&main);
    until_undos(app, &["Take back both changes", "Take back", "Take back"]).await;
    app.picture("back-1-before");

    app.click_label("Take back the change at line 2");
    until_undos(
        app,
        &["Take back the other change", "Put back", "Take back"],
    )
    .await;
    assert_eq!(
        fs::read_to_string(file("main.rs")).unwrap(),
        long("a", "newer")
    );
    until_line(
        app,
        &["3 files changed", "a part of main.rs was taken back"],
    )
    .await;
    app.picture("back-2-one");
    app.click_label("Put back the change at line 2");
    until_undos(app, &["Take back both changes", "Take back", "Take back"]).await;
    assert_eq!(
        fs::read_to_string(file("main.rs")).unwrap(),
        long("new", "newer")
    );

    // Somebody else has changed the second one since.
    fs::write(file("main.rs"), long("new", "newest")).unwrap();
    app.click_label("Take back both changes");
    until_said(app, "Somebody has changed main.rs").await;
    app.picture("back-3-stopped");
    assert_eq!(
        fs::read_to_string(file("main.rs")).unwrap(),
        long("new", "newest")
    );

    // Closed, so that the next one is on the screen.
    app.click_label(&main);
    let more = until_line(app, &["more.rs", "new"]).await;
    app.click_label(&more);
    until_undos(app, &["Take back"]).await;
    app.click_label("Take back the change at line 1");
    until_said(app, "It was new, so it's gone now.").await;
    assert!(!file("more.rs").exists());

    // It has changed while a command ran. So some of it could be from somebody else.
    let notes = until_line(app, &["notes.txt", "ran"]).await;
    app.click_label(&notes);
    until_undos(app, &["Put back", "Take back"]).await;
    let before = fs::read_to_string(file("notes.txt")).unwrap();
    app.click_label("Take back the change at line 2");
    until_said(app, "So some of this can be from somebody else").await;
    app.picture("back-4-question");
    app.click_label("Cancel");
    app.until_it("the button again", |frame, cx| {
        let said = frame.pane().map(|pane| said(pane.read(cx), cx));
        said.is_some_and(|said| !said.contains("somebody else"))
    })
    .await;
    assert_eq!(fs::read_to_string(file("notes.txt")).unwrap(), before);
    app.click_label("Take back the change at line 2");
    until_said(app, "So some of this can be from somebody else").await;
    app.click_label("Take it back");
    until_said(
        app,
        "Took back everything that this turn had changed in notes.txt",
    )
    .await;
    assert_eq!(fs::read_to_string(file("notes.txt")).unwrap(), "Mine\n");
    app.picture("back-5-done");
}

/// What the buttons say that take something back. Without those that don't count yet.
fn undos(pane: &Pane, cx: &App) -> Vec<String> {
    let rows = pane.transcript().map(|it| it.read(cx).document().rows());
    let buttons = rows
        .into_iter()
        .flatten()
        .filter_map(|row| match &*row.content {
            Content::Detail(Detail::Undo(offer)) if offer.is_ready() => offer.button.clone(),
            _ => None,
        });
    buttons.collect()
}

async fn until_undos(app: &mut Driver, expected: &[&str]) {
    app.until_it(&format!("{expected:?}"), |frame, cx| {
        frame
            .pane()
            .is_some_and(|pane| undos(pane.read(cx), cx) == expected)
    })
    .await;
}

/// What the host has said about that.
fn said(pane: &Pane, cx: &App) -> String {
    let rows = pane.transcript().map(|it| it.read(cx).document().rows());
    let texts = rows
        .into_iter()
        .flatten()
        .filter_map(|row| match &*row.content {
            Content::Detail(Detail::Undo(offer)) => offer.state.text(),
            _ => None,
        });
    texts.map(|text| text.text().to_owned() + "\n").collect()
}

async fn until_said(app: &mut Driver, text: &str) {
    app.until_it(text, |frame, cx| {
        frame
            .pane()
            .is_some_and(|pane| said(pane.read(cx), cx).contains(text))
    })
    .await;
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
