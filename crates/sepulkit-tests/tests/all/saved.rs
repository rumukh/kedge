//! What agents throw away, and how it comes back.

use std::fs;

use sepulkit_link::AGENT_MARK;
use sepulkit_tests::{
    REAL_TOOLS,
    script::{Step, calls, prompt},
};
use serde_json::json;

use crate::{
    cli::{Done, end, fine, json, new_session, sepulkit, start},
    rig::Rig,
};

#[test]
fn what_an_agent_throws_away_comes_back() {
    let rig = Rig::new();
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    let session = new_session(&rig);
    fine(&rig, &["trust"]);
    for (name, content) in [("a.txt", "a"), ("notes/b.txt", "b"), ("notes/c.txt", "c")] {
        let path = rig.project().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    let read = |name: &str| fs::read_to_string(rig.project().join(name)).ok();
    let delete = calls([("shell", json!({ "command": "rm -r notes" }))]);
    let repeat = Step {
        repeat_result: true,
        ..Step::default()
    };
    let answer = fine(
        &rig,
        &["prompt", &session, &prompt("Tidy up", &[delete, repeat])],
    );
    assert_eq!(
        (read("a.txt").as_deref(), read("notes/b.txt")),
        (Some("a"), None)
    );

    // Whoever needs this may have no host any more.
    rig.kill_host();
    let all = json(&rig, &["saved"]);
    let id = all[0]["id"].as_str().unwrap();
    let expected = format!(
        "Saved 2 files that this throws away. To get them back: sepulkit saved --restore {id}\n\
         Exit code: 0"
    );
    assert_eq!(answer.trim(), expected);
    assert_eq!(all.as_array().unwrap().len(), 1);
    assert_eq!((&all[0]["files"], &all[0]["bytes"]), (&json!(2), &json!(2)));
    assert_eq!(all[0]["command"], "rm -r notes");
    let list = fine(&rig, &["saved"]);
    assert_eq!(list, format!("{id}  now  2 files, 2 bytes  rm -r notes\n"));
    let files = fine(&rig, &["saved", id]);
    let paths: Vec<&str> = files.lines().skip(2).collect();
    let path = |name: &str| fs::canonicalize(rig.project()).unwrap().join(name);
    let ends =
        |line: &str, name: &str| path(name).ends_with(line.rsplit(['/', '\\']).next().unwrap());
    assert!(paths.len() == 2 && ends(paths[0], "notes/b.txt"), "{files}");

    // An agent can repair its own mistake, but only the user deletes something for good.
    let agent = |arguments: &[&str]| -> Done {
        let mut command = rig.sepulkit(arguments);
        end(start(command.env(AGENT_MARK, "1")))
    };
    let done = agent(&["saved", "--restore", id, "notes/b.txt"]);
    assert_eq!((done.code, done.out.lines().count()), (0, 1), "{done:?}");
    assert!(done.out.starts_with("Put back: "), "{done:?}");
    assert_eq!(
        (read("notes/b.txt").as_deref(), read("notes/c.txt")),
        (Some("b"), None)
    );
    let done = agent(&["saved", "--delete", "all"]);
    assert_eq!(done.code, 1);
    assert!(done.err.contains("An agent can't do this"), "{done:?}");

    // Whatever is there now can be had back as well.
    fs::write(rig.project().join("notes/c.txt"), "new").unwrap();
    let done = fine(&rig, &["saved", "--restore", id]);
    assert_eq!(read("notes/c.txt").as_deref(), Some("c"));
    let (_, last) = done.trim().rsplit_once("--restore ").unwrap();
    fine(&rig, &["saved", "--restore", last]);
    assert_eq!(read("notes/c.txt").as_deref(), Some("new"));

    let missing = sepulkit(&rig, &["saved", "--restore", last, "other.txt"]);
    assert_eq!(missing.code, 1);
    let none = sepulkit(&rig, &["saved", "12345678"]);
    assert!(
        none.code == 1 && none.err.contains("Nothing with the ID"),
        "{none:?}"
    );
    let done = sepulkit(&rig, &["saved", "--delete", "all"]);
    assert_eq!((done.code, &*done.err), (0, "Deleted 1 file for good.\n"));
    let done = sepulkit(&rig, &["saved"]);
    assert_eq!((&*done.out, &*done.err), ("", "Nothing is saved.\n"));
    let elsewhere = sepulkit(&rig, &["--on", "server", "saved"]);
    assert!(
        elsewhere.err.contains("on the other device itself"),
        "{elsewhere:?}"
    );
}
