//! Sessions that aren't about a project.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use sepulkit_link::{
    AGENT_MARK, SESSION_MARK,
    client::Failure,
    extension::{DeleteSession, SessionExtra, to_meta},
    files,
};
use sepulkit_tests::{
    REAL_TOOLS,
    script::{call, prompt, say},
};
use serde_json::{Value, json};

use crate::{
    cli::{Done, end, fine, json as json_of, new_session, sepulkit, start, talk},
    rig::{Follower, Rig, Talk, eventually},
};

fn with_real_tools() -> Rig {
    let rig = Rig::new();
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    rig
}

/// Starts a chat with this ID. Its agent writes a file, and that needs no yes.
fn chat(rig: &Rig, id: &str) {
    let write = call("write", json!({ "path": "poem.txt", "content": id }));
    let said = prompt(id, &[write, say("Done.")]);
    assert_eq!(fine(rig, &["chat", "--id", id, &said]), "Done.\n\n");
}

/// As if the agent of this session did it.
fn agent(rig: &Rig, session: &str, arguments: &[&str]) -> Done {
    let mut command: Command = rig.sepulkit(arguments);
    end(start(
        command.env(AGENT_MARK, "1").env(SESSION_MARK, session),
    ))
}

/// What the list says about the session with this ID.
fn listed(rig: &Rig, id: &str) -> Value {
    let list = json_of(rig, &["list", "--archived"]);
    let mut list = list.as_array().unwrap().iter();
    let uri = Talk::named(id).session;
    list.find(|it| it["resource"] == *uri).unwrap().clone()
}

fn folder(session: &Value) -> PathBuf {
    files::path(session["workingDirectories"][0].as_str().unwrap()).unwrap()
}

fn extra(session: &Value) -> SessionExtra {
    serde_json::from_value(session["_meta"]["sepulkit"].clone()).unwrap_or_default()
}

/// Another client deletes the one with this ID. It has told the user about these folders.
async fn delete(client: &Follower, id: &str, folders: &[&Path]) -> Result<(), Failure> {
    let with_folders = folders.iter().map(|folder| files::uri(folder)).collect();
    let extra = to_meta(&DeleteSession { with_folders });
    let params = json!({ "channel": Talk::named(id).session, "_meta": extra });
    let deleted = client.client.request::<Value>("disposeSession", params);
    deleted.await.map(drop)
}

/// Each has a folder of its own, and that goes with it.
#[test]
fn a_chat_needs_no_folder_and_no_trust() {
    let rig = with_real_tools();
    chat(&rig, "one");
    chat(&rig, "two");
    let [one, two] = ["one", "two"].map(|id| listed(&rig, id));
    for (chat, id) in [(&one, "one"), (&two, "two")] {
        assert_eq!(chat.get("project"), None, "{chat}");
        let written = fs::read_to_string(folder(chat).join("poem.txt"));
        assert_eq!(written.unwrap(), id);
        assert_eq!(extra(chat).chat_folder, Some(files::uri(&folder(chat))));
    }
    let chats = rig.place.folder.join("chats");
    assert_eq!(folder(&one).parent(), Some(&*chats));
    assert_ne!(folder(&one), folder(&two));
    let list = fine(&rig, &["list"]);
    assert_eq!(list.matches("(chat)\n").count(), 2, "{list}");

    // The same command again is still the same chat.
    let again = fine(&rig, &["chat", "--id", "one", "--json"]);
    assert!(again.contains("\"one\""), "{again}");
    assert_eq!(fs::read_dir(&chats).unwrap().count(), 2);
    let refused = sepulkit(&rig, &["new", "--id", "one"]);
    assert!(refused.err.contains("it works in"), "{refused:?}");

    // Nobody sees that folder, so they have to hear what's in there.
    let refused = sepulkit(&rig, &["delete", "one"]);
    let files = "What's in its folder goes with it: poem.txt.";
    assert!(refused.err.contains(files), "{refused:?}");
    assert!(folder(&one).exists() && refused.code == 1, "{refused:?}");
    let refused = talk(&rig, &["open", "one"], &["/delete", "/quit"]);
    assert!(refused.out.contains(files), "{refused:?}");
    fine(&rig, &["delete", "--yes", "one"]);
    assert!(!folder(&one).exists() && folder(&two).exists());
}

/// It's the same for them, and the files stay as long as somebody needs them.
#[test]
fn the_folder_of_a_chat_goes_with_the_last_one_who_needs_it() {
    let rig = with_real_tools();
    chat(&rig, "first");
    let place = folder(&listed(&rig, "first"));
    let helper = [
        "new",
        "--id",
        "helper",
        "--folder",
        place.to_str().unwrap(),
        "Hi",
    ];
    let started = agent(&rig, "first", &helper);
    assert_eq!(started.code, 0, "{started:?}");
    let helper = listed(&rig, "helper");
    assert_eq!(
        (helper.get("project"), folder(&helper)),
        (None, place.clone())
    );
    let daily = [
        "automation",
        "add",
        "Daily",
        "--when",
        "every day at 9:00",
        "--folder",
        place.to_str().unwrap(),
        "Hi",
    ];
    fine(&rig, &daily);
    // The other one still needs it, so nothing else goes.
    fine(&rig, &["delete", "first"]);
    assert!(place.join("poem.txt").exists());
    fine(&rig, &["delete", "helper"]);
    assert!(
        place.join("poem.txt").exists(),
        "the automation still works there"
    );
    chat(&rig, "last");
    let place = folder(&listed(&rig, "last"));
    fine(&rig, &["delete", "--yes", "last"]);
    assert!(!place.exists());
}

/// A client that knows nothing of chats says that all files stay. And while somebody reads what goes, there can be more.
#[tokio::test(flavor = "multi_thread")]
async fn no_file_goes_unseen() {
    let rig = with_real_tools();
    for id in ["old", "first", "second"] {
        chat(&rig, id);
    }
    let client = rig.client().await;
    let [old, first] = ["old", "first"].map(|id| folder(&listed(&rig, id)));
    delete(&client, "old", &[]).await.unwrap();
    assert!(old.join("poem.txt").exists());
    // These are about another one.
    delete(&client, "second", &[&first, rig.place.folder.as_path()])
        .await
        .unwrap();
    assert_eq!(fs::read_dir(old.parent().unwrap()).unwrap().count(), 3);

    let helper = ["new", "--id", "helper", "--folder", first.to_str().unwrap()];
    fine(&rig, &helper);
    // Neither of them needs it any more if both go.
    let agreed = [&*first];
    let (one, other) = tokio::join!(
        delete(&client, "first", &agreed),
        delete(&client, "helper", &agreed)
    );
    one.and(other).unwrap();
    assert!(!first.exists());
    assert_eq!(fine(&rig, &["list", "--archived"]), "");
}

/// Half a folder is worse than all of it or nothing.
#[cfg(windows)]
#[test]
fn nothing_goes_as_long_as_a_program_uses_a_file() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let rig = with_real_tools();
    chat(&rig, "report");
    let folder = folder(&listed(&rig, "report"));
    for name in ["a.txt", "z.txt"] {
        fs::write(folder.join(name), name).unwrap();
    }
    // That's how Word does it.
    let mut open = fs::OpenOptions::new();
    let open = open.read(true).share_mode(1).open(folder.join("poem.txt"));
    let refused = sepulkit(&rig, &["delete", "--yes", "report"]);
    let why = "Another program is using “poem.txt” in its folder, so nothing was deleted.";
    assert!(refused.err.contains(why), "{refused:?}");
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 3);
    assert_eq!(
        fine(
            &rig,
            &["prompt", "report", &prompt("Go on", &[say("Fine.")])]
        ),
        "Fine.\n\n"
    );
    drop(open);
    fine(&rig, &["delete", "--yes", "report"]);
    let marks = fs::read_dir(rig.place.folder.join("leaving")).unwrap();
    assert!(!folder.exists() && marks.count() == 0);
}

/// The host can die between the end of a chat and the end of its folder.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_host_goes_on_with_what_the_last_one_has_deleted() {
    let rig = with_real_tools();
    chat(&rig, "kept");
    let kept = folder(&listed(&rig, "kept"));
    let chats = kept.parent().unwrap();
    let [gone, other] = ["2026-01-01", "2026-01-02"].map(|name| chats.join(name));
    for folder in [&gone, &other] {
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("a.txt"), "a").unwrap();
    }
    rig.kill_host();
    let marks = rig.place.folder.join("leaving");
    fs::create_dir(&marks).unwrap();
    for folder in [&kept, &gone] {
        fs::write(marks.join(folder.file_name().unwrap()), "").unwrap();
    }
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    let is_done = async || (fs::read_dir(&marks).unwrap().count() == 0).then_some(());
    eventually("the end of the folder", is_done).await;
    assert!(!gone.exists());
    assert!(kept.join("poem.txt").exists(), "its session is still there");
    assert!(other.join("a.txt").exists(), "nobody has deleted that one");
}

#[test]
fn a_chat_becomes_work_on_a_project_and_back() {
    let rig = with_real_tools();
    chat(&rig, "idea");
    let before = folder(&listed(&rig, "idea"));
    let project = rig.project();
    fine(&rig, &["move", "idea", project.to_str().unwrap()]);
    let moved = listed(&rig, "idea");
    assert_eq!(moved["project"]["displayName"], "project", "{moved}");
    assert_eq!(extra(&moved).chat_folder, Some(files::uri(&before)));
    assert!(before.join("poem.txt").exists());
    // There, it's as if it had begun there.
    let write = call("write", json!({ "path": "a.txt", "content": "" }));
    let asks = ["prompt", "idea", &prompt("Write", &[write, say("Done.")])];
    assert_eq!(
        sepulkit(&rig, &asks).code,
        3,
        "nobody has trusted this folder"
    );
    fine(&rig, &["stop", "idea"]);

    let back = fine(&rig, &["move", "idea", "--chat"]);
    assert_eq!(back, "It's a chat without a project now.\n");
    let back = listed(&rig, "idea");
    assert_eq!((back.get("project"), folder(&back)), (None, before.clone()));
    fine(&rig, &["move", "idea", project.to_str().unwrap()]);
    fine(&rig, &["delete", "--yes", "idea"]);
    assert!(!before.exists() && project.exists());

    // For the folder of a project that's gone, a chat is another way out. And if that one is gone as well, it gets
    // another one.
    let session = new_session(&rig);
    for _ in 0..2 {
        fine(&rig, &["move", &session, "--chat"]);
        let now = listed(&rig, &session);
        let own = folder(&now);
        assert!(own.starts_with(rig.place.folder.join("chats")), "{own:?}");
        assert!(own.exists() && extra(&now).chat_folder == Some(files::uri(&own)));
        fs::remove_dir(own).unwrap();
    }
}

/// Whoever opens one only to close it again doesn't find it in the list.
#[test]
fn an_empty_chat_goes_again() {
    let rig = Rig::new();
    let done = talk(&rig, &["chat"], &["/quit"]);
    assert!(done.out.contains(" (chat), with "), "{done:?}");
    assert_eq!(fine(&rig, &["list"]), "");
    let done = talk(&rig, &["chat"], &["/chat", "Hello", "/quit"]);
    assert_eq!(done.code, 0, "{done:?}");
    assert_eq!(fine(&rig, &["list"]).lines().count(), 1);
    assert_eq!(
        fs::read_dir(rig.place.folder.join("chats"))
            .unwrap()
            .count(),
        1
    );
}
