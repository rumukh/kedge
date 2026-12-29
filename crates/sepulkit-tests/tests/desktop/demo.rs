//! Records what's special about Sepulkit, for the top of the README: while an agent is busy with a
//! long job, somebody gets a new panel, and its next version is broken.
//!
//! All of that really happens: with the window, the host, extensions, and a model that costs money.
//! Only the project is made up. It's on the hidden desktop, like all tests of the window.
//!
//! ```text
//! cargo build --release -p sepulkit-host -p sepulkit-desktop
//! SEPULKIT_PICTURES=a/folder SEPULKIT_LIVE_MODEL="GPT-6 Luna" \
//!     cargo test --release -p sepulkit-tests --test desktop -- record_demo
//! python crates/sepulkit-tests/tests/desktop/demo/finish.py a/folder docs/pictures
//! ```
//!
//! `SEPULKIT_DEMO_FOLDER` is where the project goes, because its path is in the window, and
//! `SEPULKIT_TEST_FOLDER` where the files of the agents go. The model decides itself how it does all
//! of that. So look at everything before you publish it, and try it again if it went another way.

use std::{
    env,
    ffi::OsStr,
    fs, mem,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use gpui_kit::{App, component::WindowExt as _};
use sepulkit_desktop::{sessions::State, view::frame::Frame};
use sepulkit_link::extensions::Listed;
use sepulkit_transcript::document::Content;
use serde_json::json;

use crate::{
    driver::{Driver, Part as Process, pictures, play as play_with},
    extensions::rows,
    rig::Rig,
    tests::real_host,
};

const FOLDER: &str = "SEPULKIT_DEMO_FOLDER";
const APPEARANCE: &str = "SEPULKIT_DEMO_APPEARANCE";

const JOB: &str = "Run all tests. Can we ship?";
const WISH: &str =
    "Add a Sepulkit panel: a small square for each of the 240 tests, green once it has passed.";
const BREAK: &str = "Test Sepulkit's rollback: publish a version that's all red and starts an \
                     endless loop after 2 seconds.";

/// What GitHub shows is about as wide as this, so nothing gets smaller there.
const SIZE: (f32, f32) = (860.0, 600.0);

pub fn record() {
    let wanted = env::var(APPEARANCE).ok();
    for appearance in ["light", "dark"] {
        if wanted.as_ref().is_none_or(|wanted| wanted == appearance) {
            record_as(appearance);
        }
    }
}

fn record_as(appearance: &str) {
    let rig = Rig::with_extensions();
    let files = rig.place.folder.parent().unwrap().to_owned();
    let project = env::var_os(FOLDER).map_or_else(|| files.clone(), PathBuf::from);
    let project = project.join("tea-shop");
    make_project(&project);
    let desktop = rig.place.folder.join("desktop");
    fs::create_dir_all(&desktop).unwrap();
    let settings = json!({ "appearance": appearance });
    fs::write(desktop.join("settings.json"), settings.to_string()).unwrap();
    let (width, height) = SIZE;
    let state = json!({
        "window": { "x": 40, "y": 40, "width": width, "height": height, "is_maximized": false },
        "list": { "is_open": true, "width": 200 },
        "panels": { "is_open": false, "width": 280 },
    });
    fs::write(desktop.join("window.json"), state.to_string()).unwrap();

    // Nothing of whoever records this may be in the pictures.
    let (home, temp) = (files.join("home"), files.join("temp"));
    for folder in [&home, &temp] {
        fs::create_dir_all(folder).unwrap();
    }
    let copilot = home.join(".copilot");
    let host = real_host();
    let variables: [(&str, &OsStr); 8] = [
        ("SEPULKIT_HOST", host.as_os_str()),
        ("COPILOT_HOME", copilot.as_os_str()),
        ("USERPROFILE", home.as_os_str()),
        ("TEMP", temp.as_os_str()),
        ("TMP", temp.as_os_str()),
        (FOLDER, project.as_os_str()),
        (APPEARANCE, appearance.as_ref()),
        (crate::driver::SCALE, "2".as_ref()),
    ];
    Process::start_with(&rig, "demo", &variables).finish_within(Duration::from_secs(1_500));
    for arguments in [&["list"][..], &["extension", "list"]] {
        let output = rig.sepulkit(arguments).output().unwrap();
        println!("{}", String::from_utf8_lossy(&output.stdout));
    }
    assert!(rig.sepulkit(&["stop-host"]).status().unwrap().success());
}

fn make_project(folder: &Path) {
    if folder.exists() {
        let package = fs::read_to_string(folder.join("package.json")).unwrap_or_default();
        let is_ours = package == include_str!("demo/package.json");
        assert!(is_ours, "{} isn't from here", folder.display());
        fs::remove_dir_all(folder).unwrap();
    }
    fs::create_dir_all(folder.join("test")).unwrap();
    for (name, text) in [
        ("package.json", include_str!("demo/package.json")),
        ("README.md", include_str!("demo/README.md")),
        ("shop.js", include_str!("demo/shop.js")),
        ("test/all.js", include_str!("demo/all.js")),
        ("test/run.js", include_str!("demo/run.js")),
        (".gitignore", "results.*\n"),
    ] {
        fs::write(folder.join(name), text).unwrap();
    }
    for arguments in [
        &["init", "--quiet", "--initial-branch", "main"][..],
        &["config", "user.name", "Kim"],
        &["config", "user.email", "kim@example.com"],
        &["config", "commit.gpgsign", "false"],
        &["add", "."],
        &["commit", "--quiet", "--message", "Version 2"],
    ] {
        let mut git = Command::new("git");
        assert!(
            git.current_dir(folder)
                .args(arguments)
                .status()
                .unwrap()
                .success()
        );
    }
}

pub fn play() {
    play_with(demo);
}

/// What the list of extensions says about the only one.
fn extension(frame: &Frame, cx: &App) -> Option<Listed> {
    let (_, known) = frame.known_extensions().first()?;
    known.read(cx).all().first().cloned()
}

/// Whether the agent with the long job is still busy.
fn is_busy(frame: &Frame, cx: &App) -> bool {
    let mut entries = frame.hosts().read(cx).entries();
    entries.any(|entry| entry.title == JOB && entry.state == State::Works)
}

/// As fast as somebody who can type.
async fn write(app: &mut Driver, text: &str) {
    for (place, letter) in text.chars().enumerate() {
        app.write(&letter.to_string());
        let pause = [38, 24, 46, 30, 58, 26, 34][place % 7];
        app.wait(Duration::from_millis(pause)).await;
    }
    app.wait(Duration::from_millis(500)).await;
    app.press("enter");
}

async fn demo(app: &mut Driver) {
    // The first time, Copilot's runtime has to be downloaded.
    app.patience = Duration::from_secs(900);
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.write(&env::var(FOLDER).unwrap());
    app.press("enter");
    app.until_pane("folder", |pane, cx| pane.folder(cx).is_some())
        .await;
    app.click("trust");
    app.until_editor().await;
    app.until_it("models", |frame, cx| {
        !frame.hosts().read(cx).here().models.is_empty()
    })
    .await;
    app.press("ctrl-m");
    app.write(&env::var("SEPULKIT_LIVE_MODEL").unwrap());
    app.press("enter");
    app.until_editor().await;
    app.wait(Duration::from_secs(1)).await;

    let folder = pictures().expect("SEPULKIT_PICTURES says where the pictures go");
    let recording = app.record(&folder.join(env::var(APPEARANCE).unwrap()));
    write(app, JOB).await;
    recording.mark("the job begins");
    let results = PathBuf::from(env::var(FOLDER).unwrap()).join("results.json");
    while !results.exists() {
        app.wait(Duration::from_millis(50)).await;
    }
    recording.mark("the tests run");
    see_output(app).await;
    app.wait(Duration::from_secs(7)).await;

    app.press("ctrl-n");
    app.until_pane("page for the next session", |pane, _| pane.is_new())
        .await;
    // The folder is the one from before.
    app.wait(Duration::from_millis(500)).await;
    app.press("enter");
    app.until_pane("folder", |pane, cx| pane.folder(cx).is_some())
        .await;
    app.until_editor().await;
    recording.mark("the wish begins");
    app.wait(Duration::from_millis(700)).await;
    write(app, WISH).await;
    recording.mark("the wish");
    app.until_it("panel", |frame, cx| !rows(frame, cx).is_empty())
        .await;
    recording.mark("the panel");
    until_idle(app).await;
    app.wait(Duration::from_secs(5)).await;

    app.until_editor().await;
    recording.mark("the second wish begins");
    app.wait(Duration::from_millis(300)).await;
    write(app, BREAK).await;
    recording.mark("the second wish");
    let version = app.frame_now(|frame, cx| extension(frame, cx).unwrap().version);
    let is_new =
        move |frame: &Frame, cx: &App| extension(frame, cx).is_some_and(|it| it.version > version);
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    app.until_it("broken version", |frame, cx| {
        let chat = frame.pane().and_then(|pane| pane.read(cx).state(cx));
        is_new(frame, cx) || chat.is_some_and(|chat| chat.active_turn.is_none())
    })
    .await;
    assert!(app.frame_now(is_new), "the agent did something else");
    recording.mark("the broken version");
    let patience = mem::replace(&mut app.patience, Duration::from_secs(30));
    app.until_it("way back", |frame, cx| {
        extension(frame, cx).is_some_and(|it| it.setback.is_some())
    })
    .await;
    recording.mark("the way back");
    app.patience = patience;
    app.wait(Duration::from_secs(6)).await;
    until_idle(app).await;
    // Whoever has read the note closes it.
    app.window(|window, cx| window.clear_notifications(cx));

    app.until_it("end of the job", |frame, cx| !is_busy(frame, cx))
        .await;
    recording.mark("the job is done");
    app.wait(Duration::from_millis(600)).await;
    app.press("ctrl-tab");
    app.wait(Duration::from_secs(8)).await;
    recording.mark("the end");
    recording.finish(app).await;
}

/// As if the user had clicked on the command to see what it writes.
async fn see_output(app: &mut Driver) {
    let command = app
        .until("the command", |frame, cx| {
            let transcript = frame.pane()?.read(cx).transcript()?.read(cx);
            // It's the last line, because the agent waits for it.
            let mut rows = transcript.document().rows().iter().rev();
            let line = rows.find(|row| matches!(*row.content, Content::Line(_)))?;
            Some(line.key)
        })
        .await;
    let transcript = app.look(|pane, _| pane.transcript().cloned().unwrap());
    app.window(|_, cx| {
        transcript.update(cx, |it, cx| {
            it.toggle(command, cx);
            it.go_to_end(cx);
        });
    });
}

/// Waits until the agent on the screen has nothing to do.
async fn until_idle(app: &mut Driver) {
    app.until_chat("the end of a turn", |chat| chat.active_turn.is_none())
        .await;
}
