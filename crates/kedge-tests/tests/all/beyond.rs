//! What Kedge has beyond AHP, long histories, and things that go wrong.

use std::{
    fs,
    time::{Duration, Instant},
};

use ahp_types::state::{ToolCallState, Turn, TurnState};
use kedge_link::extension::{self, SignIn};
use kedge_tests::script::{Failure, Step, call, calls, prompt, say};
use serde_json::{Value, json};

use crate::{
    raw::Raw,
    rig::{Rig, Talk, calls as calls_of, is_complete, text},
};

const ABOUT: &str = extension::HOST;

#[tokio::test(flavor = "multi_thread")]
async fn the_model_can_change_at_any_time() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let use_model = |channel: &str, model: Value| json!({ "channel": channel, "model": model });
    let high = json!({ "id": "scripted-large", "config": { "thinkingLevel": "high" } });

    // In the middle of a turn. It counts from the next question to the model on.
    let script = [
        call("run", json!({ "id": "q", "ask": true })),
        call("run", json!({ "id": "r" })),
        say("done"),
    ];
    client
        .prompt(&talk, "a", &prompt("First", &script))
        .await
        .unwrap();
    let question = client.question(&talk).await;
    let params = use_model(&talk.chat, json!({ "id": "scripted-small" }));
    client
        .client
        .request::<Value>(extension::USE_MODEL, params)
        .await
        .unwrap();
    client.answer(&talk, &question, true, None).await.unwrap();
    client.end_of(&talk, "a").await;

    // With a prompt, the way AHP does it.
    let message = json!({
        "text": prompt("Second", &[say("2")]),
        "origin": { "kind": "user" },
        "model": high,
    });
    let action = json!({
        "type": "chat/turnStarted",
        "turnId": "b",
        "startedAt": "2026-01-01T00:00:00.000Z",
        "message": message,
    });
    let action = serde_json::from_value(action).unwrap();
    client.client.dispatch(&talk.chat, &action).await.unwrap();
    client.end_of(&talk, "b").await;

    let asked: Vec<_> = rig
        .requests()
        .into_iter()
        .map(|it| (it.title, it.model, it.effort))
        .collect();
    let row = |title: &str, model: &str, effort: Option<&str>| {
        (
            title.to_owned(),
            model.to_owned(),
            effort.map(str::to_owned),
        )
    };
    let expected = [
        row("First", "scripted-large", None),
        row("First", "scripted-small", None),
        row("First", "scripted-small", None),
        row("Second", "scripted-large", Some("high")),
    ];
    assert_eq!(asked, expected);

    // New sessions start with the last choice.
    let next = client.new_session(&rig).await;
    let model = client.session(&next).meta.as_ref().unwrap()["kedge"]["model"].clone();
    assert_eq!(model, high);
    for wrong in [
        json!({ "id": "gone" }),
        json!({ "id": "scripted-small", "config": { "thinkingLevel": "high" } }),
    ] {
        let refused = client
            .client
            .request::<Value>(extension::USE_MODEL, use_model(&next.chat, wrong));
        assert_eq!(refused.await.unwrap_err().code(), Some(-32602));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_signs_in_through_the_host() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let sign_in = |it: &crate::rig::Follower| Some(it.mirror.host.as_ref()?.sign_in.clone());
    client
        .until("the state", |it| {
            (sign_in(it)? == SignIn::SignedOut { problem: None }).then_some(())
        })
        .await;
    let channel = json!({ "channel": ABOUT });
    client
        .client
        .request::<Value>(extension::SIGN_IN, &channel)
        .await
        .unwrap();
    let code = client
        .until("the code", |it| match sign_in(it)? {
            SignIn::Waiting { address, code } => Some((address, code)),
            _ => None,
        })
        .await;
    assert_eq!(
        code,
        ("https://example.com/device".into(), "ABCD-1234".into())
    );
    let account = Some("octocat".to_owned());
    client
        .until("the account", |it| {
            (sign_in(it)?
                == SignIn::SignedIn {
                    account: account.clone(),
                    through: None,
                })
            .then_some(())
        })
        .await;

    // The server throws us out, and the user is told where they look.
    let talk = client.new_session(&rig).await;
    let step = Step {
        error: Some(Failure::SignInNeeded),
        ..Step::default()
    };
    let turn = client.ask(&talk, &prompt("Hi", &[step])).await;
    assert_eq!(turn.state, TurnState::Error);
    let problem = |it: &crate::rig::Follower| match sign_in(it)? {
        SignIn::SignedOut { problem } => problem,
        _ => None,
    };
    assert_eq!(client.until("the problem", problem).await, "Sign in first.");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_works_without_questions_in_trusted_folders() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let write = |name: &str| {
        prompt(
            name,
            &[
                call("write", json!({ "path": name, "content": "x" })),
                say("ok"),
            ],
        )
    };
    client.prompt(&talk, "a", &write("a.txt")).await.unwrap();
    let question = client.question(&talk).await;
    client.answer(&talk, &question, false, None).await.unwrap();
    client.end_of(&talk, "a").await;
    assert!(!rig.project().join("a.txt").exists());

    let trust = |trusted: bool| {
        let folder = rig.project().to_string_lossy().into_owned();
        json!({ "channel": ABOUT, "folder": folder, "trusted": trusted })
    };
    client
        .client
        .request::<Value>(extension::TRUST_FOLDER, trust(true))
        .await
        .unwrap();
    let is_trusted = |it: &crate::rig::Follower, talk: &Talk| {
        it.session(talk).meta.as_ref().unwrap()["kedge"]["trusted"] == true
    };
    client
        .until("the session to know", |it| {
            is_trusted(it, &talk).then_some(())
        })
        .await;
    client.ask(&talk, &write("b.txt")).await;
    assert!(rig.project().join("b.txt").exists());

    // The host remembers it, and the user can take it back.
    rig.kill_host();
    rig.start_host();
    let mut late = rig.client().await;
    late.open(&talk, None).await;
    assert!(is_trusted(&late, &talk));
    late.client
        .request::<Value>(extension::TRUST_FOLDER, trust(false))
        .await
        .unwrap();
    late.until("the session to know", |it| {
        (!is_trusted(it, &talk)).then_some(())
    })
    .await;
    late.prompt(&talk, "c", &write("c.txt")).await.unwrap();
    late.question(&talk).await;

    let missing = json!({ "channel": ABOUT, "folder": "nowhere", "trusted": true });
    let refused = late
        .client
        .request::<Value>(extension::TRUST_FOLDER, missing)
        .await;
    assert_eq!(refused.unwrap_err().code(), Some(-32602));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_chat_comes_in_pages() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    // Each page has at most 20 turns or 1 MB, whatever comes first.
    let mut last = String::new();
    for number in 0..50 {
        // The first ones have half a megabyte each.
        let (count, bytes) = if number < 5 { (150, 1_900) } else { (1, 10) };
        let prints = (0..count).map(|_| ("print", json!({ "bytes": bytes })));
        last = format!("t{number}");
        let script = prompt(&last, &[calls(prints), say(&last)]);
        client.prompt(&talk, &last, &script).await.unwrap();
    }
    client.end_of(&talk, &last).await;

    let mut late = rig.client().await;
    late.open(&talk, Some(5)).await;
    assert_eq!(late.chat(&talk).turns.len(), 5);
    let mut pages = Vec::new();
    while let Some(cursor) = late.chat(&talk).turns_next_cursor.clone() {
        let before = late.chat(&talk).turns.len();
        // Another way to ask for the same.
        let params = match pages.len() {
            1 => json!({ "channel": talk.chat }),
            _ => json!({ "channel": talk.chat, "cursor": cursor }),
        };
        late.client
            .request::<Value>("fetchTurns", params)
            .await
            .unwrap();
        let more = |it: &crate::rig::Follower| {
            let count = it.chat(&talk).turns.len();
            (count > before).then_some(count - before)
        };
        pages.push(late.until("more turns", more).await);
    }
    // Three of the large turns are more than a page of 1 MB.
    assert_eq!(pages, [20, 20, 3, 2]);
    assert_eq!(
        json!(late.chat(&talk).turns),
        json!(client.chat(&talk).turns)
    );
    let all: Vec<_> = late
        .chat(&talk)
        .turns
        .iter()
        .map(|it| it.id.clone())
        .collect();
    assert_eq!(
        all,
        (0..50)
            .map(|number| format!("t{number}"))
            .collect::<Vec<_>>()
    );

    // Those who don't say how much they want get everything.
    let mut greedy = rig.client().await;
    greedy.open(&talk, None).await;
    assert_eq!(greedy.chat(&talk).turns.len(), 50);
    assert_eq!(greedy.chat(&talk).turns_next_cursor, None);
    let wrong = json!({ "channel": talk.chat, "cursor": "nonsense" });
    let refused = greedy.client.request::<Value>("fetchTurns", wrong).await;
    assert_eq!(refused.unwrap_err().code(), Some(-32602));
}

#[tokio::test(flavor = "multi_thread")]
async fn large_content_is_only_sent_to_who_wants_it() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let huge = 3_000_000;
    let long_input = "i".repeat(50_000);
    let script = [calls([
        ("print", json!({ "bytes": huge, "why": long_input })),
        ("print", json!({ "bytes": 100 })),
    ])];
    let turn = client.ask(&talk, &prompt("Print", &script)).await;

    let size = serde_json::to_vec(&turn.response_parts).unwrap().len();
    assert!(size < 10_000, "the turn has {size} bytes");
    let calls: Vec<Value> = calls_of(&turn.response_parts)
        .map(|call| json!(call))
        .collect();
    assert_eq!(calls[1]["content"][0]["text"], "0123456789".repeat(10));
    let read = |uri: &Value, more: Value| {
        let mut params = json!({ "channel": "ahp-root://", "uri": uri });
        params
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        client.client.request::<Value>("resourceRead", params)
    };
    let output = &calls[0]["content"][0]["uri"];
    let all = read(output, json!({})).await.unwrap();
    assert_eq!(all["data"].as_str().unwrap().len(), huge);
    assert_eq!(
        (&all["encoding"], &all["size"]),
        (&json!("utf-8"), &Value::Null)
    );
    let part = read(
        output,
        json!({ "position": 5, "length": 10, "encoding": "base64" }),
    )
    .await;
    let part = part.unwrap();
    assert_eq!(
        (&part["data"], &part["size"]),
        (&json!("NTY3ODkwMTIzNA=="), &json!(huge))
    );
    let input = read(&calls[0]["toolInput"]["uri"], json!({}))
        .await
        .unwrap();
    assert!(input["data"].as_str().unwrap().contains(&long_input));
    let details = read(&calls[0]["_meta"]["kedge"]["details"]["uri"], json!({}))
        .await
        .unwrap();
    let details: Value = serde_json::from_str(details["data"].as_str().unwrap()).unwrap();
    assert_eq!(details["lines"].as_str().unwrap().len(), huge / 2);

    let secret = rig
        .place
        .folder
        .join("host.json")
        .to_string_lossy()
        .replace('\\', "/");
    let refused = read(&json!(format!("file:///{secret}")), json!({})).await;
    assert_eq!(
        refused.unwrap_err().code(),
        Some(-32009),
        "it isn't a file server"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_command_shows_what_it_prints() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let script = [
        call("run", json!({ "id": "chatty", "ms": 1_500, "lines": 50 })),
        say("done"),
    ];
    client
        .prompt(&talk, "a", &prompt("Run", &script))
        .await
        .unwrap();

    let running = |it: &crate::rig::Follower| {
        let turn = it.chat(&talk).active_turn.as_ref()?;
        let call = calls_of(&turn.response_parts).next()?;
        let ToolCallState::Running(call) = call else {
            return None;
        };
        let output = json!(call.content.as_ref()?);
        let output = output[0]["text"].as_str()?.to_owned();
        let started = call.meta.as_ref()?["kedge"]["startedAt"]
            .as_str()?
            .to_owned();
        output
            .contains("line 5 of chatty")
            .then_some((output, started))
    };
    let (output, _) = client.until("some output", running).await;
    assert!(!output.contains("line 49"));
    let turn = client.end_of(&talk, "a").await;
    let call = json!(calls_of(&turn.response_parts).next().unwrap());
    let output = call["content"][0]["text"].as_str().unwrap();
    assert!(output.contains("line 49 of chatty") && output.contains("chatty is done"));
    let changes = client.events.iter().filter(|event| {
        let event = format!("{event:?}");
        event.contains("ChatToolCallContentChanged")
    });
    let changes = changes.count() as u64;
    let time = call["_meta"]["kedge"]["duration"].as_u64().unwrap();
    assert!(
        (3..=time / 100 + 1).contains(&changes),
        "{changes} updates in {time} ms"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn crashes_of_tools_and_models_hurt_nobody_else() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let script = [
        call("crash", json!({ "when": "check" })),
        call("crash", json!({ "when": "run" })),
        say("Still here."),
    ];
    let turn = client.ask(&talk, &prompt("Crash", &script)).await;
    assert_eq!(text(&turn), "Still here.");
    let calls: Vec<Value> = calls_of(&turn.response_parts)
        .map(|call| json!(call))
        .collect();
    for call in &calls {
        assert_eq!(call["success"], false);
        assert!(call["content"].to_string().contains("crashed"), "{call}");
    }
    let crash = Step {
        crash: true,
        ..Step::default()
    };
    let turn = client.ask(&talk, &prompt("Crash again", &[crash])).await;
    assert_eq!(turn.state, TurnState::Error);
    let turn = client
        .ask(&talk, &prompt("Go on", &[say("Of course.")]))
        .await;
    assert_eq!(text(&turn), "Of course.");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_host_answers_while_tools_block_every_thread() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    // More than there are threads, in several sessions.
    let threads = std::thread::available_parallelism().unwrap().get();
    for _ in 0..threads.div_ceil(8) + 1 {
        let busy = client.new_session(&rig).await;
        let blocks = (0..8).map(|_| ("block", json!({ "ms": 6_000 })));
        client
            .prompt(&busy, "a", &prompt("Block", &[calls(blocks)]))
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(500)).await;

    let mut slowest = Duration::ZERO;
    for _ in 0..20 {
        let start = Instant::now();
        let ping = json!({ "channel": "ahp-root://" });
        client.client.request::<Value>("ping", ping).await.unwrap();
        slowest = slowest.max(start.elapsed());
    }
    // Much less than the tools need. A busy computer makes everything a bit slow.
    assert!(slowest < Duration::from_secs(3), "a ping took {slowest:?}");
    // Prompts are still saved. The agent answers when a thread is free.
    client
        .prompt(&talk, "b", &prompt("Hi", &[say("hi")]))
        .await
        .unwrap();
    assert!(is_complete(&client.end_of(&talk, "b").await));
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_lost_while_the_disk_refuses_to_save() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    client.ask(&talk, &prompt("First", &[say("1")])).await;

    // Somebody else has the file, for example a backup.
    let name = talk.session.strip_prefix("ahp-session:/").unwrap();
    let file = rig.place.folder.join(format!("sessions/{name}.db"));
    assert!(file.exists());
    let file = rusqlite::Connection::open(file).unwrap();
    file.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let text = prompt("Second", &[say("2")]);
    let refused = client.prompt(&talk, "b", &text).await.unwrap_err();
    assert_eq!(refused.code(), Some(-32603), "{refused}");
    assert_eq!(
        rig.requests().len(),
        1,
        "the model isn't asked before the prompt is safe"
    );
    file.execute_batch("ROLLBACK").unwrap();

    // The host tries again by itself. If the client does too, that changes nothing.
    client.prompt(&talk, "b", &text).await.unwrap();
    let turn = client.end_of(&talk, "b").await;
    assert_eq!(crate::rig::text(&turn), "2");
    assert_eq!(rig.requests().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_was_away_for_too_long_gets_a_new_start() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let mut raw = Raw::connect(&rig).await;
    let hello = raw.hello(&[&talk.chat]).await;
    let seen = hello["serverSeq"].as_u64().unwrap();
    let instance = &hello["_meta"]["kedge"]["instance"];
    client.ask(&talk, &prompt("One", &[say("1")])).await;

    let mut back = Raw::connect(&rig).await;
    back.name.clone_from(&raw.name);
    let replay = back.come_back(seen, &[&talk.chat]).await;
    assert_eq!(replay["type"], "replay");
    assert_eq!(&replay["_meta"]["kedge"]["instance"], instance);
    let actions = replay["actions"].as_array().unwrap();
    let live: Vec<Value> = {
        let mut live = Vec::new();
        for _ in actions {
            live.push(
                raw.until("an action", |it| it["method"] == "action").await["params"].clone(),
            );
        }
        live
    };
    assert_eq!(
        actions, &live,
        "what's replayed is exactly what others got live"
    );

    // A number from another host's life means nothing here.
    for strange in [0, seen - 1_000_000, seen + 1_000_000] {
        let mut lost = Raw::connect(&rig).await;
        let fresh = lost
            .come_back(strange, &[&talk.chat, "ahp-session:/gone"])
            .await;
        assert_eq!(fresh["type"], "snapshot");
        let snapshots = fresh["snapshots"].as_array().unwrap();
        assert_eq!(
            snapshots.len(),
            1,
            "a session that doesn't exist is left out"
        );
        assert_eq!(snapshots[0]["state"]["turns"].as_array().unwrap().len(), 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_session_doesnt_hurt_the_others() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let good = client.new_session(&rig).await;
    let bad = client.new_session(&rig).await;
    client.ask(&good, &prompt("Good", &[say("1")])).await;
    client.ask(&bad, &prompt("Bad", &[say("1")])).await;
    rig.kill_host();
    let name = bad.session.strip_prefix("ahp-session:/").unwrap();
    let file = rig.place.folder.join(format!("sessions/{name}.db"));
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{suffix}", file.display()));
    }
    fs::write(&file, "This isn't a database at all. ".repeat(500)).unwrap();
    rig.start_host();

    let mut late = rig.client().await;
    late.open(&good, None).await;
    let refused = late.client.subscribe(&bad.chat, None).await.unwrap_err();
    assert_eq!(refused.code(), Some(-32603));
    let list = late.list().await;
    let listed = list.iter().find(|it| it.resource == bad.session).unwrap();
    assert!(listed.meta.as_ref().unwrap()["kedge"]["damaged"].is_string());
    let turns: Vec<Turn> = late.chat(&good).turns.clone();
    assert_eq!(turns.len(), 1);
    // The user can only throw it away.
    let params = json!({ "channel": bad.session });
    late.client
        .request::<Value>("disposeSession", params)
        .await
        .unwrap();
    assert_eq!(late.list().await.len(), 1);
}
