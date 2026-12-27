//! What people do with the app.

use std::{env, path::PathBuf, process::Command, time::Duration};

use ahp_types::state::{PendingMessageKind, ToolCallState, TurnState};
use gpui_kit::App;
use kedge_desktop::{
    sessions::State,
    view::{frame::Frame, pane::Pane},
};
use kedge_tests::script::{Step, call, prompt, say};
use serde_json::json;

use crate::{
    driver::{Driver, Part, Test, play as play_with},
    rig::{Rig, calls},
    windows,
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
    ("everything_is_as_it_was_after_a_restart", || {
        let rig = Rig::with_host();
        Part::start(&rig, "restart/before").finish();
        Part::start(&rig, "restart/after").finish();
    }),
    ("a_crash_loses_nothing", || {
        let rig = Rig::with_host();
        let before = Part::start(&rig, "crash/before");
        rig.wait_for_file("typed");
        // It takes this long at most until a draft is safe.
        std::thread::sleep(Duration::from_secs(1));
        before.kill();
        Part::start(&rig, "crash/after").finish();
    }),
    ("the_host_can_be_restarted", || {
        let rig = Rig::with_host();
        let part = Part::start(&rig, "host");
        rig.wait_for_file("works");
        rig.kill_host();
        rig.start_host();
        part.finish();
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
        Part::start_with(&rig, "live/before", &variables).finish();
        Part::start_with(&rig, "live/after", &variables).finish();
        let end = rig.kedge(&["stop-host"]).status().unwrap();
        assert!(end.success());
    }),
];

fn one_part(name: &str) {
    let rig = Rig::with_host();
    Part::start(&rig, name).finish();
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
        "restart/before" => play_with(before_a_restart),
        "restart/after" => play_with(after_a_restart),
        "crash/before" => play_with(before_a_crash),
        "crash/after" => play_with(after_a_crash),
        "host" => play_with(while_the_host_restarts),
        "live/before" => play_with(live_before),
        "live/after" => play_with(live_after),
        _ => panic!("nobody knows the part {part}"),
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
async fn start(app: &mut Driver) {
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
    crate::desktop::assert_hidden();
    let mut app = Command::new(env!("CARGO_BIN_EXE_kedge-test-desktop"))
        .spawn()
        .unwrap();
    let mut window = None;
    crate::rig::wait_until("a window", || {
        assert_eq!(app.try_wait().unwrap(), None, "it has ended");
        window = windows::of(app.id());
        window.is_some()
    });
    windows::close(window.unwrap());
    let end = app.wait().unwrap();
    assert!(end.success(), "{end}");
    let state = std::fs::read_to_string(data().join("desktop/window.json")).unwrap();
    assert!(state.contains("width"), "{state}");
    let log = std::fs::read_to_string(data().join("logs/desktop.log")).unwrap();
    assert!(!log.contains("ERROR") && !log.contains("WARN"), "{log}");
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
    app.click("stop");
    app.until_chat("the end of the turn", |chat| {
        let last = chat.turns.last();
        last.is_some_and(|turn| turn.state == TurnState::Cancelled)
    })
    .await;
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
    app.type_in("Half a sen");
    tell_the_rig("typed");
    app.wait(Duration::from_secs(60)).await;
}

async fn after_a_crash(app: &mut Driver) {
    app.until_turns(1).await;
    app.until_pane("draft", |pane, cx| draft(pane, cx) == "Half a sen")
        .await;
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
