//! What people do with the app.

use std::env;

use kedge_tests::script::{Step, call, prompt, say};
use serde_json::json;

use crate::{
    driver::{Driver, Part, Test, play as play_with},
    rig::Rig,
};

pub const ALL: &[Test] = &[("a_whole_task", || {
    let rig = Rig::with_host();
    Part::start(&rig, "a_whole_task").finish();
})];

/// Plays the part with this name.
pub fn play(part: &str) {
    match part {
        "a_whole_task" => play_with(a_whole_task),
        _ => panic!("nobody knows the part {part}"),
    }
}

/// Where the rig wants the agent to work.
fn project() -> String {
    let folder = std::path::PathBuf::from(env::var_os("KEDGE_FOLDER").unwrap());
    let project = folder.parent().unwrap().join("project");
    project.to_str().unwrap().to_owned()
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
    let script = [
        Step {
            think: "Let me see.".into(),
            ..call("run", json!({ "id": "look", "lines": 3 }))
        },
        say("Everything is **fine**."),
    ];
    app.until_editor().await;
    app.write(&prompt("Have a look", &script));
    app.picture("3-prompt");
    app.press("enter");
    app.until_turns(1).await;
    app.until_pane("title", |pane, cx| pane.title(cx) == "Have a look")
        .await;
    app.picture("4-done");
}
