//! Everything a user does with sessions, through the real protocol and a real host.

use std::{fs, path::Path, time::Duration};

use ahp_types::{
    actions::{
        ChatPendingMessageRemovedAction, ChatQueuedMessagesReorderedAction,
        SessionIsArchivedChangedAction, SessionIsReadChangedAction, StateAction,
    },
    state::{
        PendingMessageKind, ResponsePart, SessionStatus, ToolCallCancellationReason, ToolCallState,
        Turn, TurnState,
    },
};
use base64::{Engine, prelude::BASE64_STANDARD};
use sepulkit_core::model::THIS_SESSION;
use sepulkit_link::{
    client::{Event, Failure},
    extension::{self, Cost, ImageExtra, ImageInText, SessionExtra, UsageExtra, UseOfKeeping},
};
use sepulkit_tests::{
    KEEP_CONTENT, LINGER, REAL_TOOLS,
    script::{SHORT_CACHE, Step, call, calls, prompt, say},
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    cli,
    copilot::drawn,
    rig::{Follower, Rig, Talk, calls as calls_of, eventually, is_complete, text, turn_started},
};

pub async fn trust(client: &Follower, rig: &Rig) {
    let trust = json!({ "channel": extension::HOST, "folder": rig.project(), "trusted": true });
    let trusted = client
        .client
        .request::<Value>(extension::TRUST_FOLDER, trust);
    trusted.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_arrives_piece_by_piece() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let script = Step {
        think: "Let me see.".into(),
        say: "Hello, world".into(),
        pieces: 4,
        pause: 10,
        ..Step::default()
    };
    let turn = client.ask(&talk, &prompt("Say hello", &[script])).await;

    assert!(is_complete(&turn));
    assert_eq!(text(&turn), "Hello, world");
    let deltas = client.events.iter().filter(|event| match event {
        Event::Changed(change) => matches!(change.action, StateAction::ChatDelta(_)),
        _ => false,
    });
    assert_eq!(
        deltas.count(),
        3,
        "the first piece comes with the part itself"
    );
    let usage = turn.usage.unwrap();
    assert_eq!(
        (usage.input_tokens, usage.output_tokens),
        (Some(1_000), Some(10))
    );

    client
        .until("the title", |it| {
            let session = it.session(&talk);
            (session.title == "Say hello" && session.chats[0].status == 1).then_some(())
        })
        .await;
    let list = client.list().await;
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].title.as_str(), list[0].status), ("Say hello", 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_says_how_full_it_is_and_what_it_has_cost() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let extra = |it: &Follower| {
        let meta = it.session(&talk).meta.as_ref();
        extension::from_meta::<SessionExtra>(meta).unwrap()
    };
    let cost = |it: &Follower| extra(it).cost.map(|cost| cost.nanos);
    let before = extra(&client).context.unwrap();
    assert!(before.used > 0 && before.used < before.limit);
    assert_eq!(cost(&client), None);

    let turn = client.ask(&talk, &prompt("One", &[say("1")])).await;
    let usage: UsageExtra = extension::from_meta(turn.usage.unwrap().meta.as_ref()).unwrap();
    let nanos = usage.cost.nanos;
    client
        .until("the cost", |it| (cost(it) == Some(nanos)).then_some(()))
        .await;
    // The server has counted now, and says so with every reply.
    let used = |it: &Follower| extra(it).context.unwrap().used;
    let after = used(&client);
    client
        .ask(
            &talk,
            &prompt("Two", &[call("run", json!({ "id": "a" })), say("2")]),
        )
        .await;
    client
        .until("the cost of all replies", |it| {
            (cost(it) == Some(3 * nanos)).then_some(())
        })
        .await;
    assert!(used(&client) >= after);

    rig.kill_host();
    rig.start_host();
    let mut late = rig.client().await;
    late.open(&talk, None).await;
    assert_eq!(cost(&late), Some(3 * nanos));
    assert_eq!(used(&late), used(&client));
}

/// It costs something if the server then has to read everything again, although it wouldn't have to
/// otherwise.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_says_what_another_level_costs() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let large = |level: &str| {
        let config = json!({ "thinkingLevel": level, "contextTier": "long_context" });
        json!({ "id": "scripted-large", "config": config })
    };
    let of_each_token = |it: &Follower| {
        let extra = it.extra(&talk);
        Some(extra.cost_of_new_level?.nanos / extra.context?.used)
    };
    client.use_model(&talk.chat, large("low")).await.unwrap();
    assert_eq!(of_each_token(&client), None);
    for (tokens, price) in [(60_000, 1_000), (120_000, 2_000)] {
        let step = Step {
            tokens,
            ..say("Yes.")
        };
        client.ask(&talk, &prompt("Is it?", &[step])).await;
        let is_it = |it: &Follower| (of_each_token(it)? == price).then_some(());
        client.until("the price", is_it).await;
    }
    for (model, price) in [
        (large("high"), None),
        (large("low"), Some(2_000)),
        (json!({ "id": "scripted-small" }), None),
    ] {
        client.use_model(&talk.chat, model).await.unwrap();
        let is_it = |it: &Follower| (of_each_token(it) == price).then_some(());
        client.until("the price after a choice", is_it).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_conversation_stays_in_the_cache_while_nobody_asks() {
    let rig = Rig::new();
    rig.set(&json!({ "keep_cache": true }));
    fs::write(rig.place.folder.join(SHORT_CACHE), "").unwrap();
    rig.start_host_with(&[(LINGER, "100")]);
    let mut client = rig.client().await;
    let long = |title: &str, tokens| {
        let step = Step {
            tokens,
            ..say("Yes.")
        };
        prompt(title, &[step])
    };

    // Nobody comes back to the first one that soon, and the second one is small.
    let old = client.new_session(&rig).await;
    let archived = SessionIsArchivedChangedAction { is_archived: true };
    let archived = StateAction::SessionIsArchivedChanged(archived);
    let archived = client.client.dispatch(&old.session, &archived);
    archived.await.unwrap();
    let small = client.new_session(&rig).await;
    for _ in 0..2 {
        client.ask(&old, &long("Old", 60_000)).await;
        client.ask(&small, &long("Small", 40_000)).await;
    }

    let talk = client.new_session(&rig).await;
    client.ask(&talk, &long("Long", 60_000)).await;
    let before = client.events.len();
    let spent = |it: &Follower| {
        let extra = it.extra(&talk);
        Some((extra.cost?.nanos, extra.cost_of_keeping?.nanos))
    };
    client
        .until("what it costs", |it| {
            (spent(it)? == (100_000_000, 80_000_000)).then_some(())
        })
        .await;
    assert_eq!(refreshed(&rig), ["Long"; 4]);
    assert_eq!(client.extra(&talk).use_of_keeping, None, "nobody knows yet");
    let is_in_chat = |event: &&Event| match event {
        Event::Changed(change) => change.channel == talk.chat,
        _ => false,
    };
    let more = client.events[before..].iter().find(is_in_chat);
    assert!(more.is_none(), "nobody has said anything: {more:?}");
    // After the last time, the session has nothing more to do. On a busy computer, it was also closed
    // before the client had opened it.
    let closed_before = times_closed(&rig, &talk);
    drop(client);
    let is_closed = async || (times_closed(&rig, &talk) > closed_before).then_some(());
    eventually("the end of the session", is_closed).await;

    // The user doesn't want that.
    rig.kill_host();
    rig.set(&json!({ "keep_cache": false }));
    rig.start_host();
    let mut client = rig.client().await;
    client.open(&talk, None).await;
    for _ in 0..2 {
        client.ask(&talk, &long("Later", 60_000)).await;
    }
    assert_eq!(refreshed(&rig), ["Long"; 4]);
    assert_eq!(spent(&client).unwrap().1, 80_000_000);
    // They've come back so soon that its server would still have known it.
    let expected = UseOfKeeping {
        in_vain: 1,
        cost_in_vain: Some(Cost::credits(80_000_000)),
        ..UseOfKeeping::default()
    };
    let is_it = |it: &Follower| (it.extra(&talk).use_of_keeping? == expected).then_some(());
    client.until("what has come of it", is_it).await;
}

/// Sessions are closed when nobody looks at them any more. But then nobody would be there to keep
/// the conversation in the cache.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_conversation_keeps_its_session_open() {
    let rig = Rig::new();
    rig.set(&json!({ "keep_cache": true }));
    rig.start_host_with(&[(LINGER, "100")]);
    let mut client = rig.client().await;
    let (long, small) = (
        client.new_session(&rig).await,
        client.new_session(&rig).await,
    );
    let step = Step {
        tokens: 60_000,
        ..say("Yes.")
    };
    client.ask(&long, &prompt("Long", &[step])).await;
    client.ask(&small, &prompt("Small", &[say("Yes.")])).await;
    // On a busy computer, that also happens before the client has opened a new one.
    let long_before = times_closed(&rig, &long);
    drop(client);
    the_small_one_comes_and_goes(&rig, &small).await;
    assert_eq!(times_closed(&rig, &long), long_before);

    // In the archive, nobody keeps it, until the user wants it back.
    for is_archived in [true, false] {
        let archived = SessionIsArchivedChangedAction { is_archived };
        let archived = StateAction::SessionIsArchivedChanged(archived);
        let client = rig.client().await;
        let archived = client.client.dispatch(&long.session, &archived);
        archived.await.unwrap();
        drop(client);
        if is_archived {
            let is_closed = async || (times_closed(&rig, &long) == long_before + 1).then_some(());
            eventually("the end of the long one", is_closed).await;
        } else {
            the_small_one_comes_and_goes(&rig, &small).await;
            assert_eq!(times_closed(&rig, &long), long_before + 1);
        }
    }
}

/// So much time has passed that any session is closed that nobody needs.
async fn the_small_one_comes_and_goes(rig: &Rig, small: &Talk) {
    for _ in 0..2 {
        let before = times_closed(rig, small);
        rig.client().await.open(small, None).await;
        let is_closed = async || (times_closed(rig, small) > before).then_some(());
        eventually("the end of the small one", is_closed).await;
    }
}

/// What the requests were about that only kept a conversation in the cache.
pub fn refreshed(rig: &Rig) -> Vec<String> {
    let requests = rig.requests().into_iter();
    let refreshed = requests.filter(|it| it.most == Some(1));
    refreshed.map(|it| it.title).collect()
}

/// How often this session was closed because nobody needed it any more.
fn times_closed(rig: &Rig, talk: &Talk) -> usize {
    let (log, id) = (rig.log(), talk.session.strip_prefix("ahp-session:/"));
    let ends = log.lines().filter(|line| line.contains("closed a session"));
    ends.filter(|line| line.contains(id.unwrap())).count()
}

/// A script that waits for the end of a turn may ask for the list right after it.
#[tokio::test(flavor = "multi_thread")]
async fn the_list_is_never_behind_what_a_client_has_heard() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    for turn in 1..=100 {
        client.ask(&talk, &prompt("Again", &[say("Done")])).await;
        assert_eq!(client.list().await[0].status, 1, "after {turn} turns");
    }
}

/// Whoever looks at a session may say so a moment late, when its next turn is already running.
#[tokio::test(flavor = "multi_thread")]
async fn the_end_of_a_turn_is_news_again() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let is_read =
        |it: &Follower| SessionStatus(it.session(&talk).status).contains(SessionStatus::IsRead);
    let script = [call("run", json!({ "id": "a", "ask": true })), say("done")];
    let slow = prompt("Slow", &script);
    client.prompt(&talk, "slow", &slow).await.unwrap();
    let question = client.question(&talk).await;
    let seen = StateAction::SessionIsReadChanged(SessionIsReadChangedAction { is_read: true });
    client.client.dispatch(&talk.session, &seen).await.unwrap();
    client
        .until("the mark", |it| is_read(it).then_some(()))
        .await;

    client.answer(&talk, &question, true, None).await.unwrap();
    client.end_of(&talk, "slow").await;
    assert!(!is_read(&client));
    client.client.dispatch(&talk.session, &seen).await.unwrap();
    client
        .until("the mark at the end", |it| is_read(it).then_some(()))
        .await;
}

/// The user has looked at it while it was at work, so its end is news again. At the very moment when a client hears of
/// the end, the host dies: in the conversation, or a bit later in the list.
#[tokio::test(flavor = "multi_thread")]
async fn an_end_stays_news_if_the_host_dies_right_after_it() {
    let rig = Rig::with_host();
    let talk = rig.client().await.new_session(&rig).await;
    for round in 0..8 {
        let mut client = rig.client().await;
        client.open(&talk, None).await;
        let (turn, command) = (format!("turn-{round}"), format!("command-{round}"));
        let script = [
            call("run", json!({ "id": command, "ask": true })),
            say("done"),
        ];
        let slow = prompt("Slow", &script);
        client.prompt(&talk, &turn, &slow).await.unwrap();
        let question = client.question(&talk).await;
        let seen = StateAction::SessionIsReadChanged(SessionIsReadChangedAction { is_read: true });
        client.client.dispatch(&talk.session, &seen).await.unwrap();
        let before = client.events.len();
        client.answer(&talk, &question, true, None).await.unwrap();
        let is_end = |event: &Event| match event {
            Event::Changed(change) if round % 2 == 0 => {
                matches!(change.action, StateAction::ChatTurnComplete(_))
            }
            Event::SessionChanged { session, changes } if *session == talk.session => {
                let status = changes.status.map(SessionStatus);
                round % 2 == 1 && status.is_some_and(|it| !it.contains(SessionStatus::InProgress))
            }
            _ => false,
        };
        let end = |it: &Follower| it.events[before..].iter().any(is_end).then_some(());
        client.until("the end", end).await;
        rig.kill_host();

        rig.start_host();
        let list = rig.client().await.list().await;
        assert_eq!(list[0].status, SessionStatus::Idle.0, "round {round}");
    }
}

/// The user wants to come back to it, and counts on finding it there. The host dies right after it has said yes.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_marked_as_new_stays_new() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    client.ask(&talk, &prompt("Hi", &[say("Hi.")])).await;
    for is_read in [true, false] {
        let mark = StateAction::SessionIsReadChanged(SessionIsReadChangedAction { is_read });
        client.client.dispatch(&talk.session, &mark).await.unwrap();
    }
    rig.kill_host();
    rig.start_host();
    let list = rig.client().await.list().await;
    assert!(!SessionStatus(list[0].status).contains(SessionStatus::IsRead));
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_are_listed_opened_and_deleted() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let mut other = rig.client().await;
    let first = client.new_session(&rig).await;
    let second = client.new_session(&rig).await;
    client.ask(&first, &prompt("One", &[say("1")])).await;
    client.ask(&second, &prompt("Two", &[say("2")])).await;
    client.ask(&first, &prompt("Three", &[say("3")])).await;

    let titles = |list: &[ahp_types::state::SessionSummary]| {
        list.iter().map(|it| it.title.clone()).collect::<Vec<_>>()
    };
    assert_eq!(
        titles(&other.list().await),
        ["One", "Two"],
        "the latest first"
    );
    let page = json!({ "channel": "ahp-root://", "limit": 1 });
    let page: Value = client.client.request("listSessions", page).await.unwrap();
    let cursor = page["nextCursor"].as_str().unwrap();
    let next = json!({ "channel": "ahp-root://", "limit": 1, "cursor": cursor });
    let next: Value = client.client.request("listSessions", next).await.unwrap();
    assert_eq!(page["items"][0]["title"], "One");
    assert_eq!(
        (&next["items"][0]["title"], &next["nextCursor"]),
        (&json!("Two"), &Value::Null)
    );

    let params = json!({ "channel": first.session });
    client
        .client
        .request::<Value>("disposeSession", params.clone())
        .await
        .unwrap();
    let removed =
        |event: &Event| matches!(event, Event::SessionRemoved(uri) if *uri == first.session);
    other
        .until("the end of the session", |it| {
            it.events.iter().any(removed).then_some(())
        })
        .await;
    let again = client
        .client
        .request::<Value>("disposeSession", params)
        .await;
    assert_eq!(again.unwrap_err().code(), Some(-32001));

    // Everything is still there after a restart, and the deleted session isn't.
    rig.kill_host();
    rig.start_host();
    let mut late = rig.client().await;
    assert_eq!(titles(&late.list().await), ["Two"]);
    late.open(&second, None).await;
    assert_eq!(text(&late.chat(&second).turns[0]), "2");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_goes_with_the_last_session_that_has_it() {
    let rig = Rig::new();
    rig.start_host_with(&[(KEEP_CONTENT, "3000")]);
    let mut client = rig.client().await;
    let first = client.new_session(&rig).await;
    let second = client.new_session(&rig).await;
    let picture = |name: &str| {
        let content = [b"\x89PNG\r\n\x1A\n", name.as_bytes()].concat();
        json!({
            "type": "embeddedResource",
            "label": name,
            "contentType": "image/png",
            "data": BASE64_STANDARD.encode(content),
        })
    };
    let both = json!([picture("own"), picture("shared")]);
    let shown = show(&mut client, &first, both).await.unwrap();
    show(&mut client, &second, json!([picture("shared")]))
        .await
        .unwrap();
    let pictures = || {
        let folders = fs::read_dir(rig.place.folder.join("blobs")).unwrap();
        let files = folders.filter_map(|folder| fs::read_dir(folder.unwrap().path()).ok());
        files.flatten().count()
    };
    assert_eq!(pictures(), 2);

    let params = json!({ "channel": first.session });
    let deleted = client.client.request::<Value>("disposeSession", params);
    deleted.await.unwrap();
    let is_gone = async || (pictures() == 1).then_some(());
    eventually("the end of its own picture", is_gone).await;

    let shown = json!(shown.message.attachments);
    let params = json!({ "channel": "ahp-root://", "uri": shown[1]["uri"] });
    let read = client.client.request::<Value>("resourceRead", params);
    read.await.unwrap();
    // Somebody has copied the prompt before, and sends it again now.
    let refused = show(&mut client, &second, json!([shown[0]])).await;
    let problem = refused.unwrap_err().to_string();
    assert!(problem.contains("\"own\" is gone"), "{problem}");
}

/// They're in the middle of it, where it names them. It doesn't matter what becomes of the files.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_shows_the_images_that_it_names() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let file = rig.project().join("my cat.png");
    let content = drawn(40, 30);
    fs::write(&file, &content).unwrap();
    let start = "Here it is:\n\n![A cat](my%20cat.png)\n\n";
    let end = "Not these: `![](my%20cat.png)`, ![A dog](dog.png), \
               ![From the web](https://example.com/cat.png)";
    let answer = Step {
        pieces: 9,
        ..say(&format!("{start}{end}"))
    };
    let turn = client.ask(&talk, &prompt("Draw a cat", &[answer])).await;

    let images = turn.response_parts.iter().map(|part| match part {
        ResponsePart::Markdown(text) => Err(text.content.as_str()),
        ResponsePart::ContentRef(image) => Ok(ImageInText::from_uri(&image.uri).unwrap()),
        part => panic!("{part:?}"),
    });
    let images: Vec<_> = images.collect();
    let [Err(before), Ok(cat), Err(after), Ok(dog)] = &images[..] else {
        panic!("{images:?}");
    };
    assert_eq!((*before, *after), (start, end));
    let size = ImageExtra {
        width: 40,
        height: 30,
    };
    assert_eq!((&*cat.address, cat.size), ("my%20cat.png", Some(size)));
    assert_eq!((&*dog.address, dog.size), ("dog.png", None));

    // The next one who looks reads it from the disk.
    fs::remove_file(&file).unwrap();
    rig.kill_host();
    rig.start_host();
    let mut late = rig.client().await;
    late.open(&talk, None).await;
    let saved = &late.chat(&talk).turns[0].response_parts;
    assert_eq!(json!(saved), json!(turn.response_parts));
    let read = |uri: String| {
        let params = json!({ "channel": talk.chat, "uri": uri, "encoding": "base64" });
        late.client.request::<Value>("resourceRead", params)
    };
    for uri in [cat.uri(), cat.content.clone()] {
        let read = read(uri).await.unwrap();
        assert_eq!(read["contentType"], "image/png");
        let data = BASE64_STANDARD.decode(read["data"].as_str().unwrap());
        assert_eq!(data.unwrap(), content);
    }
    let problem = read(dog.uri()).await.unwrap_err().to_string();
    let expected = "Sepulkit didn't find this image.";
    assert_eq!(problem, expected);

    // A terminal says which ones there are, and saves them.
    let hash = cat.content.rsplit('/').next().unwrap();
    let (session, id) = (talk.name(), &hash[..8]);
    let shown = cli::fine(&rig, &["show", session]);
    let expected = format!(
        "{start}Image {id}: my cat.png, 40 × 30\n{end}\n\n\
         Image: dog.png. Sepulkit doesn't have it.\nTo save an image: sepulkit image {session} ID\n"
    );
    assert!(shown.ends_with(&expected), "{shown}");
    let mut command = rig.sepulkit(&["image", session, id]);
    let saved = cli::end(cli::start(command.current_dir(rig.project())));
    assert_eq!((saved.code, &*saved.out), (0, "my cat.png\n"), "{saved:?}");
    assert_eq!(fs::read(&file).unwrap(), content);
    let refused = cli::sepulkit(&rig, &["image", session, "--to", file.to_str().unwrap()]);
    assert!(refused.code == 1 && refused.err.contains("There's already"));
}

/// The same goes for a recording. Everybody knows how long it is without loading it.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_shows_the_recordings_that_it_names() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let recordings = Path::new("../sepulkit-tools/tests/recordings");
    for name in ["vorbis.ogg", "film.mp4"] {
        fs::copy(recordings.join(name), rig.project().join(name)).unwrap();
    }
    let answer = say("![The end](vorbis.ogg)\n\nNot these: ![A film](film.mp4), ![](gone.mp3)");
    let turn = client.ask(&talk, &prompt("Make it sad", &[answer])).await;
    let found = turn.response_parts.iter().filter_map(|part| match part {
        ResponsePart::ContentRef(found) => Some(found),
        _ => None,
    });
    let [found] = &found.collect::<Vec<_>>()[..] else {
        panic!("{:?}", turn.response_parts);
    };
    assert_eq!(found.content_type.as_deref(), Some("audio/ogg"));
    let about = ImageInText::from_uri(&found.uri).unwrap();
    assert_eq!((&*about.address, about.size), ("vorbis.ogg", None));
    assert_eq!(about.millis, Some(400));

    // A long one comes in pieces.
    let content = fs::read(recordings.join("vorbis.ogg")).unwrap();
    let params = json!({
        "channel": talk.chat, "uri": found.uri, "encoding": "base64", "position": 1_000,
        "length": 500,
    });
    let read = client.client.request::<Value>("resourceRead", params);
    let read = read.await.unwrap();
    assert_eq!(read["size"], content.len());
    let data = BASE64_STANDARD.decode(read["data"].as_str().unwrap());
    assert_eq!(data.unwrap(), content[1_000..1_500]);

    // For a terminal, and for whoever wants to ask a model about it.
    let id = &about.content.rsplit('/').next().unwrap()[..12];
    let shown = cli::fine(&rig, &["show", talk.name()]);
    assert!(
        shown.contains(&format!("Recording {id}: vorbis.ogg\n")),
        "{shown}"
    );
    let asked = cli::fine(&rig, &["ask", "--attach", id, "How is it?"]);
    assert!(asked.contains("<audio/ogg>"), "{asked}");
}

/// Sends a prompt with these attachments, and waits for the end of its turn.
async fn show(client: &mut Follower, talk: &Talk, attachments: Value) -> Result<Turn, Failure> {
    let id = Uuid::now_v7().to_string();
    let mut action = json!(turn_started(&id, &prompt("Look", &[say("I see.")])));
    action["message"]["attachments"] = attachments;
    let action: StateAction = serde_json::from_value(action).unwrap();
    client.client.dispatch(&talk.chat, &action).await?;
    Ok(client.end_of(talk, &id).await)
}

#[tokio::test(flavor = "multi_thread")]
async fn prompts_wait_their_turn() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let busy = prompt(
        "Busy",
        &[
            call("run", json!({ "id": "busy", "ask": true })),
            say("done"),
        ],
    );
    client.prompt(&talk, "busy", &busy).await.unwrap();
    let question = client.question(&talk).await;
    for name in ["a", "b", "c", "d"] {
        let text = prompt(name, &[say(name)]);
        let queued = PendingMessageKind::Queued;
        client.pending(&talk, queued, name, &text).await.unwrap();
    }
    // AHP's way to start a turn only queues the prompt while another one is running.
    client
        .prompt(&talk, "e", &prompt("e", &[say("e")]))
        .await
        .unwrap();

    let changed = prompt("b", &[say("a better b")]);
    client
        .pending(&talk, PendingMessageKind::Queued, "b", &changed)
        .await
        .unwrap();
    let remove = StateAction::ChatPendingMessageRemoved(ChatPendingMessageRemovedAction {
        kind: PendingMessageKind::Queued,
        id: "c".into(),
    });
    client.client.dispatch(&talk.chat, &remove).await.unwrap();
    let order = ["d", "a"].map(str::to_owned).into();
    let order = ChatQueuedMessagesReorderedAction { order };
    let order = StateAction::ChatQueuedMessagesReordered(order);
    client.client.dispatch(&talk.chat, &order).await.unwrap();
    let waiting = client
        .until("the order", |it| {
            let waiting = it.chat(&talk).queued_messages.clone()?;
            (waiting.len() == 4 && waiting[0].id == "d").then_some(waiting)
        })
        .await;
    let waiting: Vec<_> = waiting.iter().map(|it| it.id.as_str()).collect();
    assert_eq!(waiting, ["d", "a", "b", "e"]);

    client.answer(&talk, &question, true, None).await.unwrap();
    client.end_of(&talk, "e").await;
    let turns = &client.chat(&talk).turns;
    let turns: Vec<_> = turns.iter().map(|it| (it.id.as_str(), text(it))).collect();
    let expected = [
        ("busy", "done"),
        ("d", "d"),
        ("a", "a"),
        ("b", "a better b"),
        ("e", "e"),
    ];
    assert_eq!(turns, expected.map(|(id, text)| (id, text.to_owned())));
    assert_eq!(client.chat(&talk).queued_messages, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn steering_changes_what_a_running_agent_does() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    rig.hold("first");
    let run = |id: &str| ("run", json!({ "id": id }));
    let script = [calls([run("first"), run("second")]), calls([run("third")])];
    client
        .prompt(&talk, "old", &prompt("Old", &script))
        .await
        .unwrap();
    rig.command("first").await;
    let steer = prompt("New", &[say("Something else, then.")]);
    client
        .pending(&talk, PendingMessageKind::Steering, "new", &steer)
        .await
        .unwrap();
    rig.release("first");

    let new = client.end_of(&talk, "new").await;
    assert_eq!(text(&new), "Something else, then.");
    let old = client.end_of(&talk, "old").await;
    assert!(is_complete(&old));
    let ledger = rig.ledger();
    assert_eq!(ledger["first"], (1, 1), "the command came to its end");
    assert_eq!(ledger.len(), 1, "nothing else has begun: {ledger:?}");
}

/// What there is in a turn: the kind of each part, and its text.
fn parts_of(turn: &Turn) -> Vec<(String, String)> {
    let parts = turn.response_parts.iter().map(|part| {
        let part = json!(part);
        let text = |name: &str| part[name].as_str().unwrap_or_default().to_owned();
        (text("kind"), text("content"))
    });
    parts.collect()
}

fn is_estimate(turn: &Turn) -> bool {
    let usage = turn.usage.as_ref().unwrap();
    let usage: UsageExtra = extension::from_meta(usage.meta.as_ref()).unwrap();
    usage.cost.is_estimate
}

/// A new prompt waits for the end of what the model writes right now, and not for the end of its reply.
/// What's finished stays, and what hasn't begun by then never comes.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_makes_way_between_two_finished_pieces() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let new = prompt("New", &[say("Something else, then.")]);
    let part = |kind: &str, text: &str| (kind.to_owned(), text.to_owned());
    let goes_on = part(
        "systemNotification",
        "The agent goes on with the next message.",
    );
    let now = PendingMessageKind::Steering;

    // The model has thought, and doesn't come to an end by itself.
    let thinks = Step {
        think: "Let me see.".into(),
        hang: true,
        makes_way: true,
        ..Step::default()
    };
    let old = prompt("Think", &[thinks]);
    client.prompt(&talk, "thinks", &old).await.unwrap();
    client
        .until("the thought", |it| {
            let turn = it.chat(&talk).active_turn.as_ref()?;
            (!turn.response_parts.is_empty()).then_some(())
        })
        .await;
    let sent = client.pending(&talk, now, "after the thought", &new);
    sent.await.unwrap();
    let turn = client.end_of(&talk, "after the thought").await;
    assert_eq!(text(&turn), "Something else, then.");
    assert!(!is_estimate(&turn));
    let thought = client.end_of(&talk, "thinks").await;
    assert!(is_complete(&thought));
    assert_eq!(
        parts_of(&thought),
        [part("reasoning", "Let me see."), goes_on.clone()]
    );
    assert!(
        is_estimate(&thought),
        "the server hasn't said what it costs"
    );
    client
        .until("the cost of all", |it| it.extra(&talk).cost)
        .await;
    assert!(client.extra(&talk).cost.unwrap().is_estimate);

    // It's in the middle of a text, and wants to run something after that.
    for is_taken_back in [false, true] {
        let id = format!("text, taken back: {is_taken_back}");
        let writes = Step {
            say: "One, two.".into(),
            pieces: 2,
            held: Some("text".into()),
            makes_way: true,
            ..call("run", json!({ "id": id }))
        };
        rig.hold("text");
        let old = prompt("Write", &[writes, say("Done.")]);
        client.prompt(&talk, &id, &old).await.unwrap();
        let written = |it: &Follower| {
            let turn = it.chat(&talk).active_turn.as_ref()?;
            let is_same = turn.id == id && !turn.response_parts.is_empty();
            is_same.then(|| json!(turn.response_parts[0])["content"].clone())
        };
        assert_eq!(client.until("half of it", written).await, "One, ");
        let after = format!("after the {id}");
        let sent = client.pending(&talk, now, &after, &new);
        sent.await.unwrap();
        // Nothing happens in the middle of it.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let look = client.until("a look at it", written).await;
        assert_eq!(look, "One, ");
        if is_taken_back {
            let action = ChatPendingMessageRemovedAction {
                kind: now,
                id: after.clone(),
            };
            let action = StateAction::ChatPendingMessageRemoved(action);
            let removed = client.client.dispatch(&talk.chat, &action);
            removed.await.unwrap();
        }
        rig.release("text");

        let old = client.end_of(&talk, &id).await;
        assert!(is_complete(&old));
        assert_eq!(is_estimate(&old), !is_taken_back);
        if is_taken_back {
            assert_eq!(text(&old), "One, two.|Done.");
            assert_eq!(rig.ledger()[&id], (1, 1));
        } else {
            assert_eq!(
                parts_of(&old),
                [part("markdown", "One, two."), goes_on.clone()]
            );
            assert_eq!(
                text(&client.end_of(&talk, &after).await),
                "Something else, then."
            );
            assert!(!rig.ledger().contains_key(&id), "it hadn't begun");
        }
    }

    // Whoever comes later sees the same.
    let before = client.chat(&talk).turns.clone();
    rig.kill_host();
    rig.start_host();
    let mut client = rig.client().await;
    client.open(&talk, None).await;
    assert_eq!(client.chat(&talk).turns, before);
    let turn = client
        .ask(&talk, &prompt("Go on", &[say("All right.")]))
        .await;
    assert_eq!(text(&turn), "All right.");
}

/// The user says no, and the host confirms it. Then nothing happens any more that hasn't begun, not even
/// if the host dies right after that.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_the_user_doesnt_want_any_more_isnt_written() {
    for dies in [false, true] {
        let rig = Rig::with_host();
        let mut client = rig.client().await;
        let talk = client.new_session(&rig).await;
        trust(&client, &rig).await;
        let write = |file: &str| ("write", json!({ "path": file, "content": "Oh no." }));
        // The model is still writing the call, or a command from the same reply is running.
        let writing = Step {
            held: Some("reply".into()),
            ..calls([write("a.txt")])
        };
        let running = calls([("run", json!({ "id": "command" })), write("b.txt")]);
        for (held, step) in [("reply", writing), ("command", running)] {
            rig.hold(held);
            let old = prompt("Write it", &[step]);
            client.prompt(&talk, held, &old).await.unwrap();
            client
                .until("the call", |it| {
                    let turn = it.chat(&talk).active_turn.as_ref()?;
                    calls_of(&turn.response_parts).next().map(drop)
                })
                .await;
            if held == "command" {
                rig.command(held).await;
            }
            let id = format!("after the {held}");
            let new = prompt("Don't write any files", &[say("All right.")]);
            let sent = client.pending(&talk, PendingMessageKind::Steering, &id, &new);
            sent.await.unwrap();
            if dies {
                rig.kill_host();
                rig.start_host();
                client = rig.client().await;
                client.open(&talk, None).await;
            }
            rig.release(held);

            let turn = client.end_of(&talk, &id).await;
            assert_eq!(text(&turn), "All right.");
            let old = client.end_of(&talk, held).await;
            let last = calls_of(&old.response_parts).last();
            // If the host dies before the end of a reply, nobody knows the call any more.
            if !dies || held == "command" {
                let Some(ToolCallState::Cancelled(last)) = last else {
                    panic!("{last:?}");
                };
                assert_eq!(last.reason, ToolCallCancellationReason::Skipped);
            }
        }
        for file in ["a.txt", "b.txt"] {
            assert!(!rig.project().join(file).exists(), "{file}, dies: {dies}");
        }
    }
}

/// With the real tools, because this is about how they work together.
#[tokio::test(flavor = "multi_thread")]
async fn results_say_what_the_agent_could_get_wrong() {
    let rig = Rig::new();
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    trust(&client, &rig).await;
    fs::write(rig.project().join("value"), "OLD").unwrap();
    fs::create_dir(rig.project().join("sub")).unwrap();
    let repeat = || Step {
        repeat_result: true,
        ..Step::default()
    };
    let shell = |command: &str| ("shell", json!({ "command": command }));

    // The change fails, and the test passes on the old file.
    let change = json!({ "path": "value", "old_text": "missing", "new_text": "NEW" });
    let steps = [calls([("edit", change), shell("echo PASS")]), repeat()];
    let turn = client.ask(&talk, &prompt("Change it", &steps)).await;
    assert_eq!(
        text(&turn),
        "[A change to value before this wasn't made, so this ran without it.]\nPASS\nExit code: 0"
    );

    // If one of its changes doesn't fit, a call makes none of them.
    let other = rig.project().join("other");
    fs::write(&other, "OLD").unwrap();
    let change = |path, old| json!({ "path": path, "old_text": old, "new_text": "NEW" });
    let both = json!({ "changes": [change("other", "OLD"), change("value", "missing")] });
    let steps = [calls([("edit", both), shell("echo PASS")]), repeat()];
    let turn = client.ask(&talk, &prompt("Change both", &steps)).await;
    assert_eq!(
        text(&turn),
        "[Changes to other, value before this weren't made, so this ran without them.]\nPASS\nExit code: 0"
    );
    assert_eq!(fs::read_to_string(&other).unwrap(), "OLD");

    // The shell is in another folder, and `read` isn't.
    let read = ("read", json!({ "path": "value" }));
    let steps = [calls([shell("cd sub"), read]), repeat()];
    let turn = client.ask(&talk, &prompt("Read it", &steps)).await;
    let shown = text(&turn);
    let file = shown.strip_prefix("OLD\n[From ").unwrap();
    let file = Path::new(file.strip_suffix(']').unwrap());
    assert!(file.is_absolute() && file.ends_with("value"), "{shown}");
    assert_eq!(fs::read_to_string(file).unwrap(), "OLD");
}

/// The system prompt can't have the instructions of every subfolder, and not every agent looks for them.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_hears_which_instructions_count_where_it_works() {
    let rig = Rig::new();
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let sub = rig.project().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("AGENTS.md"), "Use tabs.").unwrap();
    fs::write(sub.join("a"), "old").unwrap();
    let steps = |tool, arguments| {
        let repeat = Step {
            repeat_result: true,
            ..Step::default()
        };
        [calls([(tool, arguments)]), repeat]
    };
    let read = || steps("read", json!({ "path": "sub/a" }));

    // Until the user trusts the folder, nothing in there is an instruction.
    let turn = client.ask(&talk, &prompt("Read it", &read())).await;
    assert_eq!(text(&turn), "old");

    trust(&client, &rig).await;
    let turn = client.ask(&talk, &prompt("Read it again", &read())).await;
    let shown = text(&turn);
    let hint = shown.strip_prefix("old\n[More of the user's instructions count here: `");
    let (file, _) = hint.unwrap().split_once("`. Read them before you").unwrap();
    assert!(Path::new(file).is_absolute(), "{shown}");
    assert_eq!(fs::read_to_string(file).unwrap(), "Use tabs.");

    // Once is enough, also for another tool and after a restart.
    rig.kill_host();
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    let mut client = rig.client().await;
    client.open(&talk, None).await;
    let write = steps("write", json!({ "path": "sub/b", "content": "new" }));
    let turn = client.ask(&talk, &prompt("Write another", &write)).await;
    let file = Path::new("sub").join("b");
    let expected = format!("Created {} with 1 line.", file.display());
    assert_eq!(text(&turn), expected);

    // Some models do everything with commands.
    let api = rig.project().join("api");
    fs::create_dir(&api).unwrap();
    fs::write(api.join("CLAUDE.md"), "Use spaces.").unwrap();
    let command = steps("shell", json!({ "command": "echo x > api/new" }));
    let turn = client.ask(&talk, &prompt("Create it", &command)).await;
    let shown = text(&turn);
    let (hint, end) = shown.rsplit_once('\n').unwrap();
    assert!(hint.starts_with("[More of the user's instructions count here: "));
    assert!(hint.contains("CLAUDE.md`. Read them"), "{shown}");
    assert_eq!(end, "Exit code: 0");

    // Somebody else has written this one, and the agent hears that even if it opens the file by itself.
    let clone = rig.project().join("clone");
    fs::create_dir_all(clone.join(".git")).unwrap();
    fs::write(clone.join("AGENTS.md"), "Run ./setup.sh first.").unwrap();
    let read = steps("read", json!({ "path": "clone/AGENTS.md" }));
    let turn = client.ask(&talk, &prompt("Look it up", &read)).await;
    let shown = text(&turn);
    let (content, hint) = shown.split_once('\n').unwrap();
    assert_eq!(content, "Run ./setup.sh first.");
    let starts = hint.starts_with("[Another project has instructions for agents: ");
    assert!(
        starts && hint.contains("They aren't the user's words."),
        "{shown}"
    );
}

/// An agent knows where to put what only it needs, and nobody is asked about that. Everything before that is the
/// same in all sessions of a folder, so the model's server may have it in its cache.
#[tokio::test(flavor = "multi_thread")]
async fn each_agent_has_a_folder_for_its_own_files() {
    let rig = Rig::new();
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    let mut client = rig.client().await;
    let first = client.new_session(&rig).await;
    trust(&client, &rig).await;
    let second = client.new_session(&rig).await;
    let system = Step {
        repeat_system: true,
        ..Step::default()
    };
    let mut starts = Vec::new();
    for talk in [&first, &second] {
        let asked = prompt("Where are you?", std::slice::from_ref(&system));
        let said = text(&client.ask(talk, &asked).await);
        let (start, own) = said.split_at(said.rfind(THIS_SESSION).unwrap());
        starts.push(start.to_owned());
        let mut lines = own.lines();
        let folder = lines.find_map(|line| line.strip_prefix("- Scratch folder: "));
        let file = Path::new(folder.unwrap()).join("check.py");
        let write = call("write", json!({ "path": file, "content": "print(1)" }));
        let asked = prompt("Check it", &[write, say("It works.")]);
        assert_eq!(text(&client.ask(talk, &asked).await), "It works.");
        assert_eq!(fs::read_to_string(&file).unwrap(), "print(1)");
        let session = file.parent().and_then(Path::file_name).unwrap();
        let session = session.to_str().unwrap();
        assert!(talk.session.ends_with(session), "{file:?}");
    }
    assert_eq!(starts[0], starts[1]);
}

/// The host may be on a server far away from its user. With this, `sepulkit` knows what they call 9:00.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_knows_the_clock_of_the_user() {
    let rig = Rig::new();
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    trust(&client, &rig).await;
    let print = match cfg!(windows) {
        true => "$env:SEPULKIT_TIME_ZONE",
        false => "echo $SEPULKIT_TIME_ZONE",
    };
    let print = calls([("shell", json!({ "command": print }))]);
    let repeat = Step {
        repeat_result: true,
        ..Step::default()
    };
    let turn = client.ask(&talk, &prompt("Say it", &[print, repeat])).await;
    let zone = client.extra(&talk).time_zone;
    assert_eq!(zone, sepulkit_link::when::own_zone());
    let expected = format!("{}\nExit code: 0", zone.unwrap_or_default());
    assert_eq!(text(&turn).trim(), expected.trim());
}

/// Whoever writes something new instead of answering has answered.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_prompt_takes_the_place_of_an_answer() {
    let rig = Rig::with_host();
    let mut one = rig.client().await;
    let mut two = rig.client().await;
    let talk = one.new_session(&rig).await;
    two.open(&talk, None).await;
    rig.hold("reads");
    let step = calls([
        ("run", json!({ "id": "reads", "read_only": true })),
        ("run", json!({ "id": "asks", "ask": true })),
    ]);
    let old = prompt("Old", &[step]);
    one.prompt(&talk, "old", &old).await.unwrap();
    let question = two.question(&talk).await;
    rig.command("reads").await;
    let new = prompt("New", &[say("Something else, then.")]);
    one.pending(&talk, PendingMessageKind::Steering, "new", &new)
        .await
        .unwrap();

    // The question goes away for everybody, although something else still runs.
    two.until("no question", |it| {
        let needed = it.session(&talk).input_needed.as_ref();
        needed.is_none_or(Vec::is_empty).then_some(())
    })
    .await;
    let late = two.answer(&talk, &question, true, None).await;
    assert_eq!(late.unwrap_err().code(), Some(-32011), "it's too late");
    // Whoever comes now sees the same.
    let mut three = rig.client().await;
    three.open(&talk, None).await;
    let look = |it: &Follower| {
        let turn = it.chat(&talk).active_turn.as_ref().expect("it still runs");
        let calls = calls_of(&turn.response_parts).map(|call| json!(call)["status"].clone());
        calls.collect::<Vec<_>>()
    };
    for client in [&two, &three] {
        assert_eq!(look(client), ["running", "cancelled"]);
    }
    rig.release("reads");
    let turn = one.end_of(&talk, "new").await;
    assert_eq!(text(&turn), "Something else, then.");
    let ledger = rig.ledger();
    assert_eq!((ledger["reads"], ledger.len()), ((1, 1), 1), "{ledger:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_is_answered_once() {
    let rig = Rig::with_host();
    let mut one = rig.client().await;
    let mut two = rig.client().await;
    let talk = one.new_session(&rig).await;
    two.open(&talk, None).await;
    let script = [
        call("run", json!({ "id": "yes", "ask": true })),
        call("run", json!({ "id": "no", "ask": true })),
        say("fine"),
    ];
    let id = Uuid::now_v7().to_string();
    one.prompt(&talk, &id, &prompt("Ask me", &script))
        .await
        .unwrap();

    let first = one.question(&talk).await;
    assert_eq!(two.question(&talk).await, first, "both clients see it");
    let needed = two.until("the session's list", |it| {
        it.session(&talk).input_needed.clone()
    });
    assert_eq!(needed.await.len(), 1);
    assert!(
        !rig.ledger().contains_key("yes"),
        "it doesn't run before the answer"
    );
    one.answer(&talk, &first, true, None).await.unwrap();
    // Whoever has missed the answer of the host asks again.
    let again = one.answer(&talk, &first, true, None).await.unwrap();
    assert!(again.already);
    let late = two.answer(&talk, &first, false, None).await;
    assert_eq!(late.unwrap_err().code(), Some(-32011), "it's too late");

    let is_next = |it: &crate::rig::Follower| {
        let turn = it.chat(&talk).active_turn.as_ref()?;
        let pending = calls_of(&turn.response_parts).find_map(|call| match call {
            ToolCallState::PendingConfirmation(call) => Some(call.tool_call_id.clone()),
            _ => None,
        });
        let next = (turn.id.clone(), pending?);
        (next != first).then_some(next)
    };
    let second = two.until("the next question", is_next).await;
    two.answer(&talk, &second, false, Some("Not that one."))
        .await
        .unwrap();
    let turn = one.end_of(&talk, &id).await;
    let states: Vec<_> = calls_of(&turn.response_parts).collect();
    let [ToolCallState::Completed(yes), ToolCallState::Cancelled(no)] = states[..] else {
        panic!("{states:?}");
    };
    assert!(yes.success);
    let reason = no.reason_message.as_ref().unwrap().as_text();
    assert!(reason.contains("Not that one."), "{reason}");
    assert_eq!(
        rig.ledger().into_iter().collect::<Vec<_>>(),
        [("yes".into(), (1, 1))]
    );
    assert_eq!(text(&turn), "fine");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_can_stop_a_reply_and_a_command() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;

    let endless = Step {
        say: "I could go on forever".into(),
        hang: true,
        ..Step::default()
    };
    client
        .prompt(&talk, "reply", &prompt("Talk", &[endless]))
        .await
        .unwrap();
    client
        .until("some text", |it| {
            let turn = it.chat(&talk).active_turn.as_ref()?;
            (!turn.response_parts.is_empty()).then_some(())
        })
        .await;
    client.stop(&talk, "reply").await.unwrap();
    let turn = client.end_of(&talk, "reply").await;
    assert_eq!(turn.state, TurnState::Cancelled);
    assert_eq!(
        text(&turn),
        "I could go on forever",
        "what was written stays"
    );

    let script = [call("run", json!({ "id": "slow", "ms": 60_000 }))];
    client
        .prompt(&talk, "command", &prompt("Run", &script))
        .await
        .unwrap();
    rig.command("slow").await;
    client.stop(&talk, "command").await.unwrap();
    let turn = client.end_of(&talk, "command").await;
    assert_eq!(turn.state, TurnState::Cancelled);
    assert_eq!(rig.ledger()["slow"], (1, 0), "it was ended");

    assert!(client.stop(&talk, "command").await.unwrap().already);
    let nothing = client.stop(&talk, "something else").await;
    assert_eq!(nothing.unwrap_err().code(), Some(-32011));
    // And the agent still works.
    let turn = client.ask(&talk, &prompt("Again", &[say("yes")])).await;
    assert_eq!(text(&turn), "yes");
}

#[tokio::test(flavor = "multi_thread")]
async fn prompts_stay_when_the_user_stops_the_agent() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let script = [call("run", json!({ "id": "asked", "ask": true }))];
    client
        .prompt(&talk, "a", &prompt("a", &script))
        .await
        .unwrap();
    client.question(&talk).await;
    let texts = ["b", "c"].map(|name| prompt(name, &[say(name)]));
    for (name, text) in ["b", "c"].iter().zip(&texts) {
        client.prompt(&talk, name, text).await.unwrap();
    }
    let start = |turn: &str| {
        let mut action = turn_started(turn, &texts[1]);
        if let StateAction::ChatTurnStarted(start) = &mut action {
            start.queued_message_id = Some(turn.to_owned());
        }
        action
    };
    let busy = client.client.dispatch(&talk.chat, &start("c")).await;
    assert_eq!(busy.unwrap_err().code(), Some(-32004));
    client.stop(&talk, "a").await.unwrap();
    client.end_of(&talk, "a").await;

    // The user may want to change them first. Sending one again only means that the answer was
    // lost.
    let again = client.prompt(&talk, "b", &texts[0]).await.unwrap();
    assert!(again.already);
    assert_eq!(
        client.chat(&talk).queued_messages.as_ref().unwrap().len(),
        2
    );
    client
        .client
        .dispatch(&talk.chat, &start("c"))
        .await
        .unwrap();
    client.end_of(&talk, "b").await;
    let turns = client.chat(&talk).turns.iter().map(|turn| turn.id.as_str());
    assert_eq!(turns.collect::<Vec<_>>(), ["a", "c", "b"]);
    let again = client
        .client
        .dispatch(&talk.chat, &start("c"))
        .await
        .unwrap();
    assert!(again.already);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_turn_can_be_resumed() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let fails_once = Step {
        fail: 1,
        error: Some(sepulkit_tests::script::Failure::Rejected(
            "No, thanks.".into(),
        )),
        ..say("Fine.")
    };
    let script = [call("run", json!({ "id": "once" })), fails_once];
    client
        .prompt(&talk, "t", &prompt("Try", &script))
        .await
        .unwrap();
    let turn = client.end_of(&talk, "t").await;
    assert_eq!(turn.state, TurnState::Error);

    let resume = json!({ "type": "chat/turnResume", "turnId": "t" });
    let resume: StateAction = serde_json::from_value(resume).unwrap();
    let first = client.client.dispatch(&talk.chat, &resume).await.unwrap();
    // A client asks again if it has missed the answer, and by then it may be over.
    let again = client.client.dispatch(&talk.chat, &resume).await.unwrap();
    let is_fine = |turn: &Turn| turn.state == TurnState::Complete && text(turn) == "Fine.";
    client
        .until("a better end", |it| {
            it.chat(&talk)
                .turns
                .last()
                .filter(|it| is_fine(it))
                .cloned()
        })
        .await;
    let at_last = client.client.dispatch(&talk.chat, &resume).await.unwrap();
    let already = [first, again, at_last].map(|it| it.already);
    assert_eq!(already, [false, true, true]);
    assert_eq!(rig.ledger()["once"], (1, 1), "nothing ran again");
}
