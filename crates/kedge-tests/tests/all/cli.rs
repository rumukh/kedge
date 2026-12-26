//! The command line, used the way people and scripts use it.

use std::{
    io::Write,
    process::{Child, Command, Stdio},
};

use kedge_tests::script::{self, Failure, Step, call, prompt, say};
use serde_json::{Value, json};

use crate::rig::{Rig, wait_until};

/// What a run of `kedge` has left behind.
#[derive(Debug)]
struct Done {
    code: i32,
    out: String,
    err: String,
}

fn start(command: &mut Command) -> Child {
    let command = command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command.spawn().unwrap()
}

fn end(child: Child) -> Done {
    let output = child.wait_with_output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    Done {
        code: output.status.code().unwrap_or(-1),
        out: text(&output.stdout).replace("\r\n", "\n"),
        err: text(&output.stderr).replace("\r\n", "\n"),
    }
}

fn kedge(rig: &Rig, arguments: &[&str]) -> Done {
    end(start(&mut rig.kedge(arguments)))
}

/// For everything that has to work.
fn fine(rig: &Rig, arguments: &[&str]) -> String {
    let done = kedge(rig, arguments);
    assert_eq!(done.code, 0, "{arguments:?}: {done:?}");
    done.out
}

fn json(rig: &Rig, arguments: &[&str]) -> Value {
    let out = fine(rig, &[arguments, &["--json"]].concat());
    serde_json::from_str(&out).unwrap()
}

/// Writes these lines into the standard input.
fn start_talk(rig: &Rig, arguments: &[&str], lines: &[&str]) -> Child {
    let mut child = start(rig.kedge(arguments).stdin(Stdio::piped()));
    let mut input = child.stdin.take().unwrap();
    for line in lines {
        input.write_all(format!("{line}\n").as_bytes()).unwrap();
    }
    child
}

fn talk(rig: &Rig, arguments: &[&str], lines: &[&str]) -> Done {
    end(start_talk(rig, arguments, lines))
}

/// Sends these prompts one after another.
fn chat(rig: &Rig, session: &str, prompts: impl Iterator<Item = String>) {
    let lines: Vec<String> = prompts.collect();
    let lines: Vec<&str> = lines.iter().flat_map(|line| [line, "/wait"]).collect();
    let done = talk(rig, &["open", session], &lines);
    assert_eq!(done.code, 0, "{done:?}");
}

fn new_session(rig: &Rig) -> String {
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
        .map(|_| start(&mut rig.kedge(&["status", "--json"])))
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
    let stopped = kedge(&rig, &["stop-host"]);
    assert_eq!((stopped.code, &*stopped.err), (0, ""));
    assert_eq!(rig.kill_started_hosts(), 0);
    assert_eq!(kedge(&rig, &["stop-host"]).err, "No host is running.\n");
}

#[test]
fn a_host_that_cant_start_says_why() {
    let rig = Rig::new();
    let missing = end(start(
        rig.kedge(&["list"]).env("KEDGE_HOST", "no-such-host"),
    ));
    assert_eq!(missing.code, 1);
    assert!(missing.err.contains("no-such-host"), "{missing:?}");

    let mut command = rig.kedge(&["list"]);
    // Not a name that a pipe or a socket can have.
    let broken = if cfg!(windows) {
        "pipe"
    } else {
        "/no/such/folder"
    };
    let broken = end(start(command.env("KEDGE_PIPE", broken)));
    assert_eq!(broken.code, 1);
    assert!(broken.err.starts_with("kedge: "), "{broken:?}");
}

#[test]
fn the_first_session_waits_for_the_models() {
    let rig = Rig::new();
    let mut first = rig.kedge(&["new", "Hello"]);
    let done = end(start(first.env(script::DELAY, "1500")));
    assert_eq!(done.code, 0, "{done:?}");
    assert_eq!(done.out, "Deterministic echo: Hello\n\n");
    assert!(done.err.starts_with("Making up some models.\n"), "{done:?}");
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
    let done = kedge(&rig, &["prompt", &session, &text]);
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
    let other = kedge(&rig, &["prompt", "my-task", "--id", "my-task", "Other"]);
    assert_eq!(other.code, 1);
    assert!(other.err.contains("already started"), "{other:?}");

    assert_eq!(rig.ledger()["once"], (1, 1));
    assert_eq!(json(&rig, &["list"]).as_array().unwrap().len(), 1);
}

#[test]
fn questions_are_answered_from_anywhere() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let file = rig.project().join("a.txt");

    let done = kedge(
        &rig,
        &["prompt", &session, &prompt("Write", &[writes("a.txt")])],
    );
    assert_eq!(done.code, 3);
    assert_eq!(
        done.err,
        "? Write a.txt\n  {\"content\":\"new\",\"path\":\"a.txt\"}\n  \
         Needs your approval. You don't trust this folder yet.\n\
         Answer with `kedge approve` or `kedge deny`.\n"
    );
    // The question is still there for the next client.
    let question = json!({
        "call": question(&rig, &session)["call"],
        "title": "Write a.txt",
        "input": "{\"content\":\"new\",\"path\":\"a.txt\"}",
        "reason": "You don't trust this folder yet.",
    });
    assert_eq!(self::question(&rig, &session), question);
    let denied = fine(&rig, &["deny", &session, "Not", "this", "one"]);
    assert_eq!(denied, "Refused: Write a.txt\n");
    fine(&rig, &["wait", &session]);
    let shown = fine(&rig, &["show", &session]);
    assert!(shown.contains("- Write a.txt wasn't allowed."), "{shown}");
    assert!(!file.exists());
    assert_eq!(
        kedge(&rig, &["approve", &session]).code,
        1,
        "nothing to approve"
    );

    let text = prompt("Write again", &[writes("a.txt")]);
    assert_eq!(kedge(&rig, &["prompt", &session, &text]).code, 3);
    assert_eq!(
        fine(&rig, &["approve", &session]),
        "Approved: Write a.txt\n"
    );
    let waited = kedge(&rig, &["wait", &session, "--json"]);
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
    fine(&rig, &["trust"]);
    fine(
        &rig,
        &["prompt", &session, &prompt("c", &[writes("c.txt")])],
    );
    fine(&rig, &["untrust"]);
    let last = kedge(
        &rig,
        &["prompt", &session, &prompt("d", &[writes("d.txt")])],
    );
    assert_eq!(last.code, 3);
    let exists = |name| rig.project().join(name).exists();
    assert_eq!(["b.txt", "c.txt", "d.txt"].map(exists), [true, true, false]);
}

fn question(rig: &Rig, session: &str) -> Value {
    let waited = kedge(rig, &["wait", session, "--json"]);
    assert_eq!(waited.code, 3, "{waited:?}");
    let mut waited: Value = serde_json::from_str(&waited.out).unwrap();
    waited["question"].take()
}

#[test]
fn exit_codes_say_how_it_ended() {
    let rig = Rig::new();
    let session = new_session(&rig);

    // Stopped, and what waited still waits.
    let first = start(&mut rig.kedge(&["prompt", &session, &prompt("Long", &[long("long")])]));
    wait_until("the command", || rig.ledger().contains_key("long"));
    let next = start(&mut rig.kedge(&["prompt", &session, "--id", "next", "Next"]));
    let queue = || fine(&rig, &["queue", &session]);
    wait_until("the queue", || queue() == "1. Next\n");
    fine(&rig, &["stop", &session]);
    let first = end(first);
    assert_eq!(first.code, 5, "{first:?}");
    assert!(
        first.err.ends_with("- Run long was ended.\nStopped.\n"),
        "{first:?}"
    );
    assert_eq!(end(next).code, 6);
    assert_eq!(rig.ledger()["long"], (1, 0));
    assert_eq!(fine(&rig, &["queue", &session, "start", "next"]), "");
    let waited = fine(&rig, &["wait", &session, "next"]);
    assert!(waited.contains("Deterministic echo: Next") || waited.is_empty());
    assert_eq!(kedge(&rig, &["stop", &session]).code, 1, "nothing to stop");

    // Failed, and it goes on.
    let failing = Step {
        fail: 1,
        error: Some(Failure::Rejected("Too long.".into())),
        ..say("Now it works.")
    };
    let failed = kedge(
        &rig,
        &["prompt", &session, &prompt("Fail once", &[failing])],
    );
    assert_eq!(failed.code, 4, "{failed:?}");
    assert_eq!(failed.err, "The turn has failed: Too long.\n");
    assert_eq!(fine(&rig, &["resume", &session]), "Now it works.\n\n");
    assert_eq!(
        kedge(&rig, &["resume", &session]).code,
        1,
        "nothing to resume"
    );

    let wrong = kedge(&rig, &["prompt", &session]);
    assert_eq!(wrong.code, 2);
    let unknown = kedge(&rig, &["wait", "nothing-like-this"]);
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
    for name in ["One", "Two", "Three"] {
        send(&[name]);
    }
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
    let unclear = kedge(&rig, &["show", "p"]);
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
        format!("Print something\n\n{}\n", "0123456789".repeat(3))
    );
    let shown = json(&rig, &["show", &session]);
    let call = &shown["turns"][0]["responseParts"][0]["toolCall"]["toolCallId"];
    let first = fine(&rig, &["output", &session, call.as_str().unwrap()]);
    assert_eq!(
        first,
        format!("Print something\n\n{}\n", "0123456789".repeat(30_000))
    );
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

    let wrong = kedge(&rig, &["model", "small:high"]);
    assert_eq!(wrong.code, 1);
    assert!(wrong.err.contains("no thinking levels"), "{wrong:?}");
    assert_eq!(
        kedge(&rig, &["model", "scripted"]).code,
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

#[test]
fn a_token_is_only_plain_text_if_the_user_agrees() {
    let rig = Rig::new();
    // The host keeps the variables of the client that has started it.
    let mut first = rig.kedge(&["sign-in"]);
    let done = end(start(first.env(kedge_tests::NO_KEYRING, "1")));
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
    let mut first = rig.kedge(&["list"]);
    let done = end(start(first.env(kedge_tests::OTHER_SIGN_IN, "1")));
    assert_eq!(done.code, 0, "{done:?}");
    let status = || fine(&rig, &["status"]);
    let other = "You're signed in as hubot through the GitHub CLI.\n";
    wait_until("the account", || status().contains(other));
    // Kedge can have its own all the same, and goes back to the other one afterwards.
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
    let client = start(&mut rig.kedge(&["prompt", &session, &prompt("Work", &steps)]));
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
    let client = start_talk(&rig, &["open", &session], &lines);
    let queue = || fine(&rig, &["queue", &session]);
    wait_until("the queue", || queue() == "1. Faster (steers)\n2. Later\n");
    rig.release("x");
    let done = end(client);
    assert_eq!(done.code, 0, "{done:?}");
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
        "The agent gets this at its next step.",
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

/// A person who presses Ctrl+C doesn't end the work.
#[cfg(unix)]
#[test]
fn an_impatient_user_can_leave() {
    let rig = Rig::new();
    let session = new_session(&rig);
    let text = prompt("Long", &[call("run", json!({ "id": "a", "ms": 1_000 }))]);
    let client = start(&mut rig.kedge(&["prompt", &session, &text]));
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
}
