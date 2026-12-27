//! What people do with the app.

use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use ahp_types::state::{ChatState, PendingMessageKind, ToolCallState, TurnState};
use gpui_kit::App;
use kedge_desktop::{
    sessions::State,
    settings::{Appearance, Settings, TextSize},
    view::{frame::Frame, pane::Pane},
};
use kedge_editor::Part;
use kedge_tests::script::{Step, call, prompt, say};
use serde_json::json;

use crate::{
    copilot::Copilot,
    desktop,
    driver::{Driver, Part as Process, Test, play as play_with},
    extensions,
    rig::{Rig, calls},
    screen, speed, windows,
};

pub const ALL: &[Test] = &[
    ("the_program_starts_and_ends", || one_part("program")),
    ("a_whole_task", || one_part("a_whole_task")),
    ("prompts_go_out_now_or_later", || one_part("now_or_later")),
    ("waiting_prompts_can_be_changed", || one_part("waiting")),
    ("the_user_allows_and_denies", || one_part("questions")),
    ("the_user_stops_the_agent", || one_part("stop")),
    ("a_session_gets_another_model", || one_part("models")),
    ("sessions_are_renamed_archived_and_deleted", || {
        one_part("sessions");
    }),
    ("files_and_skills_are_suggested", || one_part("suggestions")),
    ("whoever_looks_away_is_told", || one_part("alerts")),
    ("settings_count_at_once_and_stay", || {
        let rig = Rig::with_host();
        Process::start(&rig, "settings/before").finish();
        Process::start(&rig, "settings/after").finish();
    }),
    ("sessions_of_copilot_can_go_on", || {
        let copilot = Copilot::new();
        let rig = Rig::with_copilot(copilot.home());
        write_session(&copilot, &rig);
        rig.start_host();
        Process::start(&rig, "copilot").finish();
    }),
    ("everything_is_as_it_was_after_a_restart", || {
        let rig = Rig::with_host();
        Process::start(&rig, "restart/before").finish();
        Process::start(&rig, "restart/after").finish();
    }),
    ("a_crash_loses_nothing", || {
        let rig = Rig::with_host();
        let before = Process::start(&rig, "crash/before");
        rig.wait_for_file("typed");
        // It takes this long at most until a draft is safe.
        std::thread::sleep(Duration::from_secs(1));
        before.kill();
        Process::start(&rig, "crash/after").finish();
    }),
    (
        "a_panel_of_an_extension_comes_and_works",
        extensions::a_panel_comes_and_works,
    ),
    (
        "a_panel_can_have_all_kinds_of_parts",
        extensions::a_panel_can_have_all_kinds_of_parts,
    ),
    ("the_host_can_be_restarted", || {
        let rig = Rig::with_host();
        let part = Process::start(&rig, "host");
        rig.wait_for_file("works");
        rig.kill_host();
        rig.start_host();
        part.finish();
    }),
];

/// These take long or cost money.
pub const ON_REQUEST: &[Test] = &[
    ("measure", speed::measure),
    ("on_screen", screen::on_screen),
    // For whoever wants to see their own sessions of Copilot in Kedge. `KEDGE_TEST_COPILOT` is
    // Copilot's folder. The pictures in `KEDGE_PICTURES` are as private as the sessions.
    ("look_at_copilot", || {
        let home = env::var_os("KEDGE_TEST_COPILOT").expect("KEDGE_TEST_COPILOT is missing");
        let rig = Rig::with_copilot(Path::new(&home));
        // Only what's opened is copied.
        rig.set(&json!({ "import_in_background": false }));
        rig.start_host();
        Process::start(&rig, "look").finish();
    }),
    ("live_task", || {
        let rig = Rig::new();
        let host = env::current_exe().unwrap();
        let host = host
            .ancestors()
            .find(|it| it.ends_with("debug") || it.ends_with("release"));
        let host = host
            .unwrap()
            .join(format!("kedge-host{}", env::consts::EXE_SUFFIX));
        assert!(host.exists(), "build kedge-host first");
        // Nothing of the user's own sessions should be in the pictures.
        let copilot = rig.place.folder.parent().unwrap().join("copilot");
        let variables = [
            ("KEDGE_HOST", host.as_os_str()),
            ("COPILOT_HOME", copilot.as_os_str()),
        ];
        Process::start_with(&rig, "live/before", &variables).finish();
        Process::start_with(&rig, "live/after", &variables).finish();
        let end = rig.kedge(&["stop-host"]).status().unwrap();
        assert!(end.success());
    }),
];

fn one_part(name: &str) {
    let rig = Rig::with_host();
    Process::start(&rig, name).finish();
}

impl Rig {
    /// A part of the test leaves this file when it has come so far.
    fn wait_for_file(&self, name: &str) {
        let file = self.place.folder.join(name);
        crate::rig::wait_until(name, || file.exists());
    }
}

/// Plays the part with this name.
pub fn play(part: &str) {
    match part {
        "program" => program(),
        "a_whole_task" => play_with(a_whole_task),
        "now_or_later" => play_with(now_or_later),
        "waiting" => play_with(waiting),
        "questions" => play_with(questions),
        "stop" => play_with(stop),
        "models" => play_with(models),
        "sessions" => play_with(sessions),
        "suggestions" => play_with(suggestions),
        "alerts" => play_with(alerts),
        "settings/before" => play_with(change_settings),
        "settings/after" => play_with(see_settings),
        "copilot" => play_with(imported),
        "restart/before" => play_with(before_a_restart),
        "restart/after" => play_with(after_a_restart),
        "crash/before" => play_with(before_a_crash),
        "crash/after" => play_with(after_a_crash),
        "host" => play_with(while_the_host_restarts),
        "measure" => speed::play_measure(),
        "on_screen" => screen::play(),
        "look" => play_with(look_at_copilot),
        "live/before" => play_with(live_before),
        "live/after" => play_with(live_after),
        part => extensions::play(part),
    }
}

fn data() -> PathBuf {
    env::var_os("KEDGE_FOLDER").unwrap().into()
}

/// Where the rig wants the agent to work.
fn project() -> String {
    let project = data().parent().unwrap().join("project");
    project.to_str().unwrap().to_owned()
}

fn tell_the_rig(name: &str) {
    std::fs::write(data().join(name), "").unwrap();
}

/// This command won't end before [`release`].
fn hold(id: &str) {
    tell_the_rig(&format!("{id}.hold"));
}

fn release(id: &str) {
    std::fs::remove_file(data().join(format!("{id}.hold"))).unwrap();
}

/// The first session, in a trusted folder.
pub async fn start(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.write(&project());
    app.press("enter");
    app.until_pane("folder", |pane, cx| pane.folder(cx).is_some())
        .await;
    app.click("trust");
    app.until_editor().await;
}

async fn send(app: &mut Driver, title: &str, steps: &[Step]) {
    app.write(&prompt(title, steps));
    app.press("enter");
}

/// The first lines of the prompts that wait, and when the agent gets them.
fn waiting_prompts(pane: &Pane, cx: &App) -> Vec<(String, PendingMessageKind)> {
    let chat = pane.state(cx);
    let waiting = chat.and_then(|chat| chat.queued_messages.as_ref());
    let waiting = waiting.into_iter().flatten().map(|waiting| {
        let line = waiting.message.text.lines().next().unwrap_or_default();
        (
            line.to_owned(),
            waiting.kind.unwrap_or(PendingMessageKind::Queued),
        )
    });
    waiting.collect()
}

fn draft(pane: &Pane, cx: &App) -> String {
    pane.editor.read(cx).draft().prompt().plain_text()
}

/// What the list says about the session with this title.
fn state_of(frame: &Frame, title: &str, cx: &App) -> Option<State> {
    let mut entries = frame.hosts().read(cx).entries();
    let entry = entries.find(|entry| entry.title == title && !entry.is_archived)?;
    Some(entry.state)
}

/// What a double click does. The other tests start the app in their own process.
fn program() {
    desktop::assert_hidden();
    let mut app = Command::new(env!("CARGO_BIN_EXE_kedge-test-desktop"))
        .spawn()
        .unwrap();
    let mut window = None;
    crate::rig::wait_until("a window", || {
        assert_eq!(app.try_wait().unwrap(), None, "it has ended");
        window = windows::of(app.id());
        window.is_some()
    });
    // A second one only shows the window of the first.
    let second = Command::new(env!("CARGO_BIN_EXE_kedge-test-desktop"))
        .status()
        .unwrap();
    assert!(second.success(), "{second}");
    assert_eq!(app.try_wait().unwrap(), None, "the first one has ended");
    windows::close(window.unwrap());
    let end = app.wait().unwrap();
    assert!(end.success(), "{end}");
    let state = std::fs::read_to_string(data().join("desktop/window.json")).unwrap();
    assert!(state.contains("width"), "{state}");
    let log = std::fs::read_to_string(data().join("logs/desktop.log")).unwrap();
    // GPUI has some of its own, because it can't find the mouse on this desktop.
    let is_ours = |line: &str| line.contains("ERROR kedge") || line.contains("WARN kedge");
    assert!(!log.lines().any(is_ours), "{log}");
    assert!(log.contains("the app was started again"), "{log}");
}

async fn a_whole_task(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.picture("1-start");
    app.write(&project());
    app.press("enter");
    app.until_pane("folder", |pane, cx| pane.folder(cx).is_some())
        .await;
    app.picture("2-trust");
    app.click("trust");
    app.until_editor().await;
    let script = [
        Step {
            think: "Let me see.".into(),
            ..call("run", json!({ "id": "look", "lines": 3 }))
        },
        say("Everything is **fine**."),
    ];
    app.write(&prompt("Have a look", &script));
    app.picture("3-prompt");
    app.press("enter");
    app.until_turns(1).await;
    app.until_pane("title", |pane, cx| pane.title(cx) == "Have a look")
        .await;
    // The user is looking at it, so it isn't news.
    app.until_it("a quiet list", |frame, cx| {
        state_of(frame, "Have a look", cx) == Some(State::Quiet)
    })
    .await;
    app.picture("4-done");
}

async fn now_or_later(app: &mut Driver) {
    start(app).await;
    hold("first");
    let first = call("run", json!({ "id": "first" }));
    send(app, "Start", &[first, say("Never said")]).await;
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;

    app.write(&prompt("Later", &[say("Third")]));
    app.press("alt-enter");
    app.until_pane("prompt for later", |pane, cx| {
        waiting_prompts(pane, cx) == [("Later".into(), PendingMessageKind::Queued)]
    })
    .await;
    app.write(&prompt("Now", &[say("Second")]));
    app.picture("two-ways");
    app.click("send");
    app.until_pane("prompt for now", |pane, cx| {
        let waiting = waiting_prompts(pane, cx);
        waiting.contains(&("Now".into(), PendingMessageKind::Steering)) && waiting.len() == 2
    })
    .await;
    app.picture("waiting");
    release("first");
    app.until_turns(3).await;
    app.until_chat("right order", |chat| {
        let turns = chat.turns.iter();
        let titles = turns.map(|turn| turn.message.text.lines().next().unwrap_or_default());
        titles.eq(["Start", "Now", "Later"])
    })
    .await;
}

async fn waiting(app: &mut Driver) {
    start(app).await;
    hold("first");
    let first = call("run", json!({ "id": "first" }));
    send(app, "Start", &[first, say("Done")]).await;
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    for title in ["One", "Two", "Three"] {
        app.write(title);
        app.press("alt-enter");
        app.until_pane("empty prompt", |pane, cx| draft(pane, cx).is_empty())
            .await;
    }
    let is = |expected: &'static [&'static str]| {
        move |pane: &Pane, cx: &App| {
            let waiting = waiting_prompts(pane, cx).into_iter();
            waiting
                .map(|(line, _)| line)
                .eq(expected.iter().map(|it| it.to_string()))
        }
    };
    app.until_pane("three waiting prompts", is(&["One", "Two", "Three"]))
        .await;

    // The last one goes up, and the one below it is changed. The draft stays.
    app.write("A draft");
    app.press("alt-up");
    app.press("alt-up");
    app.until_pane("new order", is(&["One", "Three", "Two"]))
        .await;
    app.press("down");
    app.press("enter");
    app.until_pane("prompt in the editor", |pane, cx| {
        pane.editor.read(cx).changing().is_some()
    })
    .await;
    app.picture("changing");
    app.write(" and a half");
    app.press("enter");
    app.until_pane("changed prompt", is(&["One", "Three", "Two and a half"]))
        .await;
    app.until_pane("draft", |pane, cx| draft(pane, cx) == "A draft")
        .await;
    app.press("alt-up");
    app.press("up");
    app.press("delete");
    app.until_pane("one prompt less", is(&["One", "Two and a half"]))
        .await;
    // Without the list, there's still a sign if another session needs the user.
    app.press("ctrl-shift-l");
    app.picture("no-list");
    release("first");
    app.until_turns(3).await;
}

async fn questions(app: &mut Driver) {
    start(app).await;
    let ask = |id: &str| call("run", json!({ "id": id, "ask": true }));
    send(app, "May I?", &[ask("yes"), ask("no"), say("Fine")]).await;
    for (index, is_allowed) in [(0, true), (1, false)] {
        app.until_chat("a question", |chat| {
            let turn = chat.active_turn.as_ref();
            let parts = turn
                .map(|turn| &turn.response_parts[..])
                .unwrap_or_default();
            let is_asked =
                |call: &ToolCallState| matches!(call, ToolCallState::PendingConfirmation(_));
            calls(parts).nth(index).is_some_and(is_asked)
        })
        .await;
        app.until_it("a list that says so", |frame, cx| {
            state_of(frame, "May I?", cx) == Some(State::Asks)
        })
        .await;
        app.picture(if is_allowed {
            "question"
        } else {
            "second-question"
        });
        app.answer(is_allowed).await;
    }
    app.until_turns(1).await;
    app.until_chat("the right answers", |chat| {
        let mut calls = calls(&chat.turns[0].response_parts);
        let first = calls
            .next()
            .is_some_and(|it| matches!(it, ToolCallState::Completed(_)));
        first
            && calls
                .next()
                .is_some_and(|it| matches!(it, ToolCallState::Cancelled(_)))
    })
    .await;
}

async fn stop(app: &mut Driver) {
    start(app).await;
    hold("long");
    send(
        app,
        "Work",
        &[call("run", json!({ "id": "long" })), say("Done")],
    )
    .await;
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    app.write("Not yet");
    app.press("alt-enter");
    app.until_pane("waiting prompt", |pane, cx| {
        waiting_prompts(pane, cx).len() == 1
    })
    .await;
    let is_stopped = |chat: &ChatState| {
        let last = chat.turns.last();
        last.is_some_and(|turn| turn.state == TurnState::Cancelled)
    };
    // The first Escape only says what the second one does.
    app.press("escape");
    app.wait(Duration::from_millis(300)).await;
    app.picture("escape");
    assert!(app.look(|pane, cx| pane.state(cx).unwrap().active_turn.is_some()));
    app.press("escape");
    app.until_chat("the end of the turn", is_stopped).await;
    // It waits until the user says so.
    app.until_pane("waiting prompt", |pane, cx| {
        waiting_prompts(pane, cx).len() == 1
    })
    .await;
    app.picture("stopped");
    app.click(("start", 0_usize));
    app.until_chat("the other turn", |chat| {
        chat.active_turn.is_none() && chat.turns.len() == 2
    })
    .await;

    send(app, "Again", &[call("run", json!({ "id": "long" }))]).await;
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    app.click("stop");
    app.until_chat("the end of the turn", is_stopped).await;
}

async fn models(app: &mut Driver) {
    start(app).await;
    let name = |pane: &Pane, cx: &App| pane.model(cx).map(|model| model.id);
    let before = app
        .until("a model", |frame, cx| name(frame.pane()?.read(cx), cx))
        .await;
    // For a session that doesn't exist yet.
    app.press("ctrl-m");
    app.press("down");
    app.picture("menu");
    app.press("enter");
    app.until_pane("another model", |pane, cx| {
        name(pane, cx) != Some(before.clone())
    })
    .await;
    send(app, "Hello", &[say("Hi")]).await;
    app.until_turns(1).await;
    app.until_pane("the chosen model", |pane, cx| {
        let used = pane
            .state(cx)
            .and_then(|chat| chat.turns[0].message.model.clone());
        used.is_some_and(|used| Some(used.id) == name(pane, cx))
    })
    .await;
    // And back, in the session.
    app.press("ctrl-m");
    app.press("up");
    app.press("enter");
    app.until_pane("the first model again", |pane, cx| {
        name(pane, cx) == Some(before.clone())
    })
    .await;
}

async fn sessions(app: &mut Driver) {
    start(app).await;
    send(app, "One", &[say("1")]).await;
    app.until_turns(1).await;
    app.press("f2");
    app.write("Another name");
    app.press("enter");
    app.until_it("another name", |frame, cx| {
        state_of(frame, "Another name", cx).is_some()
    })
    .await;

    // The folder of the first session is the first choice for the next one.
    app.press("ctrl-n");
    app.until_pane("page for a new session", |pane, _| pane.is_new())
        .await;
    app.press("enter");
    app.until_editor().await;
    send(app, "Two", &[say("2")]).await;
    app.until_turns(1).await;
    app.press("ctrl-tab");
    app.until_pane("the first session", |pane, cx| {
        pane.title(cx) == "Another name"
    })
    .await;
    app.press("ctrl-k");
    app.write("two");
    app.press("enter");
    app.until_pane("the second session", |pane, cx| pane.title(cx) == "Two")
        .await;

    // The other one doesn't have to be open for this. Below the name of the project, it's the
    // second one, because the search is over.
    app.choose_in_menu(("session", 2_usize), 3).await;
    app.until_it("an archived session", |frame, cx| {
        state_of(frame, "Another name", cx).is_none()
    })
    .await;
    app.until_pane("the second session", |pane, cx| pane.title(cx) == "Two")
        .await;

    app.press("ctrl-shift-a");
    app.until_it("an archived session", |frame, cx| {
        state_of(frame, "Two", cx).is_none()
    })
    .await;
    app.press("ctrl-shift-a");
    app.until_it("the session again", |frame, cx| {
        state_of(frame, "Two", cx).is_some()
    })
    .await;
    app.press("ctrl-shift-u");
    app.until_it("something new", |frame, cx| {
        state_of(frame, "Two", cx) == Some(State::New)
    })
    .await;
    app.press("f1");
    app.write("delete");
    app.press("enter");
    app.wait(Duration::from_millis(500)).await;
    app.picture("delete");
    // Whoever presses Enter twice hasn't read the question.
    app.press("enter");
    app.wait(Duration::from_millis(500)).await;
    app.until_pane("the session is still there", |pane, cx| {
        pane.title(cx) == "Two"
    })
    .await;
    app.press("f1");
    app.write("delete");
    app.press("enter");
    app.wait(Duration::from_millis(500)).await;
    app.press("tab");
    app.press("enter");
    app.until_it("one session less", |frame, cx| {
        state_of(frame, "Two", cx).is_none() && frame.pane().is_none()
    })
    .await;
}

async fn suggestions(app: &mut Driver) {
    let project = PathBuf::from(project());
    let skill = project.join(".agents/skills/tidy");
    std::fs::create_dir_all(&skill).unwrap();
    let about = "---\nname: tidy\ndescription: Puts everything in its place\n---\nTidy up.\n";
    std::fs::write(skill.join("SKILL.md"), about).unwrap();
    std::fs::create_dir(project.join("src")).unwrap();
    std::fs::write(project.join("src/look.rs"), "").unwrap();
    start(app).await;
    app.write("See @look");
    let has = |label: &'static str| {
        move |pane: &Pane, cx: &App| {
            let suggested = pane.editor.read(cx).suggested();
            suggested.first().is_some_and(|it| it.label == label)
        }
    };
    app.until_pane("the file", has("look.rs")).await;
    app.picture("file");
    app.press("enter");
    app.until_pane("the file in the prompt", |pane, cx| {
        let draft = pane.editor.read(cx).draft();
        let mut parts = draft.prompt().parts.iter();
        parts.any(|part| matches!(part, Part::File(file) if file.path.ends_with("look.rs")))
    })
    .await;
    app.write(&prompt("", &[say("I see.")]));
    app.press("enter");
    app.until_turns(1).await;

    app.write("/ti");
    app.until_pane("the skill", has("/tidy")).await;
    app.picture("skill");
    app.press("enter");
    app.until_pane("the skill in the prompt", |pane, cx| {
        draft(pane, cx) == "/tidy "
    })
    .await;
    // The next session in this folder knows it from the start.
    app.press("ctrl-n");
    app.press("enter");
    app.until_editor().await;
    app.write("/ti");
    app.until_pane("the skill", has("/tidy")).await;
    app.press("enter");
    // Another session can be named, too.
    app.write("See");
    app.press("enter");
}

async fn alerts(app: &mut Driver) {
    start(app).await;
    hold("long");
    hold("more");
    let long = call("run", json!({ "id": "long" }));
    let ask = call("run", json!({ "id": "more", "ask": true }));
    send(app, "Work", &[long, ask, say("All **done**.")]).await;
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    app.leave().await;
    release("long");
    let texts = |frame: &Frame| -> Vec<String> {
        let alerts = frame.alerts().iter();
        alerts
            .map(|alert| format!("{}: {}", alert.title, alert.text))
            .collect()
    };
    app.until_it("a notification", |frame, _| {
        texts(frame) == ["Work: The agent needs your answer."]
    })
    .await;
    // Nobody can answer what they haven't seen.
    app.come_back().await;
    app.until_it("no notification", |frame, _| frame.alerts().is_empty())
        .await;
    app.answer(true).await;
    app.leave().await;
    release("more");
    app.until_it("another one", |frame, _| {
        texts(frame) == ["Work: All done."]
    })
    .await;
    // Whoever is back doesn't need it any more.
    app.come_back().await;
    app.until_it("a quiet list", |frame, cx| {
        frame.alerts().is_empty() && state_of(frame, "Work", cx) == Some(State::Quiet)
    })
    .await;
}

async fn change_settings(app: &mut Driver) {
    start(app).await;
    app.write("A prompt that says how large everything is.");
    app.press("ctrl-,");
    app.wait(Duration::from_millis(500)).await;
    app.click(("appearance", 2_usize));
    app.click(("text", 3_usize));
    app.click(("enter", 1_usize));
    app.wait(Duration::from_millis(500)).await;
    app.picture("page");
    app.press("escape");
    app.until_editor().await;
    app.press("ctrl-=");
    app.press("enter");
    app.until_pane("a new line", |pane, cx| draft(pane, cx).ends_with(".\n"))
        .await;
    app.picture("large");
}

async fn see_settings(app: &mut Driver) {
    app.until_editor().await;
    let settings = app.window(|_, cx| cx.global::<Settings>().clone());
    let expected = Settings {
        appearance: Appearance::Dark,
        text: TextSize::Huge,
        enter_is_new_line: true,
    };
    assert_eq!(settings, expected);
    app.picture("after");
}

/// As the Copilot CLI would have recorded it in the folder of the project, with a model that
/// doesn't exist any more.
fn write_session(copilot: &Copilot, rig: &Rig) {
    let mut log = copilot.session(1);
    let folder = rig.project();
    let about = format!(
        "id: {}\ncwd: {}\nclient_name: github/cli\nname: From Copilot\n",
        log.id,
        folder.display()
    );
    std::fs::write(log.folder.join("workspace.yaml"), about).unwrap();
    log.prompt("Ask somebody");
    log.call("1", "task", json!({ "prompt": "Look." }));
    let started = json!({ "toolCallId": "1", "agentDescription": "The one who looks" });
    log.add_for("a", "subagent.started", started);
    let asked = json!({ "content": "Look.", "source": "agent-main" });
    log.add_for("a", "user.message", asked);
    log.add_for("a", "assistant.message", json!({ "content": "I see." }));
    log.add_for("a", "subagent.completed", json!({ "toolCallId": "1" }));
    log.result("1", "I see.");
    log.reply("They see.");
}

async fn imported(app: &mut Driver) {
    app.until_it("the session of Copilot", |frame, cx| {
        state_of(frame, "From Copilot", cx).is_some()
    })
    .await;
    app.press("ctrl-k");
    app.write("copilot");
    app.press("enter");
    app.until_pane("all of it", |pane, cx| {
        let import = pane.extra(cx).import;
        import.is_some_and(|import| !import.is_coming) && pane.state(cx).is_some()
    })
    .await;
    app.until_turns(1).await;
    app.picture("notes");

    // What a sub-agent did can be read, and that's all.
    app.press("f7");
    app.press("down");
    app.press("enter");
    app.until_pane("the sub-agent", |pane, cx| !pane.can_write(cx))
        .await;
    app.until_turns(1).await;
    app.picture("sub-agent");
    app.press("escape");
    app.until_pane("the conversation", |pane, cx| {
        pane.chat == pane.key.chat() && pane.can_write(cx)
    })
    .await;

    // Its model is gone, so nothing is sent before the user has chosen another one.
    app.until_editor().await;
    app.write(&prompt("Go on", &[say("Yes.")]));
    app.press("enter");
    app.wait(Duration::from_millis(300)).await;
    app.picture("no-model");
    app.click(("model", 1_usize));
    app.press("enter");
    app.until_pane("a model", |pane, cx| !pane.extra(cx).model_missing)
        .await;
    app.click(("trust-it", 0_usize));
    app.until_pane("trust", |pane, cx| pane.extra(cx).trusted == Some(true))
        .await;
    app.until_editor().await;
    app.press("enter");
    app.until_turns(2).await;
    app.picture("goes-on");
}

/// What the agent has said at the end.
fn answer(app: &Driver) -> String {
    app.look(|pane, cx| {
        let turns = &pane.state(cx).unwrap().turns;
        json!(turns.last().unwrap().response_parts).to_string()
    })
}

async fn live_before(app: &mut Driver) {
    // The first time, Copilot's runtime has to be downloaded.
    app.patience = Duration::from_secs(400);
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.wait(Duration::from_secs(3)).await;
    app.picture("1-first-start");
    app.write(&project());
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
    app.write(&env::var("KEDGE_LIVE_MODEL").unwrap());
    app.picture("2-models");
    app.press("enter");
    app.until_editor().await;
    app.write(
        "Write a Python program that saves the first ten prime numbers in `primes.txt`, one in \
         each line. Run it, and tell me their sum in **one** short sentence.",
    );
    app.picture("3-prompt");
    app.press("enter");
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    for second in 1..=5 {
        app.wait(Duration::from_secs(1)).await;
        app.picture(&format!("4-work-{second}"));
    }
    app.until_turns(1).await;
    app.picture("5-done");
    let primes = std::fs::read_to_string(PathBuf::from(project()).join("primes.txt")).unwrap();
    assert_eq!(primes.lines().count(), 10, "{primes}");
    assert!(answer(app).contains("129"));

    // From now on, the agent has to ask.
    app.click("trust");
    app.press("down");
    app.press("enter");
    app.until_pane("no trust", |pane, cx| pane.extra(cx).trusted == Some(false))
        .await;
    app.write("Add the next prime number to the file.");
    app.press("enter");
    app.until_pane("a question", |pane, cx| pane.is_asking(cx))
        .await;
    app.answer(true).await;
    app.picture("6-question");
    while app.look(|pane, cx| pane.state(cx).unwrap().active_turn.is_some()) {
        app.wait(Duration::from_secs(2)).await;
        app.press("alt-y");
    }
    app.until_turns(2).await;
    app.picture("7-second-turn");
    app.write("Not sent yet");
}

async fn live_after(app: &mut Driver) {
    app.until_turns(2).await;
    app.until_pane("draft", |pane, cx| draft(pane, cx) == "Not sent yet")
        .await;
    app.picture("8-after-a-restart");
}

async fn before_a_restart(app: &mut Driver) {
    start(app).await;
    send(app, "Remember me", &[say("Yes")]).await;
    app.until_turns(1).await;
    app.write("Half a sen");
    app.press("ctrl-shift-l");
    // A prompt for a session that doesn't exist yet.
    app.press("ctrl-n");
    app.press("enter");
    app.until_editor().await;
    app.write("A new idea");
    app.press("ctrl-tab");
    app.until_pane("the first session", |pane, cx| {
        pane.title(cx) == "Remember me"
    })
    .await;
}

async fn after_a_restart(app: &mut Driver) {
    app.until_pane("same session", |pane, cx| pane.title(cx) == "Remember me")
        .await;
    app.until_turns(1).await;
    app.until_pane("draft", |pane, cx| draft(pane, cx) == "Half a sen")
        .await;
    app.until_editor().await;
    app.picture("same");
    app.press("ctrl-tab");
    app.until_pane("the new idea", |pane, cx| {
        pane.is_new() && draft(pane, cx) == "A new idea" && pane.folder(cx).is_some()
    })
    .await;
}

async fn before_a_crash(app: &mut Driver) {
    start(app).await;
    send(app, "Remember me", &[say("Yes")]).await;
    app.until_turns(1).await;
    // Nobody can write into a file as if it were a folder.
    let drafts = data().join("desktop").join("drafts");
    let aside = drafts.with_extension("aside");
    while std::fs::rename(&drafts, &aside).is_err() {
        app.wait(Duration::from_millis(5)).await;
    }
    std::fs::write(&drafts, "").unwrap();
    app.type_in("Half ");
    app.until_it("word about the disk", |frame, _| {
        frame.not_saved().is_some()
    })
    .await;
    app.picture("not-saved");
    std::fs::remove_file(&drafts).unwrap();
    std::fs::rename(&aside, &drafts).unwrap();
    app.until_it("disk that works", |frame, _| frame.not_saved().is_none())
        .await;
    app.type_in("a sen");
    tell_the_rig("typed");
    app.wait(Duration::from_secs(60)).await;
}

async fn after_a_crash(app: &mut Driver) {
    app.until_turns(1).await;
    app.until_pane("draft", |pane, cx| draft(pane, cx) == "Half a sen")
        .await;
}

/// Goes through the newest sessions. Says nothing about them but how long they took.
async fn look_at_copilot(app: &mut Driver) {
    app.until_it("sessions", |frame, cx| {
        frame.hosts().read(cx).entries().next().is_some()
    })
    .await;
    app.wait(Duration::from_secs(5)).await;
    app.picture("list");
    let count = env::var("KEDGE_COUNT").map_or(12, |count| count.parse().unwrap());
    for number in 0..count {
        let start = Instant::now();
        app.press("ctrl-pagedown");
        app.until_pane("a chat", |pane, cx| pane.state(cx).is_some())
            .await;
        println!(
            "{number:>2}: its end was there after {:.0?}",
            start.elapsed()
        );
        app.wait(Duration::from_millis(500)).await;
        app.picture(&format!("{number}-a"));
        app.until_pane("all of it", |pane, cx| {
            pane.state(cx).is_some_and(|chat| chat.activity.is_none())
        })
        .await;
        println!("    and all of it after {:.1?}", start.elapsed());
        app.wait(Duration::from_millis(500)).await;
        app.picture(&format!("{number}-b"));
    }
}

async fn while_the_host_restarts(app: &mut Driver) {
    start(app).await;
    let slow = call("run", json!({ "id": "slow", "ms": 3_000 }));
    send(app, "Go on", &[slow, say("Done")]).await;
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    tell_the_rig("works");
    app.until_it("lost connection", |frame, cx| {
        !frame.hosts().read(cx).here().is_connected()
    })
    .await;
    // Nobody has to wait for the host to write something.
    app.write(&prompt("While it's away", &[say("Back")]));
    app.press("enter");
    app.until_it("connection", |frame, cx| {
        frame.hosts().read(cx).here().is_connected()
    })
    .await;
    app.until_chat("both turns", |chat| {
        chat.active_turn.is_none()
            && chat.queued_messages.is_none()
            && chat
                .turns
                .last()
                .is_some_and(|turn| turn.message.text.starts_with("While"))
            && chat
                .turns
                .last()
                .is_some_and(|turn| turn.state == TurnState::Complete)
    })
    .await;
    app.picture("after");
}
