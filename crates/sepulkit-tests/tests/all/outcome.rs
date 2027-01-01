//! What has come of a turn, for people and agents in a terminal. Everything is real except the model: the host, the
//! tools, the shell, Git and the checks.

use std::{
    env, fs,
    io::Read,
    process::Stdio,
    thread,
    time::{Duration, Instant},
};

use sepulkit_tests::{
    hosts,
    measure::used,
    script::{Step, call, prompt, say},
};
use serde_json::{Value, json};

use crate::{real::Real, rig::wait_until};

const CHECK: &str = "rustfmt --check main.rs";

/// A project with a commit, which the user trusts.
fn project() -> Real {
    let real = Real::new().and_sepulkit();
    real.rig.file("main.rs", "fn main() {}\n");
    real.rig.file("notes.txt", "one\n");
    real.rig.commit_project();
    real.fine(&["trust"]);
    real
}

fn write(text: &str) -> Step {
    call("write", json!({ "path": "main.rs", "content": text }))
}

fn shell(command: &str) -> Step {
    call("shell", json!({ "command": command }))
}

/// Lets the agent of this session run a command as soon as somebody has looked at the files. A real model needs so long
/// for its first words that this is nearly always the case. Returns the output and the notes.
fn after_a_look(real: &Real, arguments: &[&str], title: &str, command: &str) -> (String, String) {
    let go = real.rig.project().with_file_name(format!("go {title}"));
    let step = Step {
        held: Some(go.display().to_string()),
        ..shell(command)
    };
    let text = prompt(title, &[step, say("Done.")]);
    let mut asking = real.command(&[arguments, &[&text]].concat());
    let asking = asking.spawn().unwrap();
    let looks = real.rig.place.folder.join("looks");
    wait_until("the turn", || {
        fs::read_dir(&looks).is_ok_and(|mut all| all.next().is_some())
    });
    // Whoever asks gets the answer after a look.
    real.fine(&["changes", arguments[1]]);
    fs::write(go, "").unwrap();
    let done = asking.wait_with_output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    (text(&done.stdout), text(&done.stderr))
}

/// What a person sees in front of the exit code: the note at the end.
fn last_line(notes: &str) -> &str {
    notes.lines().last().unwrap_or_default()
}

/// The line at the end of a turn. On a busy computer, `sepulkit` doesn't wait for it forever. Then somebody else has to.
fn line(real: &Real, session: &str, notes: &str) -> String {
    match last_line(notes).contains("shows it later") {
        true => real
            .fine(&["changes", session])
            .lines()
            .next()
            .unwrap()
            .into(),
        false => last_line(notes).into(),
    }
}

#[test]
fn an_agent_sees_what_it_has_changed_and_checked() {
    let real = project();
    let steps = [
        write("fn main() { new() }\n"),
        shell(CHECK),
        shell("sepulkit changes"),
        shell("rustfmt main.rs"),
        shell(CHECK),
        shell("sepulkit changes --diff"),
        say("Done."),
    ];
    let text = prompt("Write it", &steps);
    let (code, answer, notes) = real.sepulkit(&["new", "--id", "agent", &text]);
    assert_eq!((code, &*answer), (0, "Done.\n\n"), "{notes}");
    let expected = "1 file changed +3 −1 · then `rustfmt --check main.rs` passed";
    let line = line(&real, "agent", &notes);
    assert_eq!(line, expected);

    let results = real.results();
    let [_, _, first, _, _, last] = &results[..] else {
        panic!("{results:#?}");
    };
    let failed = "1 file changed +1 −1 · then `rustfmt --check main.rs` failed\n  \
                  main.rs +1 −1\n\
                  Checks:\n  \
                  rustfmt --check main.rs: failed, with the files as they are now\n";
    assert!(first.starts_with(failed), "{first}");
    // Both steps are one difference.
    let expected = format!(
        "{line}\n  main.rs +3 −1  (edited, then while `rustfmt main.rs` ran)\n\
         @@ -1 +1,3 @@\n-fn main() {{}}\n+fn main() {{\n+    new()\n+}}\n\
         Checks:\n  \
         rustfmt --check main.rs: passed, with the files as they are now\n    \
         It had failed 1 time before.\n"
    );
    assert!(last.starts_with(&expected), "{last}");

    // Whoever checks the work sees the same.
    let seen = real.fine(&["changes", "agent", "--diff"]);
    assert!(last.starts_with(seen.trim_end()), "{seen}\n{last}");
    let list: Value = serde_json::from_str(&real.fine(&["changes", "agent", "--json"])).unwrap();
    assert_eq!(list["files"][0]["name"], "main.rs");
    assert_eq!(list["checks"][0]["name"], CHECK);
}

#[test]
fn a_list_of_the_whole_session_knows_what_came_in_between() {
    let real = project();
    let edit = |new: &str| write(&format!("fn main() {{\n    {new}();\n}}\n"));
    let steps = [edit("one"), shell(CHECK), say("Done.")];
    real.fine(&["new", "--id", "whole", &prompt("One", &steps)]);
    let steps = [say("Because.")];
    let (_, _, notes) = real.sepulkit(&["prompt", "whole", &prompt("Why?", &steps)]);
    assert_eq!(notes, "", "the agent has only talked");
    let nothing = "Nothing changed\n";
    assert_eq!(real.fine(&["changes", "whole"]), nothing);

    real.rig.file("notes.txt", "one\ntwo\n");
    let command = "echo three > new.txt";
    let (_, notes) = after_a_look(&real, &["prompt", "whole"], "Two", command);
    let line = line(&real, "whole", &notes);
    assert_eq!(line, "1 file changed +1 −0 · no check seen");
    let whole = real.fine(&["changes", "whole", "--all"]);
    let expected = "2 files changed +4 −1 · `rustfmt --check main.rs` passed, but 2 files have changed since\n  \
                    main.rs +3 −1\n  \
                    new.txt +1  (new, while `echo three > new.txt` ran)\n\
                    Checks:\n  \
                    rustfmt --check main.rs: passed, but 2 files have changed since\n    \
                    Changed since: new.txt, notes.txt\n";
    assert_eq!(whole, expected);
    let command = "echo four > new.txt";
    let (script, _) = after_a_look(&real, &["prompt", "whole", "--json"], "Three", command);
    let script: Value = serde_json::from_str(&script).unwrap();
    let last = real.fine(&["changes", "whole"]);
    assert!(
        last.starts_with("1 file changed +1 −1 · no check seen\n"),
        "{last}"
    );
    let changes = &script["changes"];
    let is_it = changes["title"] == "1 file changed +1 −1" || changes["isLooking"] == true;
    assert!(is_it, "{script}");
}

#[test]
fn nobody_claims_to_know_what_nobody_has_seen() {
    let real = project();
    real.fine(&["new", "--id", "empty"]);
    let (code, _, why) = real.sepulkit(&["changes", "empty"]);
    assert_eq!(
        (code, &*why),
        (1, "sepulkit: This session has no turn yet.\n")
    );
    let (code, _, why) = real.sepulkit(&["changes"]);
    assert!(code == 1 && why.contains("Which session?"), "{why}");
}

/// The host dies while a command runs, and then another one goes on with the turn.
#[test]
fn a_turn_knows_what_it_has_changed_before_a_crash() {
    let real = project();
    let wait = match cfg!(windows) {
        true => "echo two > new.txt; Start-Sleep 60",
        false => "echo two > new.txt; sleep 60",
    };
    let go = real.rig.project().with_file_name("go");
    let steps = [
        write("fn main() {\n    one();\n}\n"),
        shell(CHECK),
        Step {
            held: Some(go.display().to_string()),
            ..shell(wait)
        },
        say("Done."),
    ];
    let text = prompt("Write it", &steps);
    let id = real.fine(&["new", "--id", "crash", "--no-wait", &text]);
    let looks = real.rig.place.folder.join("looks");
    wait_until("a look after the check", || {
        let logs = fs::read_dir(&looks).into_iter().flatten().flatten();
        let mut logs = logs.filter_map(|log| fs::read_to_string(log.path()).ok());
        logs.any(|log| {
            let check = log.rfind("\"checks\":[{");
            check.is_some_and(|check| log[check..].contains("\n{\"look\":"))
        })
    });
    fs::write(go, "").unwrap();
    wait_until("the command", || {
        real.rig.project().join("new.txt").exists()
    });
    // It has to get to the disk, too, that the command has begun.
    thread::sleep(Duration::from_millis(500));
    real.kill_host();
    fs::write(real.rig.project().join("notes.txt"), "by somebody else\n").unwrap();
    // Only now, there's another host.
    real.fine(&["wait", "crash", id.trim()]);
    let list = real.fine(&["changes", "crash"]);
    let line = "1 file changed +3 −1, maybe 2 more · `rustfmt --check main.rs` passed, but 2 files have changed since\n";
    assert!(list.starts_with(line), "{list}");
    let gap = "Sepulkit has ended in the middle of this, so what happened right before that may be missing.\n";
    assert!(list.ends_with(gap), "{list}");
}

/// One of the longest turns that people have: hundreds of calls, one after another. Once with Git and once without, so the
/// difference is what it costs to look at what changes.
///
/// ```sh
/// SEPULKIT_CALLS=500 cargo test --release -p sepulkit-tests --test all -- --ignored --nocapture outcome::a_long_turn
/// ```
#[test]
#[ignore = "it takes some minutes"]
fn a_long_turn_stays_quick() {
    const FILES: usize = 1_300;
    let calls = env::var("SEPULKIT_CALLS").map_or(60, |calls| calls.parse().unwrap());
    let steps = (0..calls).map(|call| match call % 5 {
        0 | 1 => {
            let path = format!("src/{}.rs", call % 40);
            let content = format!(
                "fn main() {{\n    call({call});\n}}\n{}",
                "// a\n".repeat(200)
            );
            sepulkit_tests::script::call("write", json!({ "path": path, "content": content }))
        }
        2 => shell(&format!("echo {call} > notes/{}.txt", call % 30)),
        3 => shell(CHECK),
        _ => shell("git log --oneline"),
    });
    let slow = |step| Step { pause: 300, ..step };
    let steps: Vec<Step> = steps.map(slow).chain([say("Done.")]).collect();
    for has_git in [true, false] {
        let real = Real::new();
        for folder in ["src", "notes", "more"] {
            fs::create_dir(real.rig.project().join(folder)).unwrap();
        }
        real.rig.file("main.rs", "fn main() {}\n");
        (0..FILES).for_each(|file| real.rig.file(&format!("more/{file}.txt"), "some text\n"));
        if has_git {
            real.rig.commit_project();
        }
        real.fine(&["trust"]);
        let host = hosts::newest(&real.rig.place.folder).unwrap();
        let before = used(host).unwrap();
        let start = Instant::now();
        let script = real.rig.project().with_file_name("script.json");
        fs::write(&script, serde_json::to_string(&steps).unwrap()).unwrap();
        let text = format!("Work\n```script\n@{}\n```", script.display());
        let mut waiting = real.command(&["new", "--id", "long", &text]);
        waiting.stdout(Stdio::null()).stderr(Stdio::piped());
        let mut waiting = waiting.spawn().unwrap();
        let mut progress = waiting.stderr.take().unwrap();
        let notes = thread::spawn(move || {
            let mut notes = String::new();
            progress.read_to_string(&mut notes).unwrap();
            notes
        });
        let (mut largest, mut most) = (0, 0);
        while waiting.try_wait().unwrap().is_none() {
            let looks = real.rig.place.folder.join("looks");
            let logs = fs::read_dir(looks).into_iter().flatten().flatten();
            // On Windows, the folder itself doesn't know how large an open file is.
            let logs = logs.filter_map(|log| Some(fs::metadata(log.path()).ok()?.len()));
            largest = largest.max(logs.sum::<u64>());
            most = most.max(used(host).unwrap().memory);
            thread::sleep(Duration::from_millis(200));
        }
        let (took, after) = (start.elapsed(), used(host).unwrap());
        let notes = notes.join().unwrap();
        let start = Instant::now();
        let list = real.fine(&["changes", "long"]);
        let shown = start.elapsed();
        let session = fs::read_dir(real.rig.place.folder.join("sessions")).unwrap();
        let session = session.map(|it| it.unwrap().metadata().unwrap().len());
        println!(
            "{calls} calls, Git {has_git}: {took:.1?}, {:.1?} of it in the host, {} MB more memory, {} KB seen, {} KB in \
             the session, the list after {shown:.1?}\n{}\n{}",
            after.cpu - before.cpu,
            most.saturating_sub(before.memory) >> 20,
            largest >> 10,
            session.sum::<u64>() >> 10,
            last_line(&notes),
            list.lines().take(5).collect::<Vec<_>>().join("\n"),
        );
    }
}
