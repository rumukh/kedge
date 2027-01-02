//! The session is deleted where automations go on. They can only fail after that, so they get new ones.

use std::{fs, path::Path};

use sepulkit_link::files;

use super::*;
use crate::tests::{ask_to_delete, delete, project, until_told};

pub const ALL: &[Test] = &[
    ("what_has_lost_its_session_gets_new_ones", || {
        let rig = Rig::with_host();
        let part = Part::start(&rig, "automations/gone/deleted");
        rig.wait_for_file("made");
        add_there(&rig, "Daily", "every weekday at 9:00");
        add_there(&rig, "Call Anna", "tomorrow at 18:00");
        part.finish();
    }),
    ("whoever_has_no_folder_for_new_sessions_chooses_one", || {
        let rig = Rig::with_host();
        let folder = rig.project().join("old");
        fs::create_dir(&folder).unwrap();
        let part = Part::start(&rig, "automations/gone/folder");
        rig.wait_for_file("made");
        add_there(&rig, "Daily", "every weekday at 9:00");
        add_there(&rig, "Weekly", "every Monday at 9:00");
        rig.wait_for_file("deleted");
        // Its agent may still be there for a moment.
        wait_until("the end of the folder", || fs::remove_dir(&folder).is_ok());
        rig.tell("removed");
        part.finish();
    }),
    ("a_command_that_fails_needs_no_other_folder", || {
        let rig = Rig::with_host();
        rig.file("ready", "");
        let part = Part::start(&rig, "automations/gone/command");
        rig.wait_for_file("made");
        let there = ["--session", &first_session(&rig), "Look"];
        let daily = ["Daily", "--when", "every weekday at 9:00"];
        add(&rig, &[&daily, &["--if", IF_READY][..], &there].concat());
        part.finish();
    }),
    ("nobody_knows_where_a_session_without_its_file_was", || {
        let rig = Rig::with_host();
        let part = Part::start(&rig, "automations/gone/unknown");
        rig.wait_for_file("made");
        add_there(&rig, "Daily", "every weekday at 9:00");
        let session = first_session(&rig);
        let session = Talk::named(session.rsplit('/').next().unwrap());
        rig.kill_host();
        fs::remove_file(rig.file_of(&session)).unwrap();
        rig.start_host();
        // It only looks there once it needs that session.
        let run = rig.sepulkit(&["automation", "run", "Daily"]).output();
        assert!(!run.unwrap().status.success());
        part.finish();
    }),
];

pub fn play(part: &str) {
    match part {
        "automations/gone/deleted" => play_with(delete_it),
        "automations/gone/folder" => play_with(lose_its_folder),
        "automations/gone/command" => play_with(try_again),
        "automations/gone/unknown" => play_with(find_a_folder),
        _ => panic!("nobody knows the part {part}"),
    }
}

/// It only works as long as there's a file. Otherwise, it waits for another one, and fails then.
const IF_READY: &str = match cfg!(windows) {
    true => {
        "if (Test-Path ready) { 'news' } else { while (!(Test-Path go)) { Start-Sleep -Milliseconds 50 }; exit 3 }"
    }
    false => {
        "if [ -e ready ]; then echo news; else while ! [ -e go ]; do sleep 0.05; done; exit 3; fi"
    }
};

/// One that goes on in the first session.
fn add_there(rig: &Rig, name: &str, when: &str) {
    let look = prompt("Look", &[say("Two new issues.")]);
    let session = first_session(rig);
    add(rig, &[name, "--when", when, "--session", &session, &look]);
}

async fn until_deleted(app: &mut Driver) {
    app.until_it("the end of the session", |frame, cx| {
        state_of(frame, "Work", cx).is_none()
    })
    .await;
    // Another page comes.
    app.wait(MOVE).await;
}

/// Waits until the user has to choose a folder, or until they don't any more. The page for a new session may be behind
/// that, and has the same fields.
async fn until_chooses(app: &mut Driver, chooses: bool) {
    app.until_drawn(|window, _| {
        let question = window.try_find_by_label("Where should the agent work now?");
        match question.is_some() == chooses {
            true => Ok(()),
            false => Err(format!("the question for a folder: not {chooses}")),
        }
    })
    .await;
    app.wait(MOVE).await;
}

/// Waits until this one gets new sessions in the folder of the project, and goes on there.
async fn until_goes_on(app: &mut Driver, name: &str) {
    let folder = files::uri(project().as_ref());
    app.until_it("another place", |frame, cx| {
        let entry = find(frame, name, cx).unwrap();
        let folders = entry.definition.session.working_directories;
        entry.definition.enabled && folders.is_some_and(|it| it == [&*folder])
    })
    .await;
}

async fn delete_it(app: &mut Driver) {
    start(app).await;
    send(app, "Work", &[say("Done.")]).await;
    app.until_turns(1).await;
    tell_the_rig("made");
    app.until_it("both of them", |frame, cx| {
        let mut names = ["Daily", "Call Anna"].into_iter();
        names.all(|name| find(frame, name, cx).is_some())
    })
    .await;
    ask_to_delete(app).await;
    let question = app.question("Delete “Work”?");
    let expected = "The automations “Daily” and “Call Anna” go on in this session, so they stop \
                    until they get another place.";
    assert!(question.ends_with(expected), "{question}");
    app.press("tab");
    app.press("enter");
    until_deleted(app).await;

    open_page(app).await;
    let [daily, once] = ["Daily", "Call Anna"].map(|name| button(app, "new-sessions", name));
    app.until_there(daily.clone()).await;
    app.until_there(once.clone()).await;
    assert_eq!(app.label(daily.clone()), "Use new sessions: Daily");
    assert_eq!(app.label(once.clone()), "Use a new session: Call Anna");
    for what in ["run", "resume", "pause"] {
        for name in ["Daily", "Call Anna"] {
            let button = button(app, what, name);
            assert!(!app.is_there(button), "{name}: {what}");
        }
    }
    app.wait(MOVE).await;
    app.picture("lost");

    app.click(daily);
    until_goes_on(app, "Daily").await;
    // It can run now where that button was. Whoever presses Enter once more doesn't want that.
    until_focus(app, button(app, "change", "Daily")).await;
    let time = |frame: &Frame, cx: &App| find(frame, "Call Anna", cx).unwrap().next_run_at;
    let before = app.frame_now(time);
    assert!(before.is_some());
    app.click(once);
    until_goes_on(app, "Call Anna").await;
    assert_eq!(app.frame_now(time), before);
    app.until_there(button(app, "pause", "Call Anna")).await;
    app.picture("found");

    app.click(button(app, "run", "Daily"));
    until_ran(app, "Daily").await;
    let last = button(app, "last", "Daily");
    app.until_there(last.clone()).await;
    app.click(last);
    app.until_pane("a new session in the same folder", |pane, cx| {
        let folder = pane.folder(cx);
        folder.is_some_and(|folder| folder.as_str() == project()) && asked(pane, cx) == ["Look"]
    })
    .await;
}

/// The folder of the session is gone, too. Only the host can know that, and it says so after the first try.
async fn lose_its_folder(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.write(Path::new(&project()).join("old").to_str().unwrap());
    app.press("enter");
    app.until_there("trust").await;
    app.click("trust");
    app.until_editor().await;
    send(app, "Work", &[say("Done.")]).await;
    app.until_turns(1).await;
    tell_the_rig("made");
    app.until_it("both of them", |frame, cx| {
        let mut names = ["Daily", "Weekly"].into_iter();
        names.all(|name| find(frame, name, cx).is_some())
    })
    .await;
    delete(app).await;
    until_deleted(app).await;
    tell_the_rig("deleted");
    until_told(app, "removed").await;

    open_page(app).await;
    let new = button(app, "new-sessions", "Daily");
    app.until_label(new.clone(), "Use new sessions: Daily")
        .await;
    app.click(new.clone());
    let problem = button(app, "problem", "Daily");
    app.until_there(problem.clone()).await;
    let problem = app.label(problem);
    assert!(problem.starts_with("There's no folder"), "{problem}");
    // So it asks for another one, and only for this automation.
    app.until_label(new.clone(), "Use new sessions…: Daily")
        .await;
    let other = button(app, "new-sessions", "Weekly");
    assert_eq!(app.label(other), "Use new sessions: Weekly");
    app.picture("no-folder");
    app.click(new);
    until_chooses(app, true).await;
    // The first one is the folder around the one that's gone. The page behind that has a row as well.
    app.until_drawn(
        |window, _| match window.find_all(("found", 0_usize)).len() {
            2 => Ok(()),
            lists => Err(format!("{lists} lists with something in them")),
        },
    )
    .await;
    app.picture("choose");
    app.press("enter");
    until_goes_on(app, "Daily").await;
    until_chooses(app, false).await;
    until_focus(app, button(app, "change", "Daily")).await;
}

/// The folder is still there, but the command doesn't work in it any more. So the user repairs that first. While it's
/// tried, nothing that they press or close makes them miss what comes of it.
async fn try_again(app: &mut Driver) {
    start(app).await;
    send(app, "Work", &[say("Done.")]).await;
    app.until_turns(1).await;
    tell_the_rig("made");
    app.until_it("the automation", |frame, cx| {
        find(frame, "Daily", cx).is_some()
    })
    .await;
    delete(app).await;
    until_deleted(app).await;
    let [ready, go] = ["ready", "go"].map(|name| Path::new(&project()).join(name));
    fs::remove_file(&ready).unwrap();
    open_page(app).await;
    let new = button(app, "new-sessions", "Daily");
    app.until_there(new.clone()).await;
    app.click(new.clone());
    app.wait(MOVE).await;
    app.press("enter");
    app.wait(MOVE).await;
    app.picture("tries");
    fs::write(&go, "").unwrap();
    let problem = button(app, "problem", "Daily");
    app.until_there(problem.clone()).await;
    let problem = app.label(problem);
    assert!(problem.contains("exit code 3"), "{problem}");
    assert_eq!(app.label(new.clone()), "Use new sessions: Daily");
    app.picture("failed");

    fs::remove_file(&go).unwrap();
    app.click(new.clone());
    app.wait(MOVE).await;
    app.press("escape");
    app.until_dialog(false).await;
    fs::write(&go, "").unwrap();
    until_note(app).await;
    app.picture("closed");

    // Then the page says it, and the note would only be in the way there.
    open_page(app).await;
    let problem = button(app, "problem", "Daily");
    app.until_there(problem.clone()).await;
    let problem = app.label(problem);
    assert!(problem.contains("exit code 3"), "{problem}");
    app.wait(MOVE * 2).await;
    let has_note = app.window(|window, cx| !window.notifications(cx).is_empty());
    assert!(!has_note);
    app.picture("open-again");
    // Nobody can try the new one before it has a place.
    app.click(button(app, "change", "Daily"));
    app.until_there("save-automation").await;
    app.wait(MOVE).await;
    write_into(
        app,
        "Only if this command prints something new",
        "echo news",
    );
    app.press("enter");
    app.until_gone("save-automation").await;
    app.wait(MOVE).await;
    app.click(new);
    until_goes_on(app, "Daily").await;
}

async fn find_a_folder(app: &mut Driver) {
    start(app).await;
    send(app, "Work", &[say("Done.")]).await;
    app.until_turns(1).await;
    tell_the_rig("made");
    app.until_it("an automation without its session", |frame, cx| {
        let entry = find(frame, "Daily", cx);
        entry.is_some_and(|entry| EntryExtra::of(&entry).lost_session.is_some())
    })
    .await;
    open_page(app).await;
    let new = button(app, "new-sessions", "Daily");
    app.until_label(new.clone(), "Use new sessions…: Daily")
        .await;
    app.picture("unknown");
    app.click(new.clone());
    until_chooses(app, true).await;
    app.picture("choose");
    // Whoever gives up is back on the page.
    app.press("escape");
    until_chooses(app, false).await;
    until_focus(app, new).await;
    app.press("enter");
    until_chooses(app, true).await;
    app.write(&project());
    app.until_there(("found", 0_usize)).await;
    app.press("enter");
    until_goes_on(app, "Daily").await;
}
