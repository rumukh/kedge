//! The command line, used the way people and scripts use it.

use std::{
    fs,
    io::{Read, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
};

use sepulkit_link::{AGENT_MARK, SESSION_MARK};
use sepulkit_tests::{
    CLIENT_LOGS,
    script::{self, Failure, Step, call, calls, prompt, say},
};
use serde_json::{Value, json};

use crate::{
    copilot::{Copilot, drawn},
    imports::{ONLY_WHEN_OPENED, ask_an_agent, new_log},
    rig::{CLI, HOST, PATIENCE, Rig, SUPERVISOR, end_of, output_within, wait_until},
};

/// What a run of `sepulkit` has left behind.
#[derive(Debug)]
pub struct Done {
    pub code: i32,
    pub out: String,
    pub err: String,
}

pub fn start(command: &mut Command) -> Child {
    let command = command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command.spawn().unwrap()
}

pub fn end(child: Child) -> Done {
    let output = output_within(PATIENCE, child).unwrap();
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    Done {
        code: output.status.code().unwrap_or(-1),
        out: text(&output.stdout).replace("\r\n", "\n"),
        err: text(&output.stderr).replace("\r\n", "\n"),
    }
}

pub fn sepulkit(rig: &Rig, arguments: &[&str]) -> Done {
    end(start(&mut rig.sepulkit(arguments)))
}

/// For everything that has to work.
pub fn fine(rig: &Rig, arguments: &[&str]) -> String {
    let done = sepulkit(rig, arguments);
    assert_eq!(done.code, 0, "{arguments:?}: {done:?}");
    done.out
}

pub fn json(rig: &Rig, arguments: &[&str]) -> Value {
    let out = fine(rig, &[arguments, &["--json"]].concat());
    serde_json::from_str(&out).unwrap()
}

/// It reads from the standard input, and goes on for as long as that's open.
fn start_talk(rig: &Rig, arguments: &[&str]) -> (Child, ChildStdin) {
    let mut child = start(rig.sepulkit(arguments).stdin(Stdio::piped()));
    let input = child.stdin.take().unwrap();
    (child, input)
}

fn write_lines(mut input: &ChildStdin, lines: &[&str]) {
    for line in lines {
        input.write_all(format!("{line}\n").as_bytes()).unwrap();
    }
}

pub fn talk(rig: &Rig, arguments: &[&str], lines: &[&str]) -> Done {
    let (client, input) = start_talk(rig, arguments);
    write_lines(&input, lines);
    drop(input);
    end(client)
}

/// Sends these prompts one after another.
fn chat(rig: &Rig, session: &str, prompts: impl Iterator<Item = String>) {
    let lines: Vec<String> = prompts.collect();
    let lines: Vec<&str> = lines.iter().flat_map(|line| [line, "/wait"]).collect();
    let done = talk(rig, &["open", session], &lines);
    assert_eq!(done.code, 0, "{done:?}");
}

pub fn new_session(rig: &Rig) -> String {
    fine(rig, &["new"]).trim().to_owned()
}

/// A command that runs until it's stopped.
fn long(id: &str) -> Step {
    call("run", json!({ "id": id, "ms": 60_000 }))
}

fn writes(name: &str) -> Step {
    call("write", json!({ "path": name, "content": "new" }))
}

#[test]
fn the_first_client_starts_a_host() {
    let rig = Rig::new();
    // Several at once still make only one.
    let clients: Vec<Child> = (0..5)
        .map(|_| start(&mut rig.sepulkit(&["status", "--json"])))
        .collect();
    let hosts = clients.into_iter().map(|client| {
        let done = end(client);
        assert_eq!(done.code, 0, "{done:?}");
        let status: Value = serde_json::from_str(&done.out).unwrap();
        status["host"]["instance"].as_str().unwrap().to_owned()
    });
    let hosts: Vec<String> = hosts.collect();
    assert!(hosts.iter().all(|host| *host == hosts[0]), "{hosts:?}");

    // It's still there for the next one, and it doesn't come back by itself.
    let status = json(&rig, &["status"]);
    assert_eq!(status["host"]["instance"], *hosts[0]);
    let stopped = sepulkit(&rig, &["stop-host"]);
    assert_eq!((stopped.code, &*stopped.err), (0, ""));
    assert_eq!(rig.kill_started_hosts(), 0);
    assert_eq!(sepulkit(&rig, &["stop-host"]).err, "No host is running.\n");
}

#[test]
fn several_clients_can_end_the_host_at_once() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let text = prompt("Long", &[long("long")]);
    fine(&rig, &["prompt", &session, "--no-wait", &text]);
    wait_until("the command", || rig.ledger().contains_key("long"));

    let stops: Vec<Child> = (0..4)
        .map(|_| start(&mut rig.sepulkit(&["stop-host"])))
        .collect();
    for stop in stops {
        let done = end(stop);
        assert_eq!(done.code, 0, "{done:?}");
        // The others may have been so fast that there was nothing left to do.
        assert!(
            matches!(&*done.err, "" | "No host is running.\n"),
            "{done:?}"
        );
    }
    assert_eq!(rig.kill_started_hosts(), 0);
}

#[test]
fn a_host_that_cant_start_says_why() {
    let rig = Rig::new();
    let missing = end(start(
        rig.sepulkit(&["list"]).env("SEPULKIT_HOST", "no-such-host"),
    ));
    assert_eq!(missing.code, 1);
    assert!(missing.err.contains("no-such-host"), "{missing:?}");

    let mut command = rig.sepulkit(&["list"]);
    // Not a name that a pipe or a socket can have.
    let broken = if cfg!(windows) {
        "pipe"
    } else {
        "/no/such/folder"
    };
    let broken = end(start(command.env("SEPULKIT_PIPE", broken)));
    assert_eq!(broken.code, 1);
    assert!(broken.err.starts_with("sepulkit: "), "{broken:?}");
}

/// Somebody who tries something out and forgets the folder doesn't reach their own sessions.
#[test]
fn test_programs_need_a_folder_of_their_own() {
    let rig = Rig::new();
    let home = rig.project().join("home");
    fs::create_dir(&home).unwrap();
    for program in [CLI, HOST, SUPERVISOR] {
        let mut command = rig.command_for(program);
        for variable in ["LOCALAPPDATA", "XDG_DATA_HOME", "HOME"] {
            command.env(variable, &home);
        }
        for variable in ["SEPULKIT_FOLDER", CLIENT_LOGS] {
            command.env_remove(variable);
        }
        let refused = end(start(&mut command));
        assert_eq!(refused.code, 1, "{program}: {refused:?}");
        assert!(refused.err.contains("only for tests"), "{refused:?}");
    }
    assert_eq!(fs::read_dir(home).unwrap().count(), 0);
}

/// Runs commands that have to wait for something. It only comes once each of them has said that it
/// waits.
fn run_before<const N: usize>(rig: &Rig, commands: [&[&str]; N], come: impl FnOnce()) -> [Done; N] {
    let clients = commands.map(|arguments| {
        let said = rig.marks().join(format!("{}.txt", arguments[0]));
        let mut command = rig.sepulkit(arguments);
        command.stderr(fs::File::create(&said).unwrap());
        let client = command.stdout(Stdio::piped()).spawn().unwrap();
        (client, said)
    });
    let read = |said: &Path| fs::read_to_string(said).unwrap().replace("\r\n", "\n");
    for (_, said) in &clients {
        wait_until("a note", || !read(said).is_empty());
    }
    come();
    clients.map(|(client, said)| {
        let done = end(client);
        Done {
            err: read(&said),
            ..done
        }
    })
}

/// Runs a command that needs the models. They're only there once it has said that it waits for them.
fn before_the_models(rig: &Rig, arguments: &[&str]) -> Done {
    let late = rig.place.folder.join(script::LATE);
    fs::write(&late, "").unwrap();
    let [done] = run_before(rig, [arguments], || fs::remove_file(late).unwrap());
    done
}

#[test]
fn the_first_list_of_models_waits_until_there_are_some() {
    let rig = Rig::new();
    let done = before_the_models(&rig, &["model"]);
    assert_eq!(done.code, 0, "{done:?}");
    assert!(done.out.contains("* scripted-large"), "{done:?}");
    assert_eq!(done.err, "Making up some models.\n");

    // Without a sign-in, there are none.
    let rig = Rig::new();
    let mut first = rig.sepulkit(&["model"]);
    let done = end(start(first.env(sepulkit_tests::SIGN_IN_FIRST, "1")));
    assert_eq!(done.code, 1, "{done:?}");
}

#[test]
fn the_first_session_waits_for_the_models() {
    let rig = Rig::new();
    let done = before_the_models(&rig, &["new", "Hello"]);
    assert_eq!(done.code, 0, "{done:?}");
    assert_eq!(done.out, "Deterministic echo: Hello\n\n");
    assert!(done.err.starts_with("Making up some models.\n"), "{done:?}");
}

#[test]
fn the_host_goes_on_looking_for_models_after_a_crash() {
    let rig = Rig::new();
    std::fs::write(rig.place.folder.join(script::CRASH), "").unwrap();
    // Whoever asks before the crash gets to know about it, and everyone else has to wait a bit.
    let hello = || sepulkit(&rig, &["new", "Hello"]).code == 0;
    wait_until("an answer", hello);
    let crash = "the test wants the list of models to crash";
    assert!(rig.log().contains(crash));
}

#[cfg(unix)]
#[test]
fn a_folder_that_others_can_open_stays_as_it_is() {
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::new();
    let folder = &rig.place.folder;
    std::fs::set_permissions(folder, PermissionsExt::from_mode(0o755)).unwrap();
    let done = sepulkit(&rig, &["status"]);
    assert_eq!(done.code, 1, "{done:?}");
    assert!(done.err.contains("chmod go-rwx"), "{done:?}");
    assert!(std::fs::read_dir(folder).unwrap().next().is_none());
}

#[test]
fn a_prompt_prints_what_the_model_says() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let steps = [
        Step {
            say: "Let me look.".into(),
            pieces: 3,
            ..call("print", json!({ "bytes": 20 }))
        },
        say("It's **fine**."),
    ];
    let text = prompt("How is it?", &steps);
    let done = sepulkit(&rig, &["prompt", &session, &text]);
    assert_eq!(done.code, 0, "{done:?}");
    assert_eq!(done.out, "Let me look.\n\nIt's **fine**.\n\n");
    assert_eq!(done.err, "- Print something\n");

    // For scripts. The prompt can also come through the standard input.
    let text = prompt("And now?", &steps);
    let done = talk(&rig, &["prompt", &session, "--json", "-"], &[&text]);
    assert_eq!(done.code, 0, "{done:?}");
    let result: Value = serde_json::from_str(&done.out).unwrap();
    assert_eq!(result["session"], *session);
    assert_eq!(result["answer"], "It's **fine**.");
    assert_eq!(result["turn"]["state"], "complete");
    assert_eq!(result["turn"]["responseParts"].as_array().unwrap().len(), 3);
    assert_eq!(done.err, "");
}

#[test]
fn the_same_id_runs_once() {
    let rig = Rig::new();
    let steps = [
        call("run", json!({ "id": "once", "ms": 10 })),
        say("It ran."),
    ];
    let text = prompt("Run it", &steps);
    let arguments = ["new", "--id", "my-task", &text];
    for _ in 0..3 {
        assert_eq!(fine(&rig, &arguments), "It ran.\n\n");
    }
    // It's also found when there's much after it.
    chat(
        &rig,
        "my-task",
        (0..25).map(|number| format!("number {number}")),
    );
    let again = fine(&rig, &["prompt", "my-task", "--id", "my-task", &text]);
    assert_eq!(again, "It ran.\n\n");
    let other = sepulkit(&rig, &["prompt", "my-task", "--id", "my-task", "Other"]);
    assert_eq!(other.code, 1);
    assert!(other.err.contains("already started"), "{other:?}");
    // In another folder, it can't be the same.
    let elsewhere = rig.place.folder.to_str().unwrap();
    let other = [&arguments[..], &["--folder", elsewhere]].concat();
    let other = sepulkit(&rig, &other);
    assert_eq!(other.code, 1);
    assert!(other.err.contains("exists already"), "{other:?}");

    assert_eq!(rig.ledger()["once"], (1, 1));
    assert_eq!(json(&rig, &["list"]).as_array().unwrap().len(), 1);
}

#[test]
fn questions_are_answered_from_anywhere() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let file = rig.project().join("a.txt");

    let done = sepulkit(
        &rig,
        &["prompt", &session, &prompt("Write", &[writes("a.txt")])],
    );
    assert_eq!(done.code, 3);
    // The question is still there for the next client.
    let question = json(&rig, &["question", &session]);
    let call = question["call"].as_str().unwrap();
    assert_eq!(question["title"], "Write a.txt");
    assert_eq!(
        question["input"],
        "{\"path\":\"a.txt\",\"content\":\"new\"}"
    );
    assert_eq!(asked(&rig, &session), question);
    let expected = format!(
        "? Write a.txt\n  path: a.txt\n  content: new\n  \
         Needs your approval. You don't trust this folder yet.\n\
         To allow it:  sepulkit approve {session} --call {call}\n\
         To refuse it: sepulkit deny {session} --call {call} WHY\n"
    );
    assert_eq!(done.err, expected);
    assert_eq!(fine(&rig, &["question", &session]), expected);
    // A script has to know what it approves.
    for arguments in [
        &["approve", &session][..],
        &["approve", &session, "--call", "another-call"],
        &["deny", &session, "--call", "another-call"],
        // The next call may start like this one.
        &["approve", &session, "--call", &call[..13]],
        &["approve", &session, "--call", &call[call.len() - 4..]],
    ] {
        assert_eq!(sepulkit(&rig, arguments).code, 1, "{arguments:?}");
    }
    let denied = fine(&rig, &["deny", &session, "Not", "this", "one"]);
    assert_eq!(denied, "Refused: Write a.txt\n");
    fine(&rig, &["wait", &session]);
    let shown = fine(&rig, &["show", &session]);
    assert!(
        shown.contains("- Write a.txt\n  It wasn't allowed."),
        "{shown}"
    );
    assert!(!file.exists());
    let nothing = sepulkit(&rig, &["approve", &session, "--call", call]);
    assert_eq!(nothing.code, 1, "nothing to approve");

    let text = prompt("Write again", &[writes("a.txt")]);
    assert_eq!(sepulkit(&rig, &["prompt", &session, &text]).code, 3);
    let question = asked(&rig, &session);
    let call = question["call"].as_str().unwrap();
    let call = &call[call.len() - 8..];
    assert_eq!(
        fine(&rig, &["approve", &session, "--call", call]),
        "Approved: Write a.txt\n"
    );
    let waited = sepulkit(&rig, &["wait", &session, "--json"]);
    assert_eq!(waited.code, 0, "{waited:?}");
    assert!(file.exists());

    // Everything at once, and folders in which nobody needs to ask.
    fine(
        &rig,
        &[
            "prompt",
            &session,
            "--yes",
            &prompt("b", &[writes("b.txt")]),
        ],
    );
    let trusted = json(&rig, &["trust"]);
    assert_eq!(trusted["trusted"], true);
    fine(
        &rig,
        &["prompt", &session, &prompt("c", &[writes("c.txt")])],
    );
    fine(&rig, &["untrust"]);
    let last = sepulkit(
        &rig,
        &["prompt", &session, &prompt("d", &[writes("d.txt")])],
    );
    assert_eq!(last.code, 3);
    let exists = |name| rig.project().join(name).exists();
    assert_eq!(["b.txt", "c.txt", "d.txt"].map(exists), [true, true, false]);
}

/// If the user also trusts a folder above it, they have to know that agents still don't ask there.
#[test]
fn trust_in_exactly_one_folder_can_be_taken_back() {
    let rig = Rig::with_host();
    let (project, below) = (rig.project(), rig.project().join("below"));
    fs::create_dir(&below).unwrap();
    let project = project.to_str().unwrap();
    let below = below.to_str().unwrap();
    let trusted = || json(&rig, &["status"])["host"]["trustedFolders"].take();
    fine(&rig, &["trust"]);
    fine(&rig, &["trust", below]);
    assert_eq!(trusted(), json!([project, below]));
    let still = format!(
        "You don't trust {below} itself any more, but you still trust it because you trust \
         {project}.\n"
    );
    assert_eq!(fine(&rig, &["untrust", below]), still);
    assert_eq!(trusted(), json!([project]));

    // By now, its name may be written in another way, or lead elsewhere.
    fine(&rig, &["trust", below]);
    let name = if cfg!(windows) { "Below" } else { "moved" };
    fs::rename(below, rig.project().join(name)).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(name, below).unwrap();
    assert_eq!(
        json(&rig, &["untrust", below]),
        json!({ "folder": below, "trusted": true, "becauseOf": project })
    );
    assert_eq!(trusted(), json!([project]));
}

fn asked(rig: &Rig, session: &str) -> Value {
    let waited = sepulkit(rig, &["wait", session, "--json"]);
    assert_eq!(waited.code, 3, "{waited:?}");
    let mut waited: Value = serde_json::from_str(&waited.out).unwrap();
    waited["question"].take()
}

#[test]
fn a_yes_only_counts_for_its_own_prompt() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let first = prompt("First", &[writes("a.txt")]);
    assert_eq!(sepulkit(&rig, &["prompt", &session, &first]).code, 3);
    let second = prompt("Second", &[writes("b.txt")]);
    let done = sepulkit(&rig, &["prompt", &session, "--yes", &second]);
    assert_eq!(done.code, 3, "{done:?}");
    assert!(done.err.contains("? Write a.txt"), "{done:?}");

    fine(&rig, &["deny", &session]);
    fine(&rig, &["wait", &session, "--yes"]);
    let exists = |name| rig.project().join(name).exists();
    assert_eq!(["a.txt", "b.txt"].map(exists), [false, true]);
}

#[test]
fn a_long_question_can_be_read_before_the_answer() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let lines: Vec<String> = (0..400).map(|number| format!("This is {number}")).collect();
    let content = lines.join("\n");
    let write = call("write", json!({ "path": "long.txt", "content": content }));
    let done = sepulkit(&rig, &["prompt", &session, &prompt("Write", &[write])]);
    assert_eq!(done.code, 3);
    let start = "  path: long.txt\n  content:\n    This is 0\n";
    assert!(done.err.contains(start), "{done:?}");
    assert!(!done.err.contains("This is 399"));
    let hint = "This isn't all of it. `sepulkit question` shows the rest.";
    assert!(done.err.contains(hint), "{done:?}");

    let all = fine(&rig, &["question", &session]);
    assert!(all.contains("    This is 399\n  Needs"), "{all}");
    let question = json(&rig, &["question", &session]);
    let call = question["call"].as_str().unwrap();
    fine(&rig, &["approve", &session, "--call", call]);
    fine(&rig, &["wait", &session]);
    let written = std::fs::read_to_string(rig.project().join("long.txt"));
    assert_eq!(written.unwrap(), content);
}

#[test]
fn agents_cant_widen_what_they_may_do() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let text = prompt("Write", &[writes("a.txt")]);
    assert_eq!(sepulkit(&rig, &["prompt", &session, &text]).code, 3);
    let call = asked(&rig, &session)["call"].as_str().unwrap().to_owned();
    for arguments in [
        &["trust"][..],
        &["approve", &session, "--call", &call],
        &["wait", &session, "--yes"],
        &["move", &session, "."],
        &["sign-in"],
        &["sign-out"],
    ] {
        let mut command = rig.sepulkit(arguments);
        let done = end(start(command.env(AGENT_MARK, "1")));
        assert_eq!(done.code, 1, "{arguments:?}: {done:?}");
        assert!(done.err.contains("An agent can't do this"), "{done:?}");
    }
    let agent = |arguments: &[&str]| {
        let mut command = rig.sepulkit(arguments);
        end(start(command.env(AGENT_MARK, "1")))
    };
    let waited = agent(&["wait", &session]);
    let hint =
        format!("tell them. Once they've answered, `sepulkit wait {session}` shows the rest.\n");
    assert!(waited.code == 3 && waited.err.contains(&hint), "{waited:?}");
    let done = agent(&["prompt", &session, "--no-wait", "Later"]);
    assert_eq!(done.code, 0, "everything else is fine: {done:?}");
    assert!(!rig.project().join("a.txt").exists());
}

/// The list of all commands doesn't tell an agent what it could use them for.
#[test]
fn agents_get_help_of_their_own() {
    let rig = Rig::new();
    let help = |is_agent: bool, arguments: &[&str]| {
        let mut command = rig.sepulkit(arguments);
        if is_agent {
            command.env(AGENT_MARK, "1");
        }
        let done = end(start(&mut command));
        assert_eq!((done.code, &*done.err), (0, ""), "{arguments:?}");
        done.out
    };
    let (usage, page) = ("Usage: sepulkit", "You're an agent in Sepulkit");
    let [user, agent] = [false, true].map(|is_agent| help(is_agent, &["--help"]));
    assert!(user.contains(usage) && !user.contains(page), "{user}");
    assert!(agent.starts_with(page) && !agent.contains(usage), "{agent}");
    let [user, agent] = [false, true].map(|is_agent| help(is_agent, &["new", "--help"]));
    assert_eq!(user, agent);
}

#[test]
fn exit_codes_say_how_it_ended() {
    let rig = Rig::new();
    let session = new_session(&rig);

    // Stopped, and what waited still waits.
    let first = start(&mut rig.sepulkit(&["prompt", &session, &prompt("Long", &[long("long")])]));
    wait_until("the command", || rig.ledger().contains_key("long"));
    let next = start(&mut rig.sepulkit(&["prompt", &session, "--id", "next", "Next"]));
    let queue = || fine(&rig, &["queue", &session]);
    wait_until("the queue", || queue() == "1. Next\n");
    fine(&rig, &["stop", &session]);
    let first = end(first);
    assert_eq!(first.code, 5, "{first:?}");
    // On a busy computer, it may also say that somebody is still looking at what has changed.
    assert!(
        first.err.contains("  It was ended.\nStopped.\n"),
        "{first:?}"
    );
    assert_eq!(end(next).code, 6);
    assert_eq!(rig.ledger()["long"], (1, 0));
    assert_eq!(fine(&rig, &["queue", &session, "start", "next"]), "");
    let waited = fine(&rig, &["wait", &session, "next"]);
    // The agent may have been faster, and then only the rest is new.
    assert!(
        "Deterministic echo: Next\n\n".ends_with(&waited),
        "{waited:?}"
    );
    assert_eq!(
        sepulkit(&rig, &["stop", &session]).code,
        1,
        "nothing to stop"
    );

    // Failed, and it goes on.
    let failing = Step {
        fail: 1,
        error: Some(Failure::Rejected("Too long.".into())),
        ..say("Now it works.")
    };
    let failed = sepulkit(
        &rig,
        &["prompt", &session, &prompt("Fail once", &[failing])],
    );
    assert_eq!(failed.code, 4, "{failed:?}");
    assert_eq!(failed.err, "The turn has failed: Too long.\n");
    assert_eq!(fine(&rig, &["resume", &session]), "Now it works.\n\n");
    assert_eq!(
        sepulkit(&rig, &["resume", &session]).code,
        1,
        "nothing to resume"
    );

    let wrong = sepulkit(&rig, &["prompt", &session]);
    assert_eq!(wrong.code, 2);
    let needs_person = sepulkit(&rig, &["open", &session, "--json"]);
    assert_eq!(needs_person.code, 2);
    let unknown = sepulkit(&rig, &["wait", "nothing-like-this"]);
    assert_eq!(unknown.code, 1);
    assert!(unknown.err.contains("There's no session"), "{unknown:?}");
}

#[test]
fn prompts_wait_in_a_queue() {
    let rig = Rig::new();
    let session = new_session(&rig);
    rig.hold("a");
    let run = call("run", json!({ "id": "a" }));
    let text = prompt("Work", &[run, say("Halfway."), say("Never said")]);
    let id = fine(&rig, &["prompt", &session, "--no-wait", &text]);
    wait_until("the command", || rig.ledger().contains_key("a"));

    let send = |arguments: &[&str]| {
        let all = [&["prompt", &session, "--no-wait"], arguments].concat();
        fine(&rig, &all)
    };
    for name in ["One", "Two"] {
        send(&[name]);
    }
    // An agent that has something to say waits for the end of the turn, too.
    let mut command = rig.sepulkit(&["prompt", &session, "--no-wait", "Three"]);
    let sent = end(start(command.env(AGENT_MARK, "1")));
    assert_eq!(sent.code, 0, "{sent:?}");
    let queue = |change: &[&str]| fine(&rig, &[&["queue", &session], change].concat());
    assert_eq!(queue(&[]), "1. One\n2. Two\n3. Three\n");
    assert_eq!(queue(&["order", "3", "1"]), "1. Three\n2. One\n3. Two\n");
    assert_eq!(queue(&["remove", "2"]), "1. Three\n2. Two\n");
    send(&["--steer", "Hurry"]);
    assert_eq!(queue(&[]), "1. Hurry (steers)\n2. Three\n3. Two\n");
    let left = json(&rig, &["queue", &session]);
    assert_eq!(left[2]["message"]["text"], "Two");
    rig.release("a");

    fine(&rig, &["wait", &session, id.trim()]);
    fine(&rig, &["wait", &session]);
    let titles: Vec<String> = rig.requests().into_iter().map(|it| it.title).collect();
    // The steering prompt came in before the next step.
    assert_eq!(titles, ["Work", "Hurry", "Three", "Two"]);
}

#[test]
fn a_steered_agent_still_works_on_the_first_prompt() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let steer = |command: &str, steps: &[Step]| {
        rig.hold(command);
        let run = call("run", json!({ "id": command }));
        let text = prompt("Work", &[run, say("Never said")]);
        let work = start(&mut rig.sepulkit(&["prompt", &session, "--yes", "--json", &text]));
        wait_until("the command", || rig.ledger().contains_key(command));
        let hurry = prompt("Hurry", steps);
        let steer = ["prompt", &session, "--steer", "--no-wait", &hurry];
        fine(&rig, &steer);
        rig.release(command);
        let work = end(work);
        let result: Value = serde_json::from_str(&work.out).unwrap();
        (work.code, result)
    };

    // Whoever waits for it gets what the agent says in the end.
    let (code, result) = steer("a", &[say("In a hurry.")]);
    assert_eq!((code, &result["answer"]), (0, &json!("In a hurry.")));
    let shown = fine(&rig, &["show", &session, "--turns", "2"]);
    let note = "The agent goes on with the next message.\n";
    assert!(shown.contains(note), "{shown}");

    // The yes was only for the first prompt.
    let (code, result) = steer("b", &[writes("a.txt")]);
    assert_eq!(code, 3, "{result}");
    assert_eq!(result["question"]["title"], "Write a.txt");
}

#[test]
fn sessions_can_be_found_shown_and_deleted() {
    let rig = Rig::new();
    let first = new_session(&rig);
    let second = new_session(&rig);
    fine(&rig, &["prompt", &first, "Fix the parser"]);
    fine(&rig, &["prompt", &second, "Write a poem"]);

    let list = fine(&rig, &["list"]);
    let lines: Vec<&str> = list.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].contains("Write a poem"), "{list}");
    assert!(lines[1].contains("Fix the parser"), "{list}");
    assert_eq!(fine(&rig, &["list", "-n", "1"]).lines().count(), 1);

    // By a part of the title, by the end of the ID as it's shown in the list, and by `last`.
    let end = lines[1].split_whitespace().next().unwrap();
    for name in ["parser", "PARSER", end, &first] {
        let shown = json(&rig, &["show", name]);
        assert_eq!(shown["session"], *first, "{name}");
    }
    assert_eq!(json(&rig, &["show", "last"])["session"], *second);
    let unclear = sepulkit(&rig, &["show", "p"]);
    assert_eq!(unclear.code, 1);
    assert!(unclear.err.contains("fits several sessions"), "{unclear:?}");

    fine(&rig, &["rename", "poem", "A", "haiku"]);
    assert_eq!(json(&rig, &["show", "haiku"])["title"], "A haiku");

    chat(
        &rig,
        &first,
        (1..=30).map(|number| format!("Number {number}")),
    );
    let shown = fine(&rig, &["show", &first, "-n", "2"]);
    assert_eq!(
        shown,
        "> Number 29\n\nDeterministic echo: Number 29\n\n\
         > Number 30\n\nDeterministic echo: Number 30\n\n"
    );
    let all = json(&rig, &["show", &first, "--all"]);
    assert_eq!(all["turns"].as_array().unwrap().len(), 31);

    fine(&rig, &["delete", &first, &second]);
    assert_eq!(fine(&rig, &["list"]), "");
}

/// Sessions of Copilot are in the list like all others, but they don't get in the way.
#[test]
fn sessions_of_copilot_can_be_told_apart() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut logs = [1, 2, 3].map(|number| new_log(&copilot, &rig, number));
    logs.iter_mut().for_each(|log| log.prompt("Hi"));
    let sql = format!(
        "INSERT INTO sessions VALUES ('{}', 'Old', '2026-01-01T00:00:00Z')",
        logs[2].id
    );
    copilot.database().execute_batch(&sql).unwrap();

    let list = sepulkit(&rig, &["list"]);
    let is_marked = |line: &str| line.ends_with(", from the Copilot CLI)");
    assert_eq!(list.out.lines().filter(|line| is_marked(line)).count(), 2);
    assert_eq!(list.out.lines().count(), 2);
    assert!(list.err.contains("archived: 1."), "{list:?}");
    let all = fine(&rig, &["list", "--archived"]);
    let archived = all.lines().find(|line| line.contains("Old")).unwrap();
    assert!(archived.ends_with(", from the Copilot CLI, archived)"));
    assert_eq!(all.lines().count(), 3);
    assert_eq!(json(&rig, &["status"])["sessions"]["fromCopilot"], 3);

    // Nobody is taken into one of them without asking for it.
    let done = talk(&rig, &[], &["Hello"]);
    assert_eq!(done.code, 0, "{done:?}");
    assert!(
        done.err.contains("Copilot has 2 in this folder."),
        "{done:?}"
    );
    assert!(done.out.ends_with("Deterministic echo: Hello\n\n"));
    let own = json(&rig, &["show", "last"])["session"].take();
    let own = own.as_str().unwrap();
    let count = |from: &str| fine(&rig, &["list", "--from", from]).lines().count();
    assert_eq!([count("sepulkit"), count("copilot")], [1, 2]);

    fine(&rig, &["archive", own]);
    assert_eq!([count("sepulkit"), count("copilot")], [0, 2]);
    fine(&rig, &["unarchive", own]);
    assert_eq!([count("sepulkit"), count("copilot")], [1, 2]);

    // The next time, it's the one of Sepulkit, whatever is newer.
    let done = talk(&rig, &[], &["Hello again"]);
    assert!(done.out.contains("> Hello\n"), "{done:?}");
    assert_eq!(count("sepulkit"), 1);
}

#[test]
fn a_session_goes_on_with_another_model_in_another_folder() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut log = new_log(&copilot, &rig, 1);
    let gone = rig.project().join("gone");
    let about = format!("cwd: {}\nname: Old\n", gone.display());
    std::fs::write(log.folder.join("workspace.yaml"), about).unwrap();
    log.add("session.model_change", json!({ "newModel": "retired" }));
    log.model = "retired";
    log.prompt("Hi");
    log.reply("Hello.");
    assert_eq!(fine(&rig, &["show", "old"]), "> Hi\n\nHello.\n\n");
    let refused = sepulkit(&rig, &["prompt", "old", "Go on"]);
    assert_eq!(refused.code, 1);
    for hint in [
        "! Its model retired doesn't exist any more. `--model` chooses another one.\n",
        "! Its folder doesn't exist any more. `sepulkit move` chooses another one.\n",
        "\"retired\", doesn't exist any more. Choose another one first.\n",
    ] {
        assert!(refused.err.contains(hint), "{refused:?}");
    }

    let gone = gone.to_str().unwrap();
    assert_eq!(sepulkit(&rig, &["move", "old", gone]).code, 1);
    let folder = sepulkit_link::files::real_path(&rig.project()).unwrap();
    let folder = folder.to_str().unwrap();
    let moved = fine(&rig, &["move", "old", "."]);
    assert_eq!(moved, format!("The agent works in {folder} now.\n"));
    let done = sepulkit(&rig, &["prompt", "old", "--model", "small", "Go on"]);
    assert_eq!(done.out, "Deterministic echo: Go on\n\n", "{done:?}");
    let done = sepulkit(&rig, &["prompt", "old", "And on"]);
    assert_eq!((done.code, &*done.err), (0, ""));
    assert!(fine(&rig, &["list"]).contains(folder));

    // The same in a conversation.
    let other = rig.project().join("other");
    std::fs::create_dir(&other).unwrap();
    let done = talk(&rig, &["open", "old"], &["/move other", "/move nowhere"]);
    let moved = format!(
        "The agent works in {folder}{}other now.\n",
        std::path::MAIN_SEPARATOR
    );
    assert!(done.out.contains(&moved), "{done:?}");
    assert!(
        done.out.contains("! There's no folder nowhere."),
        "{done:?}"
    );
}

#[test]
fn the_work_of_sub_agents_can_be_read() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut log = new_log(&copilot, &rig, 1);
    ask_an_agent(&mut log);
    log.prompt("Thanks");
    let agents = fine(&rig, &["agents", "Session 1"]);
    assert!(agents.starts_with("  1. "), "{agents}");
    assert!(agents.ends_with("  The one who looks\n"), "{agents}");
    let expected = "> Look.\n\nI'll look.\n\n- Read a\nI see.\n\n";
    for agent in ["1", "looks"] {
        let shown = fine(&rig, &["show", "Session 1", "--agent", agent]);
        assert_eq!(shown, expected);
    }
    let lines = ["/agents", "/agent 1", "/agent 2"];
    let done = talk(&rig, &["open", "Session 1"], &lines);
    let last = done.out.split("> Look.\n").last().unwrap();
    assert!(done.out.contains(&agents), "{done:?}");
    assert!(last.contains("I see.\n"), "{done:?}");
    assert!(
        last.contains("that was \"The one who looks\".\n"),
        "{done:?}"
    );
    assert!(
        last.contains("! This session has no sub-agent \"2\".\n"),
        "{done:?}"
    );
}

#[test]
fn an_import_says_what_it_has_done() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    new_log(&copilot, &rig, 1).prompt("Hi");
    let bad = new_log(&copilot, &rig, 2);
    // It looks as if there was a prompt, but there's none.
    bad.raw("{\"type\":\"session.title\",\"data\":{\"like\":\"user.message\"}}\n");
    let done = fine(&rig, &["import"]);
    let start = "2 sessions of Copilot. 1 was imported now, 0 had something new.\n! Session 2: ";
    assert!(done.starts_with(start), "{done}");
    assert_eq!(done.lines().count(), 2, "{done}");
    let report = json(&rig, &["import"]);
    assert_eq!([&report["sessions"], &report["new"]], [2, 0]);
    let refused = sepulkit(&rig, &["show", "Session 2"]);
    assert_eq!(refused.code, 1);
    let problem = report["problems"][0]["problem"].as_str().unwrap();
    assert!(refused.err.contains(problem), "{refused:?}");

    let rig = Rig::new();
    let done = fine(&rig, &["import"]);
    assert_eq!(
        done,
        "! There are no sessions of GitHub Copilot on this computer.\n"
    );
}

/// Adds sessions that Copilot has but nobody can read, so a look for sessions doesn't end before the
/// result of this is called. They don't have a prompt, so they never show up.
#[cfg(windows)]
fn hold_up_looks(copilot: &Copilot) -> impl FnOnce() {
    use std::os::windows::fs::OpenOptionsExt;

    // The importer gives each file 2 s that another program doesn't share. For all of these, that's
    // longer than anything here waits.
    let logs = (2..50).map(|number| copilot.session(number));
    let files = logs.flat_map(|log| [log.folder.join("workspace.yaml"), log.file()]);
    // If a virus scanner has one of them open right now, the others are enough.
    let open = |file| fs::File::options().read(true).share_mode(0).open(file);
    let held: Vec<fs::File> = files.flat_map(open).collect();
    move || drop(held)
}

/// The same with something that's possible everywhere: the database of Copilot's app changes all the
/// time, so for some seconds, nobody gets a copy of it that fits together.
#[cfg(unix)]
fn hold_up_looks(copilot: &Copilot) -> impl FnOnce() {
    use std::{io::Seek, time::Duration};

    let mut file = fs::File::create_new(copilot.home().join("data.db")).unwrap();
    // It takes a while to copy that much and to find out that it's different by now.
    file.set_len(200_000_000).unwrap();
    let holds = Arc::new(());
    let is_held = Arc::downgrade(&holds);
    thread::spawn(move || {
        for number in 0_u64.. {
            if is_held.strong_count() == 0 {
                return;
            }
            file.rewind().unwrap();
            file.write_all(&number.to_le_bytes()).unwrap();
            thread::sleep(Duration::from_millis(1));
        }
    });
    move || drop(holds)
}

#[test]
fn a_list_says_if_something_is_missing() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    // Whoever had everything once waits only a moment for the first look.
    let memory = json!({ "has_imported": true }).to_string();
    fs::write(rig.place.folder.join("host.json"), memory).unwrap();
    new_log(&copilot, &rig, 1).prompt("Hi");
    let release = hold_up_looks(&copilot);

    let first = sepulkit(&rig, &["list"]);
    assert_eq!((first.code, &*first.out), (0, ""), "{first:?}");
    assert!(first.err.contains("That's not all."), "{first:?}");
    // Whoever has to know waits for the rest.
    let commands: [&[&str]; 2] = [&["list", "--json"], &["show", "Session 1"]];
    let [all, shown] = run_before(&rig, commands, release);
    assert_eq!(all.code, 0, "{all:?}");
    let all: Value = serde_json::from_str(&all.out).unwrap();
    assert_eq!(all[0]["title"], "Session 1", "{all}");
    assert_eq!(shown.code, 0, "{shown:?}");
}

#[test]
fn nobody_waits_for_a_session_that_is_gone() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let text = prompt("Long", &[long("long")]);
    fine(&rig, &["prompt", &session, "--no-wait", &text]);
    wait_until("the command", || rig.ledger().contains_key("long"));
    let waits = start(&mut rig.sepulkit(&["prompt", &session, "Later"]));
    let queue = || fine(&rig, &["queue", &session]);
    wait_until("the queue", || queue() == "1. Later\n");
    fine(&rig, &["delete", &session]);
    let waits = end(waits);
    assert_eq!(waits.code, 1, "{waits:?}");
    assert!(waits.err.contains("The session was deleted."), "{waits:?}");
}

#[test]
fn long_outputs_are_complete() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let print = |bytes: u32| call("print", json!({ "bytes": bytes }));
    let text = prompt("Print", &[print(300_000), print(30), say("Done.")]);
    fine(&rig, &["prompt", &session, &text]);

    let last = fine(&rig, &["output", &session]);
    assert_eq!(
        last,
        format!(
            "Print something\n\nbytes: 30\n\n{}\n",
            "0123456789".repeat(3)
        )
    );
    let shown = json(&rig, &["show", &session]);
    let call = &shown["turns"][0]["responseParts"][0]["toolCall"]["toolCallId"];
    let first = fine(&rig, &["output", &session, call.as_str().unwrap()]);
    let output = "0123456789".repeat(30_000);
    assert_eq!(
        first,
        format!("Print something\n\nbytes: 300000\n\n{output}\n")
    );
}

/// Where an old output was cleared from its conversation, an agent only sees how the ID of the call
/// ends. By then, the file can be another one.
#[test]
fn an_agent_sees_again_what_a_call_has_returned() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let (text, cat) = (rig.project().join("a.txt"), rig.project().join("cat.png"));
    let old = "as it was\n".repeat(200);
    fs::write(&text, &old).unwrap();
    fs::write(&cat, drawn(40, 30)).unwrap();
    let read = |path: &str| call("read", json!({ "path": path }));
    let steps = [read("a.txt"), read("cat.png"), say("Done.")];
    fine(&rig, &["prompt", &session, &prompt("Read", &steps)]);
    fs::write(&text, "as it is\n").unwrap();
    fs::write(&cat, drawn(10, 10)).unwrap();
    // With these, there are 17 calls. So at least two of their IDs end with the same digit.
    let prints = (0..15).map(|_| ("print", json!({ "bytes": 10 })));
    let full = Step {
        tokens: 190_000,
        ..say("Done.")
    };
    let steps = [calls(prints), full];
    fine(&rig, &["prompt", &session, &prompt("Print", &steps)]);
    // From here on, there's only a summary of all this in the conversation.
    fine(&rig, &["prompt", &session, "Go on"]);
    let shown = fine(&rig, &["show", &session, "-n", "1"]);
    assert!(shown.contains("was shortened to make room"), "{shown}");

    let temporary = rig.project().with_file_name("temporary");
    fs::create_dir(&temporary).unwrap();
    let agent = |arguments: &[&str]| {
        let mut command = rig.sepulkit(arguments);
        let command = command.env(AGENT_MARK, "1").env(SESSION_MARK, &session);
        let places = ["TEMP", "TMP", "TMPDIR"].map(|name| (name, &temporary));
        end(start(command.envs(places)))
    };
    let list = agent(&["output"]);
    assert_eq!((list.code, &*list.err), (0, ""));
    let lines = list.out.lines().map(|line| {
        let [id, moment, title] = line.split("  ").collect::<Vec<_>>()[..] else {
            panic!("{line}");
        };
        assert_eq!((id.len(), moment.len()), (8, "2026-12-30 12:00".len()));
        (&id[2..], title)
    });
    let lines: Vec<_> = lines.collect();
    let (prints, reads) = lines.split_at(15);
    assert!(prints.iter().all(|(_, title)| *title == "Print something"));
    let [(cat, "Read cat.png"), (id, "Read a.txt")] = reads[..] else {
        panic!("{reads:?}");
    };

    let seen = format!("Read a.txt\n\n{old}");
    let again = agent(&["output", id]);
    assert_eq!((&*again.out, &*again.err), (&*seen, ""));
    let only_call = agent(&["output", id, "--call"]);
    let expected = "{\n  \"path\": \"a.txt\"\n}\n";
    assert_eq!((&*only_call.out, &*only_call.err), (expected, ""));
    // What isn't text can be saved.
    let image = agent(&["output", cat]);
    let name = image.out.strip_prefix("Read cat.png\n\n[image ").unwrap();
    let name = name.strip_suffix("]\n").unwrap();
    let save = format!("`sepulkit image {session} {name}` saves the image as a file.\n");
    assert_eq!(image.err, save);
    // An agent only wants to read it, so it isn't left in the project. In the list, it has only seen the ID of
    // the call.
    let of_call = list.out.lines().find(|line| line.ends_with("Read cat.png"));
    let of_call = of_call.unwrap().split("  ").next().unwrap();
    for (arguments, file) in [
        (&["image", name][..], "cat.png"),
        (&["image", &session, name], "cat (2).png"),
        (&["image", of_call], "cat (3).png"),
    ] {
        let saved = agent(arguments);
        assert_eq!(saved.err, "To see it, read this file.\n");
        let saved = Path::new(saved.out.trim_end());
        assert_eq!(saved, temporary.join(file));
        assert_eq!(fs::read(saved).unwrap(), drawn(40, 30));
    }
    let none = agent(&["image", "abcdef01"]);
    assert_eq!((none.code, &*none.out), (1, ""));
    for hint in ["no such image in this session", "no session \"abcdef01\""] {
        assert!(none.err.contains(hint), "{none:?}");
    }
    // There's a `cat.png` already.
    let saved = sepulkit(&rig, &["image", &session, name]);
    assert_eq!((&*saved.out, &*saved.err), ("cat (2).png\n", ""));
    assert!(rig.project().join("cat (2).png").is_file());

    // Everybody else has to say which session they mean.
    assert_eq!(fine(&rig, &["output", &session, id]), seen);
    assert_eq!(fine(&rig, &["output", &session, "--list"]), list.out);
    let all = json(&rig, &["output", &session, "--list"]);
    assert!(all[16]["id"].as_str().unwrap().ends_with(id), "{all}");
    let which = sepulkit(&rig, &["output"]);
    assert_eq!(which.code, 1);
    assert!(which.err.contains("Which session?"), "{which:?}");

    // Nobody guesses if it could be another one.
    let mut digits = lines.iter().map(|(id, _)| &id[5..]);
    let is_there_twice = |digit: &&str| lines.iter().filter(|it| it.0.ends_with(digit)).count() > 1;
    let digit = digits.find(is_there_twice).unwrap();
    let several = agent(&["output", &session, digit]);
    assert_eq!((several.code, &*several.out), (1, ""));
    let mut fitting = several.err.lines();
    let about = fitting.next().unwrap();
    assert!(
        about.contains(&format!("\"{digit}\" fits several calls")),
        "{about}"
    );
    let mut seen = 0;
    for line in fitting {
        let id = line.split("  ").next().unwrap();
        assert!(id.ends_with(digit) && list.out.contains(line), "{line}");
        seen += 1;
    }
    assert!((2..=10).contains(&seen), "{several:?}");

    let none = agent(&["output", "abcdef0123"]);
    assert_eq!((none.code, &*none.out), (1, ""));
    for hint in [
        "This session has no call \"abcdef0123\". `sepulkit output` shows all that have ended.\n",
        "There's no session \"abcdef0123\".",
    ] {
        assert!(none.err.contains(hint), "{none:?}");
    }
    let none = sepulkit(&rig, &["output", &session, "abcdef0123"]);
    let hint = format!("`sepulkit output {session} --list` shows all");
    assert!(none.code == 1 && none.err.contains(&hint), "{none:?}");

    // An agent can still name another session.
    let other = new_session(&rig);
    let steps = [call("print", json!({ "bytes": 5 })), say("Done.")];
    fine(&rig, &["prompt", &other, &prompt("Print", &steps)]);
    let last = agent(&["output", &other[28..]]);
    assert_eq!(last.out, "Print something\n\nbytes: 5\n\n01234\n");
    let note = format!("This is the last one of the session {other}.");
    assert!(last.err.contains(&note), "{last:?}");
}

#[test]
fn models_can_be_chosen() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let model = |arguments: &[&str]| json(&rig, &[&["model"], arguments].concat());
    assert_eq!(model(&[])["current"], "scripted-large");
    assert_eq!(model(&[])["models"].as_array().unwrap().len(), 2);

    fine(&rig, &["prompt", &session, "A"]);
    fine(&rig, &["model", "large:high", "--session", &session]);
    fine(&rig, &["prompt", &session, "B"]);
    fine(&rig, &["prompt", &session, "--model", "small", "C"]);
    fine(&rig, &["prompt", &session, "D"]);
    fine(&rig, &["model", "large:low"]);
    fine(&rig, &["new", "E"]);
    fine(&rig, &["prompt", &session, "F"]);
    let asked = rig.requests().into_iter();
    let asked: Vec<_> = asked.map(|it| (it.title, it.model, it.effort)).collect();
    let expected = [
        ("A", "scripted-large", None),
        ("B", "scripted-large", Some("high")),
        ("C", "scripted-small", None),
        ("D", "scripted-small", None),
        ("E", "scripted-large", Some("low")),
        ("F", "scripted-small", None),
    ];
    let expected = expected.map(|(title, model, effort)| {
        (
            title.to_owned(),
            model.to_owned(),
            effort.map(str::to_owned),
        )
    });
    assert_eq!(asked, expected);

    // How long a conversation may get is a part of the choice, too.
    let config = |arguments: &[&str]| model(arguments)["config"].clone();
    let low = json!({ "thinkingLevel": "low", "contextTier": "default" });
    assert_eq!(config(&["large:low"]), low);
    let both = json!({ "thinkingLevel": "high", "contextTier": "long_context" });
    assert_eq!(config(&["large:high:long"]), both);
    let shown = fine(&rig, &["model"]);
    assert!(
        shown.contains("Scripted large  (low, *high)  (normal, *long)  can hear recordings\n"),
        "{shown}"
    );
    let long = json!({ "contextTier": "long_context" });
    assert_eq!(config(&["large"]), long, "nothing was said about it");
    assert_eq!(
        config(&["large:normal"]),
        json!({ "contextTier": "default" })
    );
    // The other session still has its own.
    let own = model(&["large", "--session", &session]);
    assert_eq!(own["config"], json!({ "contextTier": "default" }));
    assert_eq!(config(&["large:long"]), long);

    let wrong = sepulkit(&rig, &["model", "small:high"]);
    assert_eq!(wrong.code, 1);
    assert!(wrong.err.contains("no thinking levels"), "{wrong:?}");
    assert_eq!(
        sepulkit(&rig, &["model", "scripted"]).code,
        1,
        "it could be both"
    );
}

#[test]
fn signing_in_shows_a_code() {
    let rig = Rig::new();
    let state = || json(&rig, &["status"])["host"]["signIn"].take();
    wait_until("the account", || state()["state"] == "signedOut");
    let shown = fine(&rig, &["sign-in"]);
    assert_eq!(
        shown,
        "Open https://example.com/device and enter the code ABCD-1234.\n\
         You're signed in as octocat.\n"
    );
    let signed_in = json!({ "state": "signedIn", "account": "octocat", "through": null });
    assert_eq!(state(), signed_in);
    assert_eq!(fine(&rig, &["sign-in"]), "You're signed in as octocat.\n");
    let signed_out = fine(&rig, &["sign-out"]);
    assert!(signed_out.contains("aren't signed in"), "{signed_out}");
    assert_eq!(state()["state"], "signedOut");
}

/// The first host downloads a lot before it can say who's signed in.
#[test]
fn signing_out_is_quick_if_nobody_has_signed_in() {
    let rig = Rig::new();
    let nobody = "Sepulkit has no sign-in of its own.\n";
    assert_eq!(fine(&rig, &["sign-out"]), nobody);
    assert!(!rig.place.had_host(), "nobody needs a host for that");

    fs::write(rig.place.folder.join(script::LATE), "").unwrap();
    rig.start_host();
    wait_until("the host", || rig.place.had_host());
    assert_eq!(fine(&rig, &["sign-out"]), nobody);
}

#[test]
fn a_token_is_only_plain_text_if_the_user_agrees() {
    let rig = Rig::new();
    // The host keeps the variables of the client that has started it.
    let mut first = rig.sepulkit(&["sign-in"]);
    let done = end(start(first.env(sepulkit_tests::NO_KEYRING, "1")));
    assert_eq!(done.code, 1);
    assert!(done.err.contains("no keyring"), "{done:?}");
    let state = || json(&rig, &["status"])["host"]["signIn"].take();
    assert_eq!(state()["state"], "signedOut");

    let agreed = fine(&rig, &["sign-in", "--plain-text"]);
    assert!(
        agreed.ends_with("You're signed in as octocat.\n"),
        "{agreed}"
    );
}

#[test]
fn the_sign_in_of_another_program_is_enough() {
    let rig = Rig::new();
    let mut first = rig.sepulkit(&["list"]);
    let done = end(start(first.env(sepulkit_tests::OTHER_SIGN_IN, "1")));
    assert_eq!(done.code, 0, "{done:?}");
    let status = || fine(&rig, &["status"]);
    let other = "You're signed in as hubot through the GitHub CLI.\n";
    wait_until("the account", || status().contains(other));
    // Sepulkit can have its own all the same, and goes back to the other one afterwards.
    let own = fine(&rig, &["sign-in"]);
    assert!(own.ends_with("You're signed in as octocat.\n"), "{own}");
    assert_eq!(fine(&rig, &["sign-out"]), other);
}

#[test]
fn a_client_outlives_its_host() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let steps = [
        call("run", json!({ "id": "before", "ms": 10 })),
        call("run", json!({ "id": "during", "ms": 1_500 })),
        call("run", json!({ "id": "after", "ms": 10 })),
        say("All done."),
    ];
    let client = start(&mut rig.sepulkit(&["prompt", &session, &prompt("Work", &steps)]));
    wait_until("the second command", || rig.ledger().contains_key("during"));
    assert_eq!(rig.kill_started_hosts(), 1);

    let done = end(client);
    assert_eq!(done.code, 0, "{done:?}");
    assert_eq!(done.out, "All done.\n\n");
    // A virus scanner can make a new program slow, and then there's a line about that.
    let lines = done.err.lines();
    let lines: Vec<&str> = lines.filter(|line| !line.contains("done after")).collect();
    let expected = [
        "- Run before",
        "- Run during",
        "The host was restarted.",
        "- Run during was lost, so its outcome is unknown.",
        "- Run after",
    ];
    assert_eq!(lines, expected);
    let starts: Vec<u32> = rig.ledger().values().map(|(started, _)| *started).collect();
    assert_eq!(starts, [1, 1, 1]);
}

// Talking.

#[test]
fn a_talk_works_without_a_terminal() {
    let rig = Rig::new();
    // The first one creates a session, and the next one finds it.
    let done = talk(&rig, &[], &["Hello", "/wait", "", "Again\\", "and again"]);
    assert_eq!(done.code, 0, "{done:?}");
    let title = done.out.lines().next().unwrap();
    let folder = format!("in {}, with scripted-large", rig.project().display());
    assert!(title.ends_with(&folder), "{title}");
    let rest = done.out.split_once('\n').unwrap().1;
    let (warning, rest) = rest.split_once('\n').unwrap();
    assert!(warning.starts_with("You don't trust this folder yet"));
    assert_eq!(
        rest,
        "> Hello\nDeterministic echo: Hello\n\n\
         > Again\n> and again\nDeterministic echo: Again\nand again\n\n"
    );
    let done = talk(&rig, &[], &[]);
    assert!(done.out.contains("Deterministic echo: Hello"), "{done:?}");
    assert_eq!(json(&rig, &["list"]).as_array().unwrap().len(), 1);
}

#[test]
fn a_talk_can_do_everything() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let write = one_line("Write", &[writes("a.txt"), say("Done writing.")]);
    rig.hold("x");
    let run = [call("run", json!({ "id": "x" })), say("Done running.")];
    let run = one_line("Run", &run);
    let (client, input) = start_talk(&rig, &["open", &session]);
    let lines = [
        "/help",
        "/nonsense",
        "/model small",
        &write,
        "/wait",
        "maybe",
        "y",
        "/wait",
        &run,
    ];
    write_lines(&input, &lines);
    // Before that, the agent would get "Faster" at once, because it hasn't started anything yet.
    wait_until("the command", || rig.ledger().contains_key("x"));
    let lines = [
        "/queue Later",
        "/queue Never",
        "Faster",
        "/waiting",
        "/remove 3",
        "/wait",
        "/output",
        "/rename My session",
        "/sessions",
        "/trust",
        "/untrust",
        "/sign-in",
        "/sign-out",
        "/more",
        "/stop",
        "/resume",
    ];
    write_lines(&input, &lines);
    drop(input);
    let queue = || fine(&rig, &["queue", &session]);
    wait_until("the queue", || queue() == "1. Faster (steers)\n2. Later\n");
    rig.release("x");
    let done = end(client);
    assert_eq!(done.code, 1, "some of it didn't work: {done:?}");
    assert_eq!(done.err, "");
    let mut rest = &*done.out;
    let project = rig.project().display().to_string();
    let expected = [
        "Ctrl+C stops the agent",
        "! There's no /nonsense",
        "* scripted-small",
        "> Write",
        "? Write a.txt",
        "Needs your approval. You don't trust this folder yet.",
        "! The agent waits for your answer: y, or n and why.",
        "Done writing.",
        "> Run",
        "The agent gets this when it's done.",
        "The agent gets this before it starts anything else.",
        "1. Faster (steers)",
        "2. Later",
        "3. Never",
        "Deterministic echo: Faster",
        "> Later",
        "Deterministic echo: Later",
        "Run x",
        "My session",
        &format!("Done: {project}"),
        &format!("Done: {project}"),
        "Open https://example.com/device and enter the code ABCD-1234.",
        "You're signed in as octocat.",
        "! There's nothing older.",
        "! The agent isn't working.",
        "! The last turn didn't fail.",
    ];
    for part in expected {
        let at = rest.find(part);
        let at = at.unwrap_or_else(|| panic!("no \"{part}\" in this:\n{rest}\n\n{}", done.out));
        rest = &rest[at + part.len()..];
    }
    assert!(rig.project().join("a.txt").exists());
    assert_eq!(rig.ledger()["x"], (1, 1));
}

/// A talk takes a prompt line by line.
fn one_line(title: &str, steps: &[Step]) -> String {
    script::prompt(title, steps).replace('\n', "\\\n")
}

#[test]
fn half_a_text_isnt_a_prompt() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let done = talk(&rig, &["open", &session], &["Delete everything\\"]);
    assert_eq!(done.code, 1, "{done:?}");
    assert!(done.err.contains("it should go on"), "{done:?}");
    assert!(rig.requests().is_empty());
}

#[test]
fn a_talk_ends_when_the_agent_needs_someone() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let write = one_line("Write", &[writes("a.txt")]);
    let done = talk(&rig, &["open", &session], &[&write]);
    assert_eq!(done.code, 3, "{done:?}");
    let done = talk(&rig, &["open", &session], &["n not like this"]);
    assert_eq!(done.code, 0, "{done:?}");
    assert!(done.out.contains("wasn't allowed"), "{done:?}");

    // It also moves between sessions.
    let lines = [
        "/new",
        "In another one",
        "/wait",
        "/open last",
        "/delete",
        "/quit",
    ];
    let done = talk(&rig, &["open", &session], &lines);
    assert_eq!(done.code, 0, "{done:?}");
    let list = json(&rig, &["list"]);
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert!(list[0]["resource"].as_str().unwrap().ends_with(&session));
}

/// A talk that the test can listen to.
struct Live {
    child: Child,
    input: ChildStdin,
    heard: Arc<Mutex<String>>,
}

impl Live {
    fn start(rig: &Rig, arguments: &[&str]) -> Self {
        let mut child = start(rig.sepulkit(arguments).stdin(Stdio::piped()));
        let input = child.stdin.take().unwrap();
        let mut output = child.stdout.take().unwrap();
        let heard = Arc::new(Mutex::new(String::new()));
        let writes = heard.clone();
        thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(count @ 1..) = output.read(&mut buffer) {
                let text = String::from_utf8_lossy(&buffer[..count]);
                writes.lock().unwrap().push_str(&text.replace("\r\n", "\n"));
            }
        });
        Self {
            child,
            input,
            heard,
        }
    }

    fn write(&mut self, line: &str) {
        self.input
            .write_all(format!("{line}\n").as_bytes())
            .unwrap();
    }

    /// Returns everything up to this text, and forgets it.
    fn hear(&self, text: &str) -> String {
        wait_until(text, || self.heard.lock().unwrap().contains(text));
        let mut heard = self.heard.lock().unwrap();
        let end = heard.find(text).unwrap() + text.len();
        heard.drain(..end).collect()
    }
}

#[test]
fn older_turns_go_on_where_they_were_after_a_restart() {
    let rig = Rig::new();
    let session = new_session(&rig);
    chat(
        &rig,
        &session,
        (1..=60).map(|number| format!("Turn {number}")),
    );
    let mut live = Live::start(&rig, &["open", &session]);
    let first = live.hear("> Turn 60");
    assert!(first.contains("> Turn 58\n") && !first.contains("> Turn 57\n"));
    let more = |live: &mut Live| {
        live.write("/more");
        let shown = live.hear("Up to here, that was older.");
        let turns = shown.lines().filter_map(|it| it.strip_prefix("> Turn "));
        turns
            .map(|number| number.parse().unwrap())
            .collect::<Vec<u32>>()
    };
    assert_eq!(more(&mut live), (38..=57).collect::<Vec<_>>());
    assert_eq!(rig.kill_started_hosts(), 1);
    live.hear("The host was restarted.");
    // The client has only three turns now, but the screen has more.
    assert_eq!(more(&mut live), (18..=37).collect::<Vec<_>>());
    live.write("/quit");
    assert!(end_of(&mut live.child).success());
}

#[test]
fn a_script_can_stop_listening() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let mut child = start(rig.sepulkit(&["open", &session]).stdin(Stdio::piped()));
    drop(child.stdout.take());
    let mut input = child.stdin.take().unwrap();
    // It may be gone already.
    let _ = input.write_all(b"Hello\n/wait\n");
    drop(input);
    let done = end(child);
    assert_eq!((done.code, &*done.err), (0, ""));
}

#[test]
fn a_line_that_isnt_text_is_an_error() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let mut child = start(rig.sepulkit(&["open", &session]).stdin(Stdio::piped()));
    let mut input = child.stdin.take().unwrap();
    input.write_all(b"Hello\n/wait\n\xff\xfe\nNever\n").unwrap();
    drop(input);
    let done = end(child);
    assert_eq!(done.code, 1);
    assert!(done.err.contains("Can't read the next line"), "{done:?}");
    assert_eq!(rig.requests().len(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn a_full_disk_is_an_error() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let full = std::fs::OpenOptions::new().write(true).open("/dev/full");
    let mut command = rig.sepulkit(&["show", &session, "--json"]);
    let command = command.stdout(full.unwrap()).stderr(Stdio::piped());
    let done = end(command.spawn().unwrap());
    assert_eq!(done.code, 1);
    assert!(done.err.contains("Can't write the output"), "{done:?}");
}

/// A person who presses Ctrl+C doesn't end the work.
#[cfg(unix)]
#[test]
fn an_impatient_user_can_leave() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let text = prompt("Long", &[call("run", json!({ "id": "a", "ms": 1_000 }))]);
    let client = start(&mut rig.sepulkit(&["prompt", &session, &text]));
    wait_until("the command", || rig.ledger().contains_key("a"));
    let sent = Command::new("kill")
        .args(["-INT", &client.id().to_string()])
        .status();
    assert!(sent.unwrap().success());
    let done = end(client);
    assert_eq!(done.code, 130);
    assert!(done.err.contains("it goes on"), "{done:?}");
    fine(&rig, &["wait", &session]);
    assert_eq!(rig.ledger()["a"], (1, 1));

    // Also before there's a prompt.
    let mut client = start(
        rig.sepulkit(&["prompt", &session, "-"])
            .stdin(Stdio::piped()),
    );
    let _input = client.stdin.take();
    thread::sleep(std::time::Duration::from_secs(1));
    let sent = Command::new("kill")
        .args(["-INT", &client.id().to_string()])
        .status();
    assert!(sent.unwrap().success());
    assert_eq!(end(client).code, 130);
}
