//! Extensions in the window: an agent makes one, and the user has it at once.

use std::{
    ops::Range,
    path::Path,
    time::{Duration, Instant},
};

use gpui_kit::{
    App, Focusable as _, MouseButton,
    component::{ActiveTheme as _, WindowExt as _},
    point, px,
    test::TestWindowExt as _,
};
use sepulkit_desktop::view::{frame::Frame, pane::Pane};
use sepulkit_link::{
    devices::Rights,
    extension::{HOST, TRUST_FOLDER},
};
use sepulkit_panels::PanelName;
use sepulkit_tests::script::{Step, call, prompt, say};
use sepulkit_transcript::document::Content;
use serde_json::{Value, json};

use crate::{
    devices::{find, in_the_background, make_session},
    driver::{Driver, Part as Process, play as play_with},
    pair::{self, Pair, Weather},
    rig::Rig,
    tests::{data, draft, project, real_host, start, tell_the_rig},
};

pub const TODO: &str = include_str!("../../../sepulkit-extensions/api/examples/todo.ts");
pub const GALLERY: &str = include_str!("gallery.ts");
pub const KITCHEN: &str = include_str!("kitchen.ts");
pub const COLOURS: &str = include_str!("colours.ts");
pub const COUNTER: &str = include_str!("counter.ts");
pub const CHARTS: &str = include_str!("charts.ts");
const VAULT: &str = r#"
import { extension, secret } from "sepulkit";

export default extension({
  name: "vault",
  description: "Knows what is in the vault.",
  needs: {
    network: { "vault.example": "Asks what is in there" },
    secrets: { VAULT_KEY: { server: "vault.example", why: "The vault only opens with it" } },
  },
  commands: {
    look: {
      title: "Look into the vault",
      run: async () => (await fetch(`https://vault.example/${secret("VAULT_KEY")}`)).text(),
    },
  },
});
"#;

/// The next version of the todo list, without a field.
const SHORT: &str = r#"
import { extension, text } from "sepulkit";

export default extension({
  name: "todo",
  description: "Has nothing to do.",
  panels: { todos: { title: "Todo", view: () => text("Nothing to do") } },
});
"#;

pub fn a_panel_comes_and_works() {
    let rig = Rig::with_extensions();
    rig.file("todo.ts", TODO);
    rig.file("short.ts", SHORT);
    rig.file("counter.ts", COUNTER);
    rig.start_host();
    Process::start(&rig, "extensions/panel").finish();
}

/// Everything that a panel can have.
pub fn a_panel_can_have_all_kinds_of_parts() {
    let rig = Rig::with_extensions();
    rig.file("gallery.ts", GALLERY);
    rig.start_host();
    Process::start(&rig, "extensions/gallery").finish();
    Process::start(&rig, "extensions/gallery after a restart").finish();
}

/// What tools have for the user, and blocks of code in a reply.
pub fn results_and_code_are_drawn() {
    let rig = Rig::with_extensions();
    rig.file("charts.ts", CHARTS);
    rig.start_host();
    Process::start(&rig, "extensions/drawn").finish();
    Process::start(&rig, "extensions/drawn after a restart").finish();
}

/// A real model extends the app, which costs money. `SEPULKIT_LIVE_MODEL` says which one, and
/// `SEPULKIT_LIVE_WISH` what the user wants. The folder has `costs.csv`, with a number for each day.
pub fn a_real_model_extends_the_app() {
    let rig = Rig::with_extensions();
    let costs = [12, 30, 21, 44, 17, 0, 3, 25, 31, 8, 52, 19, 2, 6]
        .iter()
        .enumerate();
    let lines = costs.map(|(day, cost)| format!("2026-12-{:02},{cost}\n", day + 14));
    let table = format!("day,credits\n{}", lines.collect::<String>());
    rig.file("costs.csv", &table);
    let host = real_host();
    let copilot = rig.place.folder.parent().unwrap().join("copilot");
    let variables = [
        ("SEPULKIT_HOST", host.as_os_str()),
        ("COPILOT_HOME", copilot.as_os_str()),
    ];
    Process::start_with(&rig, "extensions/live", &variables).finish();
    for arguments in [&["extension", "list"][..], &["show", "last"]] {
        let output = rig.sepulkit(arguments).output().unwrap();
        println!("{}", String::from_utf8_lossy(&output.stdout));
    }
    assert!(rig.sepulkit(&["stop-host"]).status().unwrap().success());
}

/// By prompt, by key and from the list of all commands.
pub fn users_run_commands() {
    let rig = Rig::with_extensions();
    rig.file("kitchen.ts", KITCHEN);
    rig.start_host();
    Process::start(&rig, "extensions/commands").finish();
    // They close the app while one of them runs. The next time, the host goes away.
    Process::start(&rig, "extensions/a long command").finish();
    let app = Process::start(&rig, "extensions/commands without a host");
    rig.wait_for_file("runs");
    rig.kill_host();
    app.finish();
    rig.start_host();
    Process::start(&rig, "extensions/commands again").finish();
}

/// They stay after a restart, also as long as the host isn't there.
pub fn a_theme_changes_the_window() {
    let rig = Rig::with_extensions();
    rig.file("colours.ts", COLOURS);
    rig.start_host();
    Process::start(&rig, "extensions/themes").finish();
    rig.kill_host();
    let again = Process::start(&rig, "extensions/themes after a restart");
    rig.wait_for_file("alone");
    rig.start_host();
    again.finish();
}

/// Going back, switching off, secrets, safe mode: everything that's in the page for extensions.
pub fn users_manage_extensions() {
    let rig = Rig::with_extensions();
    rig.file("counter.ts", COUNTER);
    rig.file("vault.ts", VAULT);
    rig.start_host();
    Process::start(&rig, "extensions/manage").finish();
}

/// A session has the extensions of its device, and not those of the computer with the window.
pub fn each_device_has_its_own() {
    in_the_background(async || {
        let server = Rig::with_extensions();
        let line = pair::only_way_to(&server, json!({})).await;
        server.file("kitchen.ts", KITCHEN);
        server.file("counter.ts", COUNTER);
        server.file("colours.ts", COLOURS);
        server.start_host();
        let mut owner = server.client().await;
        let trust = json!({ "channel": HOST, "folder": server.project(), "trusted": true });
        let trusted = owner.client.request::<Value>(TRUST_FOLDER, trust);
        trusted.await.unwrap();
        make_session(&mut owner, &server, "Made there").await;
        let laptop = Rig::with_extensions();
        laptop.file("counter.ts", COUNTER);
        let pair = Pair::with_laptop(laptop, server, line, Rights::Full).await;
        pair.laptop.start_host();
        let part = Process::start(&pair.laptop, "extensions/there");
        pair.laptop.wait_for_file("cut");
        pair.line.set(Weather::Gone);
        pair.laptop.wait_for_file("clicked");
        pair.line.set(Weather::Fine);
        part.finish();
    });
}

/// An extension could be the reason, so the next one shows nothing of them.
pub fn an_app_that_crashes_gets_safe() {
    let rig = Rig::with_extensions();
    rig.file("counter.ts", COUNTER);
    rig.start_host();
    Process::start(&rig, "extensions/first").finish();
    let is_ready = rig.project().join("ready");
    for _ in 0..2 {
        let app = Process::start(&rig, "extensions/crash");
        let start = Instant::now();
        while std::fs::remove_file(&is_ready).is_err() {
            assert!(start.elapsed() < Duration::from_secs(60), "it isn't ready");
            std::thread::sleep(Duration::from_millis(10));
        }
        app.kill();
    }
    Process::start(&rig, "extensions/after two crashes").finish();
    Process::start(&rig, "extensions/after that").finish();
}

pub fn play(part: &str) {
    match part {
        "extensions/first" => play_with(first),
        "extensions/crash" => play_with(crash),
        "extensions/after two crashes" => play_with(after_two_crashes),
        "extensions/after that" => play_with(after_that),
        "extensions/manage" => play_with(manage),
        "extensions/themes" => play_with(themes),
        "extensions/themes after a restart" => play_with(themes_again),
        "extensions/commands" => play_with(commands),
        "extensions/a long command" => play_with(long_command),
        "extensions/commands without a host" => play_with(commands_without_host),
        "extensions/commands again" => play_with(commands_again),
        "extensions/live" => play_with(live),
        "extensions/drawn" => play_with(drawn),
        "extensions/drawn after a restart" => play_with(drawn_again),
        "extensions/panel" => play_with(panel),
        "extensions/there" => play_with(there),
        "extensions/gallery" => play_with(gallery),
        "extensions/gallery after a restart" => play_with(gallery_again),
        _ => panic!("nobody knows the part {part}"),
    }
}

pub fn publish(file: &str) -> Step {
    let arguments = json!({ "path": file }).to_string();
    call(
        "ext",
        json!({ "tool": "sepulkit.publish", "arguments": arguments }),
    )
}

/// What the user can read in the panel, row by row.
pub fn rows(frame: &Frame, cx: &App) -> Vec<String> {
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

/// The same in the transcript, without prompts, because those have the script of the model. What an
/// extension has drawn starts with its name.
pub fn transcript(pane: &Pane, cx: &App) -> Vec<String> {
    let Some(transcript) = pane.transcript() else {
        return Vec::new();
    };
    let rows = transcript.read(cx).document().rows().iter();
    let rows = rows.map(|row| match &*row.content {
        Content::Prompt(_) => String::new(),
        Content::Drawn(drawn) => format!("<{}>", drawn.extension),
        Content::View(view) => view.copy(&(0..view.length())),
        content => content.text().map_or("", |text| text.text()).to_owned(),
    });
    rows.collect()
}

/// Waits until all of this is in the transcript, and nothing of the rest.
async fn until_shown(app: &mut Driver, all: &[&str], none: &[&str]) {
    let has = |rows: &[String], text: &str| rows.iter().any(|row| row.contains(text));
    app.until_pane(&format!("{all:?} without {none:?}"), |pane, cx| {
        let rows = transcript(pane, cx);
        all.iter().all(|text| has(&rows, text)) && !none.iter().any(|text| has(&rows, text))
    })
    .await;
    // The window shows it with the next picture.
    app.wait(Duration::from_millis(100)).await;
}

async fn drawn(app: &mut Driver) {
    start(app).await;
    let costs = |days: usize| {
        let arguments = json!({ "days": days }).to_string();
        call(
            "ext",
            json!({ "tool": "charts.costs", "arguments": arguments }),
        )
    };
    let reply = "Most of it was on Thursday. The days before look different:\n\n```csv\nday,credits\
                 \nFri,4\nSat,18\nSun,9\n```\n\nShall I look for the reason?";
    let script = [publish("charts.ts"), costs(2), costs(7), say(reply)];
    app.write(&prompt("What has my week cost?", &script));
    app.press("enter");
    app.until_turns(1).await;
    // Only the newest of the two results is open.
    until_shown(app, &["<charts>", "Mon\t12", "day,credits"], &["Fri,4"]).await;
    let count = app.look(|pane, cx| {
        let rows = transcript(pane, cx);
        rows.iter().filter(|row| *row == "<charts>").count()
    });
    assert_eq!(count, 2);
    app.picture("1-drawn");
    app.click_label("Show the code");
    until_shown(app, &["Fri,4"], &[]).await;
    app.picture("2-code");
    app.click_label("Show what the extension makes of this");
    until_shown(app, &["Mon\t12"], &["Fri,4"]).await;

    // The next version draws what's on the screen again. What a tool had for the user stays.
    let new = CHARTS.replace(
        "return column([text(`${head}`, { tone: \"muted\" }), bars(costs)]);",
        "return text(`${costs.length} days`);",
    );
    assert_ne!(new, CHARTS);
    std::fs::write(Path::new(&project()).join("charts.ts"), new).unwrap();
    app.until_editor().await;
    app.write(&prompt(
        "Only the number",
        &[publish("charts.ts"), say("Done.")],
    ));
    app.press("enter");
    until_shown(app, &["3 days", "Mon\t12"], &["Fri,4", "day,credits"]).await;
    app.until_turns(2).await;

    app.press("ctrl-shift-e");
    app.until_dialog(true).await;
    app.click_label("Switch charts on or off");
    until_shown(app, &["Fri,4", "Mon\t12"], &["3 days"]).await;
    app.wait(Duration::from_millis(300)).await;
    app.click_label("Switch charts on or off");
    until_shown(app, &["3 days", "Mon\t12"], &["Fri,4"]).await;
    app.wait(Duration::from_millis(300)).await;
    app.click_label("Safe mode");
    until_shown(app, &["Fri,4"], &["<charts>", "Mon\t12"]).await;
    app.click_label("Safe mode");
    until_shown(app, &["3 days", "Mon\t12"], &["Fri,4"]).await;
    app.press("escape");
    app.until_dialog(false).await;
}

async fn live(app: &mut Driver) {
    // The first time, Copilot's runtime has to be downloaded.
    app.patience = Duration::from_secs(900);
    start(app).await;
    app.until_it("models", |frame, cx| {
        !frame.hosts().read(cx).here().models.is_empty()
    })
    .await;
    app.press("ctrl-m");
    app.write(&std::env::var("SEPULKIT_LIVE_MODEL").unwrap());
    app.press("enter");
    app.until_editor().await;
    app.write(&std::env::var("SEPULKIT_LIVE_WISH").unwrap());
    app.press("enter");
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    let start = Instant::now();
    let is_working =
        |app: &Driver| app.look(|pane, cx| pane.state(cx).unwrap().active_turn.is_some());
    while is_working(app) {
        assert!(start.elapsed() < app.patience, "it's still working");
        if app.look(|pane, cx| pane.is_asking(cx)) {
            app.picture(&format!("asks-{}", start.elapsed().as_secs()));
            app.answer(true).await;
        }
        app.wait(Duration::from_secs(1)).await;
    }
    println!("done after {:.0?}", start.elapsed());
    app.wait(Duration::from_secs(1)).await;
    app.picture("end");
    let shown = app.look(transcript);
    println!("{}", shown.join("\n"));
    let transcript = app.look(|pane, _| pane.transcript().cloned().unwrap());
    app.window(|window, cx| window.focus(&transcript.focus_handle(cx), cx));
    for part in 1..=3 {
        app.press("pageup");
        app.wait(Duration::from_millis(500)).await;
        app.picture(&format!("above-{part}"));
    }
}

async fn drawn_again(app: &mut Driver) {
    app.until_turns(2).await;
    until_shown(app, &["3 days", "Mon\t12"], &["Fri,4"]).await;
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

    // From the field to the panel, and from there to the prompt.
    app.press("escape");
    until_in_panel(app).await;
    app.press("escape");
    app.until_editor().await;
    app.write(&prompt("Count", &[publish("counter.ts"), say("Done.")]));
    app.press("enter");
    until_panel(app, Some("0 so far")).await;
    app.until_turns(2).await;
    app.click_label("One more");
    until_panel(app, Some("1 so far")).await;
    app.picture("4-another-one");
    // Whoever goes to another panel stays among them with the keys.
    app.press("f9");
    until_in_panel(app).await;
    app.click_label("Todo");
    until_panel(app, Some("2 open")).await;
    app.wait(Duration::from_millis(200)).await;
    until_in_panel(app).await;
    app.picture("5-the-first-one");

    // Its field goes away while somebody writes into it. The rest isn't for the agent.
    app.click_label("New todo");
    app.type_in("Buy");
    app.send(&prompt(
        "Less, please",
        &[publish("short.ts"), say("Done.")],
    ))
    .await;
    until_panel(app, Some("Nothing to do")).await;
    app.until_turns(3).await;
    app.type_at_once("eggs");
    until_in_panel(app).await;
    assert_eq!(app.look(draft), "");
}

async fn there(app: &mut Driver) {
    start(app).await;
    app.write(&prompt("Count", &[publish("counter.ts"), say("Done.")]));
    app.press("enter");
    until_panel(app, Some("0 so far")).await;
    app.until_turns(1).await;

    // There are none over there yet.
    find(app, "server", "Made there").await;
    app.until_turns(1).await;
    until_panel(app, None).await;
    app.wait(Duration::from_millis(300)).await;
    app.picture("1-none-yet");
    let script = [publish("kitchen.ts"), say("There it is.")];
    app.write(&prompt("Make a kitchen", &script));
    app.press("enter");
    app.until_it("panel", |frame, cx| says(frame, cx, "0 cups"))
        .await;
    app.until_turns(2).await;
    app.until_editor().await;
    app.type_in("/kitchen.brew 3");
    app.press("enter");
    app.until_it("coffee", |frame, cx| says(frame, cx, "3 cups"))
        .await;
    app.press("ctrl-shift-b");
    app.until_it("a cup by key", |frame, cx| says(frame, cx, "4 cups"))
        .await;
    app.picture("2-kitchen");
    app.press("ctrl-shift-e");
    app.until_dialog(true).await;
    assert!(app.is_there("about-kitchen") && !app.is_there("about-counter"));
    app.picture("3-page");
    app.press("escape");
    app.until_dialog(false).await;

    // The same extension has other numbers there, and clicks wait for the device.
    app.until_editor().await;
    app.write(&prompt(
        "Count there",
        &[publish("counter.ts"), say("Done.")],
    ));
    app.press("enter");
    until_panel(app, Some("0 so far")).await;
    app.until_turns(3).await;
    app.click_label("One more");
    until_panel(app, Some("1 so far")).await;
    tell_the_rig("cut");
    app.until_it("lost connection", |frame, cx| {
        let mut hosts = frame.hosts().read(cx).iter();
        !hosts.any(|it| it.device.is_some() && it.is_there(Instant::now()))
    })
    .await;
    app.click_label("One more");
    app.wait(Duration::from_millis(1500)).await;
    app.picture("4-away");
    assert!(app.frame_now(|frame, cx| says(frame, cx, "1 so far")));
    tell_the_rig("clicked");
    until_panel(app, Some("2 so far")).await;

    // Back on this computer, nobody has a kitchen.
    find(app, "Count", "Count").await;
    until_panel(app, Some("0 so far")).await;
    app.click_label("One more");
    until_panel(app, Some("1 so far")).await;
    app.until_editor().await;
    app.press("ctrl-shift-b");
    app.type_in("/kit");
    app.wait(Duration::from_millis(300)).await;
    app.picture("5-here");
    assert!(app.look(|pane, cx| pane.editor.read(cx).suggested().is_empty()));
    app.press("ctrl-shift-e");
    app.until_dialog(true).await;
    assert!(app.is_there("about-counter") && !app.is_there("about-kitchen"));
    app.press("escape");
    app.until_dialog(false).await;

    // Whoever asks for other colours wants them here, wherever the agent is.
    find(app, "server", "Made there").await;
    app.until_editor().await;
    app.press("ctrl-a");
    let script = [publish("colours.ts"), show_ink(), say("Like this?")];
    app.write(&prompt("Make the window dark blue", &script));
    app.press("enter");
    until_background(app, INK).await;
    app.until_turns(4).await;
    find(app, "Count", "Count").await;
    app.press("ctrl-,");
    app.until_dialog(true).await;
    app.picture("6-colours");
    app.click(("dark-theme", 0_usize));
    until_background(app, DARK).await;
}

pub async fn until_note(app: &mut Driver) {
    let start = Instant::now();
    while app.window(|window, cx| window.notifications(cx).is_empty()) {
        assert!(start.elapsed() < Duration::from_secs(20), "there's no note");
        app.wait(Duration::from_millis(5)).await;
    }
    // It moves for a moment.
    app.wait(Duration::from_millis(400)).await;
}

/// Waits until the keys go to the panel.
async fn until_in_panel(app: &mut Driver) {
    let area = app.frame_now(|frame, _| frame.area().clone());
    let start = Instant::now();
    while !app.window(|window, cx| area.read(cx).has_focus(window, cx)) {
        assert!(start.elapsed() < app.patience, "the panel has no focus");
        app.wait(Duration::from_millis(5)).await;
    }
    assert!(app.is_there("panel-menu"));
}

async fn commands(app: &mut Driver) {
    start(app).await;
    let script = [publish("kitchen.ts"), say("There it is.")];
    app.write(&prompt("Make a kitchen", &script));
    app.press("enter");
    app.until_it("panel", |frame, cx| says(frame, cx, "0 cups"))
        .await;
    app.until_turns(1).await;

    // In the prompt, as a whole.
    app.until_editor().await;
    app.type_in("/kitchen.brew 3");
    app.press("enter");
    app.until_it("coffee", |frame, cx| says(frame, cx, "3 cups"))
        .await;
    assert!(app.look(|pane, cx| pane.editor.read(cx).is_empty()));
    until_note(app).await;
    app.picture("1-answer");

    // Whoever doesn't know the name finds it.
    app.type_in("/coffee");
    app.until_pane("commands", |pane, cx| {
        pane.editor.read(cx).suggested().len() == 2
    })
    .await;
    app.picture("2-suggested");
    app.press("enter");
    app.type_in("2");
    app.press("enter");
    app.until_it("more coffee", |frame, cx| says(frame, cx, "5 cups"))
        .await;

    app.hold("ctrl-shift-b");
    app.until_it("a cup by key", |frame, cx| says(frame, cx, "6 cups"))
        .await;

    // The key of the panel goes there and hides it, as the one for all panels does.
    for key in ["ctrl-shift-y", "f9"] {
        app.press(key);
        until_in_panel(app).await;
        app.press(key);
        app.until_editor().await;
        assert!(!app.is_there("panel-menu"), "{key}");
    }
    app.press("ctrl-shift-y");
    until_in_panel(app).await;
    app.press("escape");
    app.until_editor().await;
    assert!(app.is_there("panel-menu"));
    app.until_it("only one cup by key", |frame, cx| says(frame, cx, "6 cups"))
        .await;

    // From the list, with a question.
    app.press("f1");
    app.type_in("kitchen");
    app.picture("3-list");
    app.type_in(" spill");
    app.press("enter");
    app.until_dialog(true).await;
    app.picture("4-asks");
    app.press("escape");
    app.until_dialog(false).await;
    app.press("f1");
    app.type_in("spill");
    app.press("enter");
    app.until_dialog(true).await;
    app.press("tab");
    app.press("enter");
    app.until_it("nothing", |frame, cx| says(frame, cx, "0 cups"))
        .await;
    app.until_dialog(false).await;

    app.type_in("/kitchen.burn");
    app.press("enter");
    // The user can repair it and try it again.
    let failed = "/kitchen.burn";
    app.until_pane("the text again", |pane, cx| draft(pane, cx) == failed)
        .await;
    app.wait(Duration::from_millis(400)).await;
    app.picture("5-failed");
    app.press("ctrl-a");
    app.type_in("/kitchen.explain");
    app.press("enter");
    app.until_dialog(true).await;
    app.picture("6-long-answer");
    app.press("escape");
    app.until_dialog(false).await;

    // The agent has heard of none of this.
    app.until_turns(1).await;

    // Sepulkit keeps its own keys. A command can also be the first thing in a session.
    app.press("ctrl-n");
    app.until_pane("page for a new session", |pane, _| pane.is_new())
        .await;
    app.press("ctrl-shift-b");
    app.wait(Duration::from_millis(300)).await;
    app.picture("7-no-folder");
    app.press("enter");
    app.until_pane("folder", |pane, cx| pane.folder(cx).is_some())
        .await;
    app.until_editor().await;
    app.press("ctrl-m");
    app.type_in("small");
    app.press("enter");
    let is_small = |pane: &Pane, cx: &App| pane.model(cx).is_some_and(|it| it.id.contains("small"));
    app.until_pane("another model", is_small).await;
    app.press("ctrl-shift-b");
    app.until_pane("a session", |pane, _| !pane.is_new()).await;
    app.until_pane("the same model", is_small).await;
    app.until_it("the first cup here", |frame, cx| says(frame, cx, "1 cups"))
        .await;
    app.until_chat("an empty chat", |chat| {
        chat.turns.is_empty() && chat.active_turn.is_none()
    })
    .await;
    app.picture("8-new-session");
}

/// Waits until the panel is there with this text, or until there's none.
pub async fn until_panel(app: &mut Driver, text: Option<&str>) {
    app.until_it("panel", |frame, cx| match text {
        Some(text) => says(frame, cx, text),
        None => frame.area().read(cx).panel(cx).is_none(),
    })
    .await;
}

async fn manage(app: &mut Driver) {
    start(app).await;
    app.write(&prompt("Count", &[publish("counter.ts"), say("Done.")]));
    app.press("enter");
    until_panel(app, Some("0 so far")).await;
    app.until_turns(1).await;
    app.click_label("One more");
    until_panel(app, Some("1 so far")).await;

    // The next version never comes to an end.
    let bad = COUNTER.replace("void sessionState.count++", "{ for (;;); }");
    std::fs::write(Path::new(&project()).join("counter.ts"), bad).unwrap();
    app.until_editor().await;
    app.write(&prompt("Faster", &[publish("counter.ts"), say("Done.")]));
    app.press("enter");
    app.until_turns(2).await;
    // Whoever has clicked hears about it where they have clicked.
    app.click_label("One more");
    app.until_it("the reason", |frame, cx| {
        let panel = frame.area().read(cx).panel(cx).unwrap();
        let failed = panel.read(cx).failed();
        failed.is_some_and(|failed| failed.contains("went back to version 1"))
    })
    .await;
    until_panel(app, Some("1 so far")).await;
    app.picture("1-went-back");
    app.press("ctrl-shift-e");
    app.until_dialog(true).await;
    app.click_label("counter");
    app.wait(Duration::from_millis(300)).await;
    app.picture("2-one");

    // With all of them, and switching one off and on.
    app.click("all-extensions");
    app.wait(Duration::from_millis(100)).await;
    app.picture("3-all");
    app.click_label("Switch counter on or off");
    until_panel(app, None).await;
    app.wait(Duration::from_millis(300)).await;
    app.click_label("Switch counter on or off");
    until_panel(app, Some("1 so far")).await;
    app.wait(Duration::from_millis(300)).await;
    app.click_label("Safe mode");
    until_panel(app, None).await;
    app.picture("4-safe");
    app.click_label("Safe mode");
    until_panel(app, Some("1 so far")).await;
    app.click_label("counter");
    app.until_there("changes-2").await;
    app.click("changes-2");
    app.wait(Duration::from_millis(600)).await;
    app.picture("5-changes");
    app.press("escape");
    app.until_dialog(false).await;

    // A secret is asked for once the extension is there.
    app.until_editor().await;
    app.write(&prompt(
        "Open the vault",
        &[publish("vault.ts"), say("Done.")],
    ));
    app.press("enter");
    app.until_pane("a question", |pane, cx| pane.is_asking(cx))
        .await;
    app.answer(true).await;
    until_note(app).await;
    app.picture("6-needs-a-secret");
    app.click_label("Enter it");
    app.until_dialog(true).await;
    app.click_label("VAULT_KEY");
    app.type_in("open sesame");
    app.picture("7-secret");
    app.press("enter");
    app.until_there("forget-VAULT_KEY").await;
    app.wait(Duration::from_millis(300)).await;
    app.picture("8-has-a-secret");

    app.click_label("Remove…");
    app.wait(Duration::from_millis(400)).await;
    app.picture("9-remove");
    app.click_label("Remove it");
    app.until_there("about-counter").await;
    app.wait(Duration::from_millis(300)).await;
    assert!(!app.is_there("about-vault"));
    app.picture("10-gone");

    // The user comes from a panel and removes it. Before the question is out of the way, they also
    // close the page. Then there's nothing left of what had the focus before.
    app.press("escape");
    app.until_editor().await;
    app.press("f9");
    until_in_panel(app).await;
    app.press("ctrl-shift-e");
    app.until_dialog(true).await;
    app.click_label("counter");
    app.wait(Duration::from_millis(400)).await;
    app.click_label("Remove…");
    app.wait(Duration::from_millis(400)).await;
    app.click_label("Remove it");
    until_panel(app, None).await;
    app.click_at(point(px(30.0), px(500.0)), MouseButton::Left, 1);
    app.until_dialog(false).await;
    app.until_editor().await;
}

async fn first(app: &mut Driver) {
    start(app).await;
    app.write(&prompt("Count", &[publish("counter.ts"), say("Done.")]));
    app.press("enter");
    until_panel(app, Some("0 so far")).await;
    app.until_turns(1).await;
    // The window saves what it looks like a moment later.
    app.wait(Duration::from_millis(700)).await;
}

async fn crash(app: &mut Driver) {
    until_panel(app, Some("0 so far")).await;
    std::fs::write(Path::new(&project()).join("ready"), "").unwrap();
    app.wait(Duration::from_secs(60)).await;
}

async fn after_two_crashes(app: &mut Driver) {
    app.until_turns(1).await;
    app.wait(Duration::from_millis(500)).await;
    until_panel(app, None).await;
    app.picture("1-safe");
    app.click_label("Show them again");
    until_panel(app, Some("0 so far")).await;
    app.picture("2-back");
    app.wait(Duration::from_millis(100)).await;
}

/// It has ended well, so everything is as always.
async fn after_that(app: &mut Driver) {
    until_panel(app, Some("0 so far")).await;
}

/// It takes longer than any test waits for it.
const LONG: &str = "/kitchen.roast";
const BREW: &str = "/kitchen.brew 5";

async fn long_command(app: &mut Driver) {
    app.until_it("panel", |frame, cx| says(frame, cx, "1 cups"))
        .await;
    app.until_editor().await;
    app.type_in(LONG);
    app.press("enter");
    app.wait(Duration::from_secs(1)).await;
    assert!(app.look(|pane, cx| pane.editor.read(cx).is_empty()));
    app.picture("works");
}

/// Nobody knows whether it was done, so the user decides. The same goes for one whose host is gone. After that, none waits
/// for the next host.
async fn commands_without_host(app: &mut Driver) {
    app.until_pane("the text again", |pane, cx| draft(pane, cx) == LONG)
        .await;
    app.until_it("panel", |frame, cx| says(frame, cx, "1 cups"))
        .await;
    app.picture("1-text");
    app.until_editor().await;
    app.press("enter");
    app.until_pane("no text", |pane, cx| draft(pane, cx).is_empty())
        .await;
    // It says that it's working.
    until_note(app).await;
    tell_the_rig("runs");
    app.until_pane("the text once more", |pane, cx| draft(pane, cx) == LONG)
        .await;
    app.picture("2-lost");
    app.until_editor().await;
    app.press("ctrl-a");
    app.type_in(BREW);
    app.press("enter");
    app.wait(Duration::from_secs(1)).await;
    app.picture("3-nobody-there");
    assert_eq!(app.look(draft), BREW);
}

async fn commands_again(app: &mut Driver) {
    app.until_pane("the text", |pane, cx| draft(pane, cx) == BREW)
        .await;
    app.until_it("panel", |frame, cx| says(frame, cx, "1 cups"))
        .await;
    app.until_editor().await;
    app.press("enter");
    app.until_it("coffee", |frame, cx| says(frame, cx, "6 cups"))
        .await;
    app.until_pane("no text", |pane, cx| draft(pane, cx).is_empty())
        .await;
}

/// The agent switches to one of the themes in `colours.ts`.
fn show_ink() -> Step {
    let ink = json!({ "extension": "colours", "theme": "ink" }).to_string();
    call("ext", json!({ "tool": "sepulkit.show", "arguments": ink }))
}

/// The background of the window, such as `#fdfdfd`.
fn background(app: &mut Driver) -> String {
    let color = app.window(|_, cx| cx.theme().background.to_rgb());
    let byte = |part: f32| (part * 255.0).round() as u8;
    let (red, green, blue) = (byte(color.r), byte(color.g), byte(color.b));
    format!("#{red:02x}{green:02x}{blue:02x}")
}

async fn until_background(app: &mut Driver, expected: &str) {
    let start = Instant::now();
    loop {
        let now = background(app);
        if now == expected {
            break;
        }
        let is_late = start.elapsed() > Duration::from_secs(20);
        assert!(!is_late, "the background is {now} instead of {expected}");
        app.wait(Duration::from_millis(5)).await;
    }
    app.wait(Duration::from_millis(100)).await;
}

pub fn choose_in_list(app: &mut Driver, text: &str) {
    app.press("f1");
    app.type_in(text);
    app.press("enter");
}

const OWN: &str = "#fdfdfd";
const INK: &str = "#10131a";
const PAPER: &str = "#faf4e8";
const RED: &str = "#1a1013";
const DARK: &str = "#1c1e21";

async fn themes(app: &mut Driver) {
    start(app).await;
    assert_eq!(background(app), OWN);
    let script = [
        publish("colours.ts"),
        show_ink(),
        say("How do you like it?"),
    ];
    app.write(&prompt("Make the window dark blue", &script));
    app.press("enter");
    until_background(app, INK).await;
    until_note(app).await;
    app.until_turns(1).await;
    app.picture("1-ink");
    app.click_label("Undo");
    until_background(app, OWN).await;

    choose_in_list(app, "theme paper");
    until_background(app, PAPER).await;
    app.picture("2-paper");
    app.press("f1");
    app.type_in("colours");
    app.picture("3-list");
    app.press("escape");
    app.press("ctrl-,");
    app.until_dialog(true).await;
    app.picture("4-settings");
    app.click_label("Ink");
    app.click_label("Dark");
    until_background(app, INK).await;
    app.picture("5-settings-dark");
    app.press("escape");
    app.until_dialog(false).await;

    // The next version changes the window at once.
    let new = COLOURS.replace(INK, RED);
    std::fs::write(Path::new(&project()).join("colours.ts"), new).unwrap();
    app.until_editor().await;
    app.write(&prompt("More red", &[publish("colours.ts"), say("Done.")]));
    app.press("enter");
    until_background(app, RED).await;
    app.until_turns(2).await;
}

async fn themes_again(app: &mut Driver) {
    // Nobody has to wait for the host to see the right colours.
    assert_eq!(background(app), RED);
    tell_the_rig("alone");
    app.until_turns(2).await;
    app.until_editor().await;
    // A theme goes with its extension.
    let off = json!({ "tool": "sepulkit.turnOff", "arguments": r#"{"extension":"colours"}"# });
    app.write(&prompt("Switch it off", &[call("ext", off), say("Done.")]));
    app.press("enter");
    app.until_pane("a question", |pane, cx| pane.is_asking(cx))
        .await;
    app.answer(true).await;
    until_background(app, DARK).await;
    app.until_turns(3).await;
    app.picture("6-off");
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
    app.press("f9");
    for (keys, left) in answers {
        app.click_label("Delete one");
        app.until_dialog(true).await;
        app.picture("3-asks");
        for key in keys {
            app.press(key);
        }
        app.until_dialog(false).await;
        app.until_it(left, |frame, cx| says(frame, cx, left)).await;
        // With one more Enter, nobody sends a prompt by mistake.
        until_in_panel(app).await;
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
    let find = |frame: &Frame, cx: &App| {
        let panel = frame.area().read(cx).panel(cx)?;
        let place = panel.read(cx).place_of("Tue", cx)?;
        (visible(frame, cx).start == 0).then_some(place)
    };
    let tuesday = app.until("the start of the list", find).await;
    app.picture("8-lists");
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

    // Nobody else has this one yet.
    show(app, "controls").await;
    app.click_label("Notes");
    app.press("ctrl-a");
    app.type_in("Not sent yet");
    app.wait(Duration::from_secs(1)).await;
}

async fn gallery_again(app: &mut Driver) {
    app.until_it("panel", |frame, cx| says(frame, cx, "notes 11,"))
        .await;
    app.until_field("Notes", "Not sent yet").await;
    app.picture("11-again");
    let is_saved = || {
        let saved = std::fs::read_to_string(data().join("desktop/window.json"));
        saved.unwrap().contains("Not sent yet")
    };
    assert!(is_saved());
    app.click_label("Notes");
    app.press("ctrl-enter");
    app.until_it("notes", |frame, cx| says(frame, cx, "notes 12,"))
        .await;
    app.wait(Duration::from_secs(1)).await;
    assert!(!is_saved(), "the extension has it now");
}

/// The numbers of the visible rows.
fn visible(frame: &Frame, cx: &App) -> Range<usize> {
    let panel = frame.area().read(cx).panel(cx);
    panel.map_or(0..0, |panel| panel.read(cx).visible(cx))
}
