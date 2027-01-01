//! What a long conversation has no room for can be read again.

use rusqlite::Connection;
use sepulkit_tests::script::{Step, call, prompt, say};
use serde_json::json;

use crate::{
    cli::{self, Done, fine, new_session, sepulkit, talk},
    find::{as_agent, short},
    rig::{Rig, Talk},
};

/// The history of the newest stretch in the file of this session.
fn newest_stretch(rig: &Rig, session: &str) -> String {
    let file = Connection::open(rig.file_of(&Talk::named(session))).unwrap();
    let newest = "SELECT bulk FROM log WHERE kind = 'stretch_started' ORDER BY seq DESC LIMIT 1";
    file.query_row(newest, [], |row| row.get(0)).unwrap()
}

/// What the command prints that's in this text, if an agent of the session runs it.
fn run(rig: &Rig, session: &str, text: &str) -> Done {
    let (_, command) = text.split_once("To read it, run `sepulkit ").unwrap();
    let (command, _) = command.split_once("` in your shell …]").unwrap();
    let words: Vec<&str> = command.split(' ').collect();
    let done = as_agent(rig, session, &words);
    assert_eq!((done.code, &*done.err), (0, ""), "{command}");
    done
}

#[test]
fn an_agent_reads_again_what_the_user_has_said() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let own = |arguments: &[&str]| as_agent(&rig, &session, arguments);
    fine(&rig, &["prompt", &session, "Use UTC for all charts."]);
    let long = |number| format!("Look at reading {number}: {}Fine.", "1.5 ".repeat(60_000));
    for number in 1..=5 {
        let done = talk(&rig, &["prompt", &session, "-"], &[&long(number)]);
        assert_eq!(done.code, 0, "{done:?}");
    }
    let write = call("write", json!({ "path": "a.txt", "content": "new" }));
    let asks = prompt("Write it down.", &[write]);
    assert_eq!(sepulkit(&rig, &["prompt", &session, &asks]).code, 3);
    fine(&rig, &["deny", &session, "Never", "touch", "that"]);
    fine(&rig, &["wait", &session]);
    let other = new_session(&rig);
    let from_other = as_agent(&rig, &other, &["prompt", &session, "How is it going?"]);
    assert_eq!(from_other.code, 0, "{from_other:?}");
    let full = Step {
        tokens: 190_000,
        ..say("Done.")
    };
    fine(&rig, &["prompt", &session, &prompt("And now?", &[full])]);

    // From here on, the agent only has the start and the end of the long ones.
    fine(&rig, &["prompt", &session, "Go on."]);
    let stretch = newest_stretch(&rig, &session);
    assert_eq!(
        stretch
            .matches(" left out. To read it, run `sepulkit said ")
            .count(),
        5
    );
    let (_, third) = stretch.split_once("Look at reading 3: ").unwrap();
    let again = run(&rig, &session, third).out;
    let (head, text) = again.split_once('\n').unwrap();
    assert!(head.ends_with("  the user"), "{head}");
    assert!(text.trim_end() == long(3), "{} bytes", text.len());

    // There's a line for each. All of them together are too long for one answer of the host.
    let list = own(&["said"]);
    let hint = format!("`sepulkit said {session} ID` prints all of one.\n");
    assert!(list.code == 0 && list.err.ends_with(&hint), "{}", list.err);
    let lines = list.out.lines().map(|line| {
        let [id, moment, text] = line.splitn(3, "  ").collect::<Vec<_>>()[..] else {
            panic!("{line}");
        };
        assert_eq!((id.len(), moment.len()), (8, "2026-12-30 12:00".len()));
        (id, text)
    });
    let lines: Vec<_> = lines.collect();
    assert_eq!(lines[0].1, "Use UTC for all charts.");
    assert!(lines[5].1.starts_with("Look at reading 5: 1.5 1.5 "));
    assert!(lines[6].1.starts_with("Write it down. ```script"));
    assert_eq!(lines[7].0, lines[6].0);
    let (to_call, why) = lines[7].1.split_once(") ").unwrap();
    assert!(to_call.starts_with("(the user, to call "), "{to_call}");
    assert_eq!(why, "Never touch that");
    assert!(lines[8].1.starts_with("(not the user) How is it going?"));
    assert_eq!((lines[10].1, lines.len()), ("Go on.", 11));

    // The same for some of them, word for word.
    let some = own(&["said", &format!("{}..{}", lines[6].0, lines[8].0)]).out;
    let places = ["Write it down.", "\nNever touch that\n", "How is it going?"];
    let places = places.map(|text| some.find(text).unwrap());
    assert!(places.is_sorted(), "{some}");
    assert!(
        !some.contains("reading 5") && !some.contains("And now?"),
        "{some}"
    );

    // Everybody else has to say which session they mean.
    let of_session = fine(&rig, &["said", &session]);
    assert_eq!(
        of_session,
        list.out.replace("the user, to call", "you, to call")
    );
    let all = cli::json(&rig, &["said", &session, lines[0].0]);
    assert_eq!(all.as_array().unwrap().len(), 1);
    assert_eq!(
        (&all[0]["text"], &all[0]["by"]),
        (&json!("Use UTC for all charts."), &json!("user"))
    );
    let which = sepulkit(&rig, &["said"]);
    assert!(
        which.code == 1 && which.err.contains("Which session?"),
        "{which:?}"
    );
    // An agent can still name another one.
    assert_eq!(own(&["said", &other]).out, "");
    assert_eq!(own(&["said", short(&other)]).code, 0);
    let none = own(&["said", "abcdef01"]);
    assert_eq!((none.code, &*none.out), (1, ""));
    for problem in ["has no turn \"abcdef01\"", "no session \"abcdef01\""] {
        assert!(none.err.contains(problem), "{none:?}");
    }
}
