//! Connections that break, hosts that restart, and several clients at once.

use std::time::Duration;

use ahp_types::{actions::StateAction, state::TurnState};
use sepulkit_link::client::{Event, Options, Patience};
use sepulkit_tests::script::{Step, call, prompt, say};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::sleep,
};

use crate::{
    cli,
    pair::free_port,
    rig::{
        Follower, Proxy, Rig, Talk, calls, chat_with_old_notes, end_of, eventually, in_time,
        is_complete, text, turn_started,
    },
};

const LONG: &str = "The quick brown fox jumps over the lazy dog, again and again and again.";

fn slowly() -> Step {
    Step {
        pieces: 35,
        pause: 20,
        ..say(LONG)
    }
}

async fn some_text(client: &mut Follower, talk: &Talk, more_than: usize) {
    client
        .until("some text", |it| {
            let turn = it.mirror.chats.get(&talk.chat)?.active_turn.as_ref()?;
            let part = json!(turn.response_parts.last()?);
            (part["content"].as_str()?.len() > more_than).then_some(())
        })
        .await;
}

/// What the client shows has to be exactly what a new one gets.
async fn assert_up_to_date(rig: &Rig, client: &mut Follower, talk: &Talk) {
    let mut fresh = rig.client().await;
    fresh.open(talk, None).await;
    let new = fresh.chat(talk).clone();
    client
        .until("the same chat as in a new client", |it| {
            let seen = it.chat(talk);
            (json!(seen) == json!(chat_with_old_notes(&new, seen))).then_some(())
        })
        .await;
    let expected = json!(fresh.session(talk));
    client
        .until("the same session as in a new client", |it| {
            let mut session = json!(it.session(talk));
            // AHP has no action that says a session has stopped working. The chats say it.
            session["status"] = expected["status"].clone();
            (session == expected).then_some(())
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_clients_work_on_the_same_session() {
    let rig = Rig::with_host();
    let mut one = rig.client().await;
    let mut two = rig.client().await;
    let talk = one.new_session(&rig).await;
    two.open(&talk, Some(5)).await;

    one.prompt(&talk, "a", &prompt("From one", &[slowly()]))
        .await
        .unwrap();
    some_text(&mut two, &talk, 10).await;
    // Somebody comes in the middle of the reply.
    let mut three = rig.client().await;
    three.open(&talk, None).await;
    two.prompt(&talk, "b", &prompt("From two", &[say("2")]))
        .await
        .unwrap();

    for client in [&mut one, &mut two, &mut three] {
        let turns = [
            client.end_of(&talk, "a").await,
            client.end_of(&talk, "b").await,
        ];
        assert_eq!(turns.each_ref().map(text), [LONG, "2"]);
        assert_up_to_date(&rig, client, &talk).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_picks_up_in_the_middle_of_a_reply() {
    let rig = Rig::with_host();
    let proxy = Proxy::new(&rig).await;
    let mut client = Follower::connect(proxy.options()).await;
    let talk = client.new_session(&rig).await;
    client
        .prompt(&talk, "a", &prompt("Talk", &[slowly()]))
        .await
        .unwrap();
    some_text(&mut client, &talk, 10).await;

    let states = |it: &Follower| {
        let states = it
            .events
            .iter()
            .filter(|event| matches!(event, Event::State(_)));
        states.count()
    };
    let before = states(&client);
    for _ in 0..3 {
        proxy.cut();
        let lost = client.events.len();
        client
            .until("the connection", |it| {
                let mut new = it.events[lost..].iter();
                new.any(|event| {
                    matches!(
                        event,
                        Event::Connected {
                            restarted: false,
                            ..
                        }
                    )
                })
                .then_some(())
            })
            .await;
    }

    let turn = client.end_of(&talk, "a").await;
    assert_eq!(text(&turn), LONG);
    assert_eq!(states(&client), before, "it only got what it had missed");
    assert_up_to_date(&rig, &mut client, &talk).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_sent_while_the_connection_is_down_arrives_once() {
    let rig = Rig::with_host();
    let proxy = Proxy::new(&rig).await;
    let mut client = Follower::connect(proxy.options()).await;
    let talk = client.new_session(&rig).await;

    let mut sent = Vec::new();
    for number in 0..20 {
        let id = format!("p{number}");
        let action = turn_started(&id, &prompt(&id, &[say(&id)]));
        let (sender, chat) = (client.client.clone(), talk.chat.clone());
        sent.push(tokio::spawn(async move {
            sender.dispatch(&chat, &action).await
        }));
        if number % 4 == 0 {
            proxy.cut();
        }
    }
    for answer in sent {
        answer.await.unwrap().unwrap();
    }
    // They may arrive in any order.
    client
        .until("the end of all", |it| {
            (it.chat(&talk).turns.len() == 20).then_some(())
        })
        .await;
    let mut turns: Vec<_> = client.chat(&talk).turns.iter().map(text).collect();
    turns.sort_by_key(|text| text[1..].parse::<u32>().unwrap());
    let expected: Vec<_> = (0..20).map(|number| format!("p{number}")).collect();
    assert_eq!(turns, expected);
}

/// When a prompt gets its turn, that's two messages. If the host dies before both are out, a client
/// thinks that nothing is going on until it has found the next host, and that may take a while.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_draws_a_conclusion_from_half_the_truth() {
    for held_back in ["chat/pendingMessageRemoved", "chat/turnStarted"] {
        let rig = Rig::with_host();
        let mut client = rig.client().await;
        let talk = client.new_session(&rig).await;
        rig.hold("first");
        let first = prompt("First", &[call("run", json!({ "id": "first", "ms": 0 }))]);
        client.prompt(&talk, "first", &first).await.unwrap();
        rig.command("first").await;

        let proxy = Proxy::holding(&rig, held_back).await;
        let mut next = rig.sepulkit(&["prompt", talk.name(), "--id", "next", "Next"]);
        let next = cli::start(next.env("SEPULKIT_PIPE", &proxy.place.pipe));
        let is_sent = || async {
            let log = rig.log_of(next.id());
            let sent = log.split_once("dispatchAction")?;
            sent.1.contains("answered").then_some(())
        };
        eventually("the prompt in the queue", is_sent).await;
        rig.release("first");
        in_time("the turn", proxy.caught()).await;
        proxy.close();
        tokio::time::sleep(Duration::from_millis(1_000)).await;
        // The next connection gets it at once.
        proxy.release();
        proxy.open();

        let next = tokio::task::spawn_blocking(|| cli::end(next));
        let next = next.await.unwrap();
        assert_eq!(next.code, 0, "without {held_back}: {next:?}");
        assert_eq!(next.out, "Deterministic echo: Next\n\n");
    }
}

/// The host has sent them, but then the connection breaks. The next one brings them along, and the
/// same request a second time doesn't fit any more.
#[tokio::test(flavor = "multi_thread")]
async fn older_turns_count_however_they_arrive() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    client.prompt(&talk, "first", "One").await.unwrap();
    client.end_of(&talk, "first").await;
    client.ask(&talk, "Two").await;

    let proxy = Proxy::holding(&rig, "chat/turnsLoaded").await;
    let mut again = rig.sepulkit(&["prompt", talk.name(), "--id", "first", "One"]);
    let again = cli::start(again.env("SEPULKIT_PIPE", &proxy.place.pipe));
    in_time("older turns", proxy.caught()).await;
    proxy.close();
    tokio::time::sleep(Duration::from_millis(100)).await;
    proxy.release();
    proxy.open();
    let again = tokio::task::spawn_blocking(|| cli::end(again));
    let again = again.await.unwrap();
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!(again.out, "Deterministic echo: One\n\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_doesnt_wait_for_ever_for_a_host_that_hangs() {
    let rig = Rig::with_host();
    let proxy = Proxy::new(&rig).await;
    let mut client = Follower::connect(Options {
        patience: Patience {
            silence: Duration::from_secs(1),
            answer: Duration::from_secs(1),
        },
        ..proxy.options()
    })
    .await;
    let talk = client.new_session(&rig).await;
    // A host that only has nothing to say is asked now and then, and that's all.
    tokio::time::sleep(Duration::from_secs(5)).await;
    client.ask(&talk, "Hello").await;
    let is_lost = |event: &Event| matches!(event, Event::Lost { .. });
    assert!(!client.events.iter().any(is_lost));

    proxy.freeze();
    client.prompt(&talk, "b", "Are you there?").await.unwrap();
    let turn = client.end_of(&talk, "b").await;
    assert_eq!(text(&turn), "Deterministic echo: Are you there?");
    assert!(client.events.iter().any(is_lost));
    assert_eq!(rig.requests().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_killed_host_goes_on_where_it_was() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let script = [
        call("run", json!({ "id": "before" })),
        slowly(),
        call("run", json!({ "id": "never" })),
    ];
    // The second step has no call, so the third is never reached.
    client
        .prompt(&talk, "a", &prompt("Work", &script))
        .await
        .unwrap();
    client
        .prompt(&talk, "b", &prompt("Later", &[say("later")]))
        .await
        .unwrap();
    some_text(&mut client, &talk, 10).await;
    rig.kill_host();
    client
        .until("the bad news", |it| {
            matches!(it.events.last()?, Event::NoHost(_)).then_some(())
        })
        .await;
    rig.start_host();

    let restarted = |event: &Event| {
        matches!(
            event,
            Event::Connected {
                restarted: true,
                ..
            }
        )
    };
    client
        .until("the new host", |it| {
            it.events.iter().any(restarted).then_some(())
        })
        .await;
    let turn = client.end_of(&talk, "a").await;
    assert!(is_complete(&turn));
    assert_eq!(
        text(&turn),
        LONG,
        "the reply was written again from the start"
    );
    assert_eq!(text(&client.end_of(&talk, "b").await), "later");
    assert_eq!(rig.ledger()["before"], (1, 1));
    assert_up_to_date(&rig, &mut client, &talk).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_that_was_lost_never_runs_again() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let script = [
        call("run", json!({ "id": "lost", "ms": 500 })),
        say("I'll look what it did."),
    ];
    client
        .prompt(&talk, "a", &prompt("Work", &script))
        .await
        .unwrap();
    rig.command("lost").await;
    rig.kill_host();
    rig.start_host();

    let turn = client.end_of(&talk, "a").await;
    assert!(is_complete(&turn));
    let call = json!(calls(&turn.response_parts).next().unwrap());
    assert_eq!(call["_meta"]["sepulkit"]["end"], "unknown");
    let told = call["content"][0]["text"].as_str().unwrap();
    assert!(told.starts_with("Outcome unknown"), "{told}");
    assert_eq!(rig.ledger()["lost"].0, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_question_survives_a_restart() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let script = [
        call("run", json!({ "id": "asked", "ask": true })),
        say("done"),
    ];
    client
        .prompt(&talk, "a", &prompt("Ask me", &script))
        .await
        .unwrap();
    let question = client.question(&talk).await;
    rig.kill_host();
    rig.start_host();
    let restarted = |event: &Event| {
        matches!(
            event,
            Event::Connected {
                restarted: true,
                ..
            }
        )
    };
    client
        .until("the new host", |it| {
            it.events.iter().any(restarted).then_some(())
        })
        .await;

    assert_eq!(client.question(&talk).await, question);
    client.answer(&talk, &question, true, None).await.unwrap();
    assert!(is_complete(&client.end_of(&talk, "a").await));
    assert_eq!(rig.ledger()["asked"], (1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_can_end_the_host() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let script = [
        call("run", json!({ "id": "long", "ms": 60_000 })),
        say("I had to stop."),
    ];
    client
        .prompt(&talk, "a", &prompt("Work", &script))
        .await
        .unwrap();
    rig.command("long").await;

    let params = json!({ "channel": "x-sepulkit-host://" });
    client
        .client
        .request::<Value>("x-sepulkit/stopHost", params)
        .await
        .unwrap();
    assert_eq!(rig.wait_for_end(), Some(0));
    assert_eq!(rig.ledger()["long"], (1, 0), "the command was ended");
    rig.start_host();
    let turn = client.end_of(&talk, "a").await;
    assert_eq!(
        (turn.state, text(&turn)),
        (TurnState::Complete, "I had to stop.".into())
    );
    let call = json!(calls(&turn.response_parts).next().unwrap());
    assert_eq!(call["_meta"]["sepulkit"]["end"], "cancelled");
}

/// VS Code, for example. It comes over TCP, like another device, and there the last answer can get
/// lost: when something arrives after the end of the host, and the client hasn't read it yet.
#[tokio::test(flavor = "multi_thread")]
async fn clients_of_the_websocket_get_the_last_answer() {
    let (rig, port) = (Rig::new(), free_port());
    rig.set(&json!({ "websocket_port": port }));
    rig.start_host();
    let connect = || async { TcpStream::connect(("127.0.0.1", port)).await.ok() };
    let mut stream = eventually("the WebSocket", connect).await;
    let key = std::fs::read_to_string(rig.place.folder.join("websocket-key")).unwrap();
    let number = format!("{}==", "A".repeat(22));
    let knock = format!(
        "GET /?key={key} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: Upgrade\r\n\
         Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {number}\r\n\r\n"
    );
    let ask = |id: &str, method: &str, params: Value| {
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        // This kind of length is for longer ones, and a mask of zeros changes nothing.
        let text = format!("{:<200}", message.to_string());
        let length = u16::try_from(text.len()).unwrap().to_be_bytes();
        [&[0x81, 0x80 | 126], &length[..], &[0; 4], text.as_bytes()].concat()
    };
    let has = |bytes: &[u8], id: &str| {
        String::from_utf8_lossy(bytes).contains(&format!(r#""id":"{id}""#))
    };
    let mut heard = Vec::new();
    stream.write_all(knock.as_bytes()).await.unwrap();
    // Before that, nobody may say anything.
    while !heard.ends_with(b"\r\n\r\n") {
        let more = in_time("the way in", stream.read_buf(&mut heard)).await;
        assert_ne!(more.unwrap(), 0, "{}", String::from_utf8_lossy(&heard));
    }
    let hello = json!({
        "channel": "ahp-root://",
        "protocolVersions": ["1.1.0"],
        "clientId": "a test",
    });
    let hello = ask("first", "initialize", hello);
    stream.write_all(&hello).await.unwrap();
    while !has(&heard, "first") {
        let more = in_time("the first answer", stream.read_buf(&mut heard)).await;
        assert_ne!(more.unwrap(), 0, "{}", String::from_utf8_lossy(&heard));
    }

    let stop = json!({ "channel": "x-sepulkit-host://" });
    let stop = ask("last", "x-sepulkit/stopHost", stop);
    stream.write_all(&stop).await.unwrap();
    // This computer is busy.
    sleep(Duration::from_millis(200)).await;
    let ping = ask("ping", "ping", json!({ "channel": "ahp-root://" }));
    let _ = stream.write_all(&ping).await;
    sleep(Duration::from_millis(200)).await;
    heard.clear();
    let _ = in_time("the end", stream.read_to_end(&mut heard)).await;
    assert!(has(&heard, "last"), "{}", String::from_utf8_lossy(&heard));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_one_host_uses_a_folder() {
    let rig = Rig::with_host();
    let _client = rig.client().await;
    let mut second = std::process::Command::new(crate::rig::HOST);
    second
        .env("SEPULKIT_FOLDER", &rig.place.folder)
        .env("SEPULKIT_PIPE", &rig.place.pipe);
    crate::rig::hide_window(&mut second);
    let mut second = second.spawn().unwrap();
    let end = tokio::task::spawn_blocking(move || end_of(&mut second));
    assert_eq!(
        end.await.unwrap().code(),
        Some(sepulkit_link::client::IN_USE)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn plain_ahp_clients_learn_why_an_action_was_refused() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let mut other = rig.client().await;
    other.open(&talk, None).await;

    let mut plain = crate::raw::Raw::connect(&rig).await;
    plain.hello(&[&talk.chat]).await;
    let dispatch = |number: u32, action: &StateAction| json!({ "channel": talk.chat, "clientSeq": number, "action": action });
    let turn = turn_started("a", &prompt("Hi", &[say("hi")]));
    plain.notify("dispatchAction", dispatch(1, &turn)).await;
    let echo = plain
        .until("the echo", |it| it["params"]["origin"]["clientSeq"] == 1)
        .await;
    assert_eq!(echo["params"]["action"]["type"], "chat/turnStarted");
    client.end_of(&talk, "a").await;

    // The same again, and something that Sepulkit can't do.
    plain.notify("dispatchAction", dispatch(2, &turn)).await;
    let refused = plain
        .until("the refusal", |it| it["params"]["origin"]["clientSeq"] == 2)
        .await;
    assert_eq!(
        refused["params"]["rejectionReason"],
        "This was already done."
    );
    let truncate = serde_json::from_value(json!({ "type": "chat/truncated" })).unwrap();
    plain.notify("dispatchAction", dispatch(3, &truncate)).await;
    let refused = plain
        .until("the refusal", |it| it["params"]["origin"]["clientSeq"] == 3)
        .await;
    assert!(refused["params"]["rejectionReason"].is_string());

    // Nobody else hears about that.
    client.ask(&talk, &prompt("Another", &[say("one")])).await;
    other
        .until("the next turn", |it| it.chat(&talk).turns.get(1).cloned())
        .await;
    let is_refusal = |event: &Event| match event {
        Event::Changed(change) => change.rejection_reason.is_some(),
        _ => false,
    };
    assert!(!other.events.iter().any(is_refusal));
}

#[tokio::test(flavor = "multi_thread")]
async fn plain_ahp_clients_get_one_answer_for_each_action() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let mut plain = crate::raw::Raw::connect(&rig).await;
    plain.hello(&[&talk.chat]).await;
    rig.hold("held");
    let work = prompt("Work", &[call("run", json!({ "id": "held" }))]);
    let wait = |id: &str| {
        let message = crate::rig::message(&prompt(id, &[say(id)]));
        json!({ "type": "chat/pendingMessageSet", "kind": "queued", "id": id, "message": message })
    };
    let stop = json!({ "type": "chat/turnCancelled", "turnId": "a", "duration": 0 });
    let actions = [
        json!(turn_started("a", &work)),
        wait("b"),
        wait("c"),
        // That's the order that they already have.
        json!({ "type": "chat/queuedMessagesReordered", "order": ["b", "c"] }),
        stop.clone(),
        stop,
    ];
    for (number, action) in actions.iter().enumerate() {
        if number == 4 {
            rig.command("held").await;
        }
        let params = json!({ "channel": talk.chat, "clientSeq": number, "action": action });
        plain.notify("dispatchAction", params).await;
    }

    client.end_of(&talk, "a").await;
    // The session does one after the other, so everything else is answered before this.
    let last = json!({ "type": "chat/pendingMessageRemoved", "kind": "queued", "id": "c" });
    let params = json!({ "channel": talk.chat, "clientSeq": 6, "action": last });
    plain.notify("dispatchAction", params).await;
    let is_last = |it: &Value| it["params"]["origin"]["clientSeq"] == 6;
    plain.until("the last answer", is_last).await;
    let answers = plain.missed.iter().filter_map(|message| {
        let params = &message["params"];
        let number = params["origin"]["clientSeq"].as_u64()?;
        let action = params["action"]["type"].as_str()?.to_owned();
        Some((number, action, params["rejectionReason"].is_string()))
    });
    let mut answers: Vec<_> = answers.collect();
    answers.sort();
    let expected = [
        (0, "chat/turnStarted", false),
        (1, "chat/pendingMessageSet", false),
        (2, "chat/pendingMessageSet", false),
        (3, "chat/queuedMessagesReordered", false),
        // The turn only ends when the command has stopped.
        (4, "chat/turnCancelled", false),
        (5, "chat/turnCancelled", true),
    ];
    let expected = expected.map(|(number, action, refused)| (number, action.to_owned(), refused));
    assert_eq!(answers, expected);
}

/// Somebody comes back again and again, and has to go each time. The log says why and how often, but
/// it doesn't get full of it.
#[tokio::test(flavor = "multi_thread")]
async fn the_log_says_why_the_host_ends_connections() {
    let rig = Rig::with_host();
    let hello = json!({
        "channel": "ahp-root://",
        "protocolVersions": ["0.1.0"],
        "clientId": "from long ago",
    });
    for _ in 0..6 {
        let mut old = crate::raw::Raw::connect(&rig).await;
        let answer = old.request("initialize", hello.clone()).await;
        assert!(answer["error"].is_object(), "{answer}");
        assert_eq!(old.next().await, None);
    }
    let counts = || {
        let log = rig.log();
        let is_it = |line: &&str| line.contains("because it speaks another version of AHP");
        let counts = log.lines().filter(is_it);
        let counts = counts.map(|line| line.split_once("times=").unwrap().1.to_owned());
        counts.collect::<Vec<_>>()
    };
    let has_four = async || counts().contains(&"4".into()).then_some(());
    eventually("the reason", has_four).await;
    assert_eq!(counts(), ["1", "2", "4"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_leaves_and_comes_back_at_once_misses_nothing() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    client
        .prompt(&talk, "a", &prompt("Talk", &[slowly()]))
        .await
        .unwrap();
    while client.chat(&talk).turns.is_empty() {
        client.client.unsubscribe(&talk.chat);
        client.open(&talk, Some(5)).await;
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
    assert_eq!(text(&client.end_of(&talk, "a").await), LONG);
    assert_up_to_date(&rig, &mut client, &talk).await;
}
