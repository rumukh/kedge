//! Chats: sessions for which nobody chooses a folder.

use std::fs;

use sepulkit_desktop::message::last_words;
use sepulkit_tests::{
    REAL_TOOLS,
    script::{Step, call, prompt, say},
};
use serde_json::json;

use crate::{
    driver::{Driver, Part, Test, play as play_with},
    families::{DELETE, until_names},
    rig::Rig,
    tests::{draft, project, tell_the_rig, until_told},
};

pub const ALL: &[Test] = &[
    ("a_chat_needs_no_folder", || {
        let rig = with_real_tools();
        Part::start(&rig, "chats/ask").finish();
        let left = fs::read_dir(rig.place.folder.join("chats")).unwrap();
        let left = left.map(|folder| fs::read_dir(folder.unwrap().path()).unwrap().count());
        assert_eq!(left.collect::<Vec<_>>(), [0], "the other one has no files");
    }),
    ("a_chat_can_become_work_on_a_project", || {
        let rig = with_real_tools();
        let part = Part::start(&rig, "chats/move");
        let chats = rig.place.folder.join("chats");
        let tidy_up = || {
            let chats = fs::read_dir(&chats).unwrap();
            let chats: Vec<_> = chats.map(|folder| folder.unwrap().path()).collect();
            fs::remove_dir_all(&chats[0]).unwrap();
            assert_eq!(chats.len(), 1);
            chats[0].clone()
        };
        rig.wait_for_file("back");
        let folder = tidy_up();
        rig.tell("tidy");
        rig.wait_for_file("again");
        assert!(folder.join("more.txt").exists());
        rig.kill_host();
        fs::write(tidy_up(), "").unwrap();
        rig.start_host_with(&[(REAL_TOOLS, "1")]);
        part.finish();
    }),
];

fn with_real_tools() -> Rig {
    let rig = Rig::new();
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    rig
}

/// Plays the part with this name.
pub fn play(part: &str) {
    match part {
        "chats/ask" => play_with(ask),
        "chats/move" => play_with(become_work),
        _ => panic!("nobody knows the part {part}"),
    }
}

/// Its agent writes this file, which nobody has to allow.
fn written(name: &str) -> [Step; 2] {
    let write = call("write", json!({ "path": name, "content": "Once\n" }));
    [write, say("Done.")]
}

async fn until_done(app: &mut Driver) {
    app.until_chat("its answer", |chat| {
        last_words(chat).as_deref() == Some("Done.") && chat.active_turn.is_none()
    })
    .await;
}

async fn ask(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.picture("where");
    // They've begun to write before they've chosen anything. One key is enough for the rest.
    app.press("f6");
    app.until_editor().await;
    app.write(&prompt("A poem", &written("poem.txt")));
    app.press("ctrl-t");
    app.until_pane("a new chat", |pane, cx| pane.is_new_chat(cx))
        .await;
    app.until_editor().await;
    assert!(app.look(draft).starts_with("A poem"));
    app.picture("new");
    app.press("enter");
    until_done(app).await;
    until_names(app, &["A poem"]).await;
    app.picture("done");

    // The next one begins where the others are.
    app.hover(("head", 0_usize));
    app.click(("new-in", 0_usize));
    app.until_pane("another chat", |pane, cx| pane.is_new_chat(cx))
        .await;
    app.until_editor().await;
    app.write(&prompt("Only a question", &[say("Done.")]));
    app.press("enter");
    until_done(app).await;
    until_names(app, &["Only a question", "A poem"]).await;

    // Nobody sees that folder, so they have to hear what's in there.
    app.choose_in_menu(("session", 2_usize), DELETE).await;
    app.until_dialog(true).await;
    app.picture("question");
    let said = app.question("Delete “A poem”?");
    let goes = "What's in its folder goes with it: poem.txt.";
    assert!(said.contains(goes), "{said}");
    assert!(app.is_there("look"));
    // That button would show something on a real screen.
    app.press("tab");
    app.until_focused("ok").await;
    app.press("enter");
    until_names(app, &["Only a question"]).await;
}

async fn search_command(app: &mut Driver) {
    app.press("f1");
    app.write("another folder");
    app.press("enter");
}

/// Opens the question where the agent should work.
async fn move_it(app: &mut Driver) {
    search_command(app).await;
    app.until_dialog(true).await;
}

async fn become_work(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.press("ctrl-t");
    app.until_editor().await;
    // Before it has begun, the same command leads back to the folders.
    search_command(app).await;
    app.until_pane("no place yet", |pane, cx| !pane.is_new_chat(cx))
        .await;
    app.press("ctrl-t");
    app.until_editor().await;
    app.write(&prompt("An idea", &written("idea.txt")));
    app.press("enter");
    until_done(app).await;
    let is_there = |app: &Driver| {
        let folder = app.look(|pane, cx| pane.folder(cx));
        folder.is_some_and(|folder| folder.as_str() == project())
    };
    assert!(!is_there(app));
    move_it(app).await;
    app.picture("where");
    app.write(&project());
    app.press("enter");
    app.until_dialog(false).await;
    app.until_pane("the project", |pane, cx| {
        let folder = pane.folder(cx);
        folder.is_some_and(|folder| folder.as_str() == project())
    })
    .await;
    // Nobody has said anything about that one.
    app.until_there(("trust-it", 0_usize)).await;
    app.picture("moved");

    move_it(app).await;
    app.write("no fold");
    app.press("enter");
    app.until_dialog(false).await;
    app.until_gone(("trust-it", 0_usize)).await;
    app.until_pane("its own folder", |pane, cx| {
        let folder = pane.folder(cx);
        folder.is_some_and(|folder| folder.as_str() != project())
    })
    .await;
    app.picture("back");

    // If somebody has tidied up there, it has its folder again.
    tell_the_rig("back");
    until_told(app, "tidy").await;
    app.write(&prompt("Go on", &written("more.txt")));
    app.press("enter");
    app.until_turns(2).await;
    until_done(app).await;
    assert!(!app.is_there(("folder", 0_usize)));
    // And if that's impossible, it can get another one.
    let before = app.look(|pane, cx| pane.folder(cx));
    tell_the_rig("again");
    app.until_there(("folder", 0_usize)).await;
    app.picture("gone");
    app.click(("folder", 0_usize));
    app.until_dialog(true).await;
    app.until_there(("found", 0_usize)).await;
    app.picture("without");
    app.write("chat");
    app.press("enter");
    app.until_dialog(false).await;
    app.until_gone(("folder", 0_usize)).await;
    assert_ne!(app.look(|pane, cx| pane.folder(cx)), before);
}
