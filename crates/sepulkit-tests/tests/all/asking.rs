//! A single question to a model, and files that go with one or with a prompt.

use std::fs;

use sepulkit_link::{
    AGENT_MARK, SESSION_MARK,
    extension::{self, UsageExtra},
};
use sepulkit_tests::script::{Step, call, prompt, say};
use serde_json::json;
use uuid::Uuid;

use crate::{
    cli::{Done, end, fine, json, sepulkit, start},
    rig::{Follower, Rig, wait_until},
};

/// Silence, for half a second.
pub fn wav() -> Vec<u8> {
    let mut wav =
        b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data"
            .to_vec();
    wav.extend(8_000u32.to_le_bytes());
    wav.resize(wav.len() + 8_000, 0);
    wav
}

/// Puts a file into the project, and returns its path.
fn file(rig: &Rig, name: &str, content: &[u8]) -> String {
    let path = rig.project().join(name);
    fs::write(&path, content).unwrap();
    path.to_str().unwrap().to_owned()
}

#[test]
fn a_question_gets_an_answer_and_leaves_no_session() {
    let rig = Rig::with_host();
    let sound = file(&rig, "cheer_3.wav", &wav());
    let notes = file(&rig, "notes.txt", b"Rain");
    let sound = format!("1={sound}");
    let ask = |arguments: &[&str]| sepulkit(&rig, &[&["ask"], arguments].concat());
    // Without a script, the model repeats all that it gets. The name of the file would give something away.
    let heard = "Deterministic echo: 1:\n<audio/wav>\nAttached: notes.txt:\nRain\nWhich one?\n";
    let small = json!({ "id": "scripted-small" });
    for arguments in [
        &["--attach", &sound, "--attach", &notes, "Which", "one?"][..],
        &[
            "--attach",
            &sound,
            "--attach",
            &notes,
            "-m",
            "large",
            "Which one?",
        ],
    ] {
        let done = ask(arguments);
        let note = "Scripted large, 0.02 credits\n";
        assert_eq!((done.code, &*done.out, &*done.err), (0, heard, note));
    }
    let answer = json(&rig, &["ask", "--model", "small", "Why?"]);
    assert_eq!(answer["text"], "Deterministic echo: Why?");
    assert_eq!(answer["model"], small);
    assert_eq!(answer["cost"]["amount"], 0.02);
    assert_eq!(answer["usage"]["inputTokens"], 1_000);

    // Somebody could take whatever it prints for an answer.
    let refuses = Step {
        refuses: true,
        ..say("Not me.")
    };
    let asked = rig.requests().len();
    for (arguments, problem) in [
        (
            &["-m", "small", "--attach", &sound, "Why?"][..],
            "scripted-small can't hear recordings. These can: scripted-large.",
        ),
        (
            &["--attach", "none.wav", "Why?"],
            "There's no file \"none.wav\".",
        ),
        (
            &["--attach", "6fa1b2c3d4e5", "Why?"],
            "\"6fa1b2c3d4e5\" is gone.",
        ),
        (&[" "], "What's the question?"),
        (
            &[&prompt("Why?", &[refuses])],
            "Scripted large declined to answer: Not me.",
        ),
        (
            &[&prompt("Why?", &[say("")])],
            "Scripted large said nothing.",
        ),
    ] {
        let failed = ask(arguments);
        assert_eq!((failed.code, &*failed.out), (1, ""), "{failed:?}");
        assert!(failed.err.contains(problem), "{failed:?}");
    }
    // Only the last two are about what a model says.
    assert_eq!(rig.requests().len(), asked + 2);
    assert_eq!(json(&rig, &["list"]), json!([]));
}

/// What an agent does costs what it costs, in whatever way it does that.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_belongs_to_the_agent_that_asks() {
    const EACH: u64 = 20_000_000;
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let small = json!({ "id": "scripted-small" });
    client.use_model(&talk.chat, small).await.unwrap();
    let ask = || -> Done {
        let mut ask = rig.sepulkit(&["ask", "Why?"]);
        end(start(
            ask.env(AGENT_MARK, "1").env(SESSION_MARK, talk.name()),
        ))
    };
    let total = |it: &Follower| it.extra(&talk).cost.map(|cost| cost.nanos);

    rig.hold("look");
    let id = Uuid::now_v7().to_string();
    let steps = [call("run", json!({ "id": "look" })), say("A bell.")];
    let text = prompt("What's that?", &steps);
    client.prompt(&talk, &id, &text).await.unwrap();
    rig.command("look").await;
    let done = ask();
    // The model of the session answers.
    assert_eq!(done.out, "Deterministic echo: Why?\n");
    assert_eq!(done.err, "Scripted small, 0.02 credits\n");
    rig.release("look");
    let turn = client.end_of(&talk, &id).await;
    let usage: UsageExtra = extension::from_meta(turn.usage.unwrap().meta.as_ref()).unwrap();
    assert_eq!(usage.cost.nanos, 3 * EACH);

    // Something that the agent has left behind asks later.
    ask();
    let is_there = |it: &Follower| (total(it) == Some(4 * EACH)).then_some(());
    client.until("the cost of both questions", is_there).await;
    assert_eq!(client.chat(&talk).turns.len(), 1);
    rig.kill_host();
    rig.start_host();
    let mut late = rig.client().await;
    late.open(&talk, None).await;
    assert_eq!(total(&late), Some(4 * EACH));
}

/// Nobody would know that it has been asked twice, and has cost twice as much.
#[test]
fn a_question_is_never_asked_again_by_itself() {
    let rig = Rig::with_host();
    let slow = Step {
        held: Some("answer".into()),
        ..say("No.")
    };
    rig.hold("answer");
    let asked = start(&mut rig.sepulkit(&["ask", &prompt("Is it?", &[slow])]));
    wait_until("the question", || rig.requests().len() == 1);
    rig.kill_host();
    rig.release("answer");
    let done = end(asked);
    assert_eq!((done.code, &*done.out), (1, ""), "{done:?}");
    assert!(done.err.contains("so there's no answer"), "{done:?}");
    fine(&rig, &["ask", "Why?"]);
    assert_eq!(rig.requests().len(), 2);
}

#[test]
fn files_go_along_with_a_prompt() {
    let rig = Rig::with_host();
    let sound = file(&rig, "cheer.wav", &wav());
    let notes = file(&rig, "notes.txt", b"Rain");
    let new = [
        "new", "--id", "first", "--attach", &sound, "--attach", &notes, "Listen",
    ];
    let heard = "Deterministic echo: Listen\n\n[Attached: cheer.wav, notes.txt]\n<audio/wav>\nAttached: notes.txt:\nRain";
    assert_eq!(fine(&rig, &new).trim_end(), heard);
    let message = json(&rig, &["show", "first"])["turns"][0]["message"].take();
    let sound = &message["attachments"][0];
    assert_eq!(sound["contentType"], "audio/wav");

    // It's there already, and the start of its ID is enough.
    let id = sound["uri"].as_str().unwrap().rsplit('/').next().unwrap();
    let again = [
        "prompt",
        "first",
        "--attach",
        &format!("again={}", &id[..12]),
        "And?",
    ];
    let heard = "Deterministic echo: And?\n\n[Attached: again]\n<audio/wav>";
    assert_eq!(fine(&rig, &again).trim_end(), heard);

    // If one of them isn't there, nothing has happened yet.
    let failed = sepulkit(&rig, &["new", "--attach", "none.wav", "Listen"]);
    assert_eq!((failed.code, &*failed.out), (1, ""), "{failed:?}");
    assert_eq!(json(&rig, &["list"]).as_array().unwrap().len(), 1);
}
