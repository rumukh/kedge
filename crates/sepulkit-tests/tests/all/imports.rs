//! Sessions of GitHub Copilot, from a made-up folder of its own programs.

mod starters;

use std::{
    collections::HashSet,
    fs,
    path::Path,
    time::{Duration, Instant},
};

use ahp_types::state::{
    ChatInteractivity, ChatOrigin, ChatState, MessageAttachment, ResponsePart, SessionStatus,
    SessionSummary, ToolCallState, ToolResultContent, Turn, TurnState,
};
use base64::{Engine, prelude::BASE64_STANDARD};
use sepulkit_link::{
    client::{Event, Failure},
    extension::{
        self, CallEnding, CallExtra, DEFAULT_CONTEXT, HOST, ImageExtra, ImportClient, ImportExtra,
        ImportReport, LONG_CONTEXT, MessageExtra, NoteExtra, SessionExtra, context_of,
        select_model, with_context,
    },
    files,
};
use sepulkit_tests::{
    LINGER,
    script::{prompt, say},
};
use serde_json::{Value, json};
use tokio::time::timeout;

use crate::{
    cli,
    copilot::{Copilot, Log, drawn, published},
    rig::{Follower, Proxy, Rig, Talk, calls, chat_with_old_notes, eventually, text},
};

/// The setting. If it's off, a session is only imported when somebody opens it.
pub const ONLY_WHEN_OPENED: &str = "import_in_background";

/// A session of the CLI that worked in the folder of the project. The scripted model could go on
/// with it.
pub fn new_log(copilot: &Copilot, rig: &Rig, number: u128) -> Log {
    let mut log = copilot.session(number);
    log.model = "scripted-large";
    // The desktop app writes most folders like this.
    let prefix = if cfg!(windows) { r"\\?\" } else { "" };
    let about = format!(
        "id: {}\ncwd: {prefix}{}\nclient_name: github/cli\nname: Session {number}\n",
        log.id,
        rig.project().display()
    );
    fs::write(log.folder.join("workspace.yaml"), about).unwrap();
    log.add(
        "session.model_change",
        json!({ "newModel": "scripted-large" }),
    );
    log
}

/// Such a log takes a while, at least in tests.
pub fn write_a_lot(log: &mut Log) {
    let output = "All of this was printed by a command.\n".repeat(250);
    for turn in 0..20 {
        log.prompt(&format!("Old prompt {turn}"));
        for call in 0..100 {
            let id = format!("{turn}-{call}");
            log.call(&id, "view", json!({ "path": "a.txt" }));
            log.result(&id, &output);
        }
        log.reply(&format!("Old answer {turn}"));
    }
}

pub fn talk_of(log: &Log) -> Talk {
    Talk::named(&log.id.to_string())
}

fn extra(meta: Option<&serde_json::Map<String, Value>>) -> SessionExtra {
    extension::from_meta(meta).unwrap_or_default()
}

fn import_of(summary: &SessionSummary) -> ImportExtra {
    extra(summary.meta.as_ref())
        .import
        .expect("it was imported")
}

/// Whether it's one of Copilot's, and all of it is in Sepulkit.
pub fn is_copied(summary: &SessionSummary) -> bool {
    let import = extra(summary.meta.as_ref()).import;
    import.is_some_and(|import| !import.is_coming)
}

/// Whether the first list after the next start won't wait for sessions that aren't in the store.
fn trusts_the_store(rig: &Rig) -> bool {
    let memory = fs::read(rig.place.folder.join("host.json"));
    let memory = memory.map(|memory| serde_json::from_slice::<Value>(&memory).unwrap());
    memory.is_ok_and(|memory| memory["has_imported"] == true)
}

fn prompts(chat: &ChatState) -> Vec<&str> {
    let turns = chat.turns.iter();
    turns.map(|turn| turn.message.text.as_str()).collect()
}

impl Follower {
    /// Whether the chat only shows the end of this session so far.
    fn is_coming(&self, talk: &Talk) -> bool {
        let import = extra(self.session(talk).meta.as_ref()).import;
        import.is_some_and(|import| import.is_coming)
    }

    pub async fn until_imported(&mut self, talk: &Talk) {
        let is_done = |it: &Self| (!it.is_coming(talk)).then_some(());
        self.until("the whole session", is_done).await;
    }

    /// Opens a session, and waits until everything of it is there.
    pub async fn open_all(&mut self, talk: &Talk) {
        self.open(talk, None).await;
        self.until_imported(talk).await;
    }

    pub async fn import(&self, all: bool) -> ImportReport {
        let params = json!({ "channel": extension::HOST, "all": all });
        let report = self.client.request(extension::IMPORT, params).await;
        report.unwrap()
    }

    async fn delete(&self, talk: &Talk) -> Result<Value, Failure> {
        let params = json!({ "channel": talk.session });
        self.client.request("disposeSession", params).await
    }

    /// Whoever was here early has to see the same as somebody who comes now.
    async fn assert_up_to_date(&mut self, rig: &Rig, talk: &Talk) {
        fn session(it: &Follower, talk: &Talk) -> Value {
            let state = it.session(talk);
            let mut session = json!(state);
            // AHP has no action that tells clients about the rest of these.
            let known = SessionStatus::IsRead | SessionStatus::IsArchived;
            session["status"] = json!(state.status & known.bits());
            session["project"].take();
            session
        }
        /// The newest turns, and everything else.
        fn chat(it: &Follower, talk: &Talk) -> ChatState {
            let mut chat = it.chat(talk).clone();
            let old = chat.turns.len() - 1;
            chat.turns.drain(..old);
            chat.turns_next_cursor = None;
            chat
        }
        let mut late = rig.client().await;
        late.open(talk, Some(1)).await;
        let expected = |it: &Self| chat_with_old_notes(&chat(&late, talk), &chat(it, talk));
        let start = Instant::now();
        while chat(self, talk) != expected(self) || session(self, talk) != session(&late, talk) {
            if start.elapsed() > Duration::from_secs(20) {
                assert_eq!(chat(self, talk), expected(self));
                assert_eq!(session(self, talk), session(&late, talk));
            }
            let _ = timeout(Duration::from_millis(100), self.next()).await;
        }
    }
}

/// Whoever doesn't want a copy of everything still sees what there is.
#[tokio::test(flavor = "multi_thread")]
async fn all_sessions_are_in_the_list_before_they_are_imported() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    let mut logs = [1, 2, 3, 4].map(|number| new_log(&copilot, &rig, number));
    logs.iter_mut().for_each(|log| log.prompt("Hi"));
    let app = copilot.database();
    let sql = format!(
        "INSERT INTO sessions VALUES ('{}', 'From the app', '2026-01-01T00:00:00Z')",
        logs[1].id
    );
    app.execute_batch(&sql).unwrap();
    fs::write(
        logs[2].folder.join("workspace.yaml"),
        "client_name: github/autopilot",
    )
    .unwrap();
    let chat = copilot.home().join("chats/2026-01-01/a-chat");
    fs::write(
        logs[3].folder.join("workspace.yaml"),
        format!("cwd: {}\nname: A chat", chat.display()),
    )
    .unwrap();
    rig.start_host();
    let mut client = rig.client().await;
    let own = client.new_session(&rig).await;

    let list = client.list().await;
    let find = |talk: &Talk| list.iter().find(|it| it.resource == talk.session).unwrap();
    assert_eq!(list.len(), 5);
    let [first, second, third, fourth] = logs.each_ref().map(|log| find(&talk_of(log)));
    assert_eq!(
        [first, second, third, fourth].map(|it| it.title.as_str()),
        [
            "Session 1",
            "From the app",
            "Session from Copilot",
            "A chat"
        ]
    );
    let folder = files::uri(&rig.project());
    assert_eq!(first.working_directories, Some(vec![folder.clone()]));
    assert_eq!(first.project.as_ref().unwrap().uri, folder);
    assert_eq!(third.working_directories, None);
    // Each of these has a folder of its own, which doesn't say what it's about.
    let is_chat = |it: &SessionSummary| {
        it.project.is_none() && it.working_directories == Some(vec![files::uri(&chat)])
    };
    assert!(is_chat(fourth), "{fourth:?}");
    let has = |it: &SessionSummary, bit| SessionStatus(it.status).contains(bit);
    let is_archived = |it| has(it, SessionStatus::IsArchived);
    assert_eq!(
        [first, second, third].map(is_archived),
        [false, true, false]
    );
    assert!(
        [first, second, third]
            .iter()
            .all(|it| has(it, SessionStatus::IsRead))
    );
    let expected = |client| ImportExtra {
        from: "copilot".into(),
        client,
        continued: false,
        is_coming: true,
        problem: None,
    };
    assert_eq!(import_of(first), expected(ImportClient::Cli));
    assert_eq!(import_of(third), expected(ImportClient::Desktop));
    assert_eq!(extra(find(&own).meta.as_ref()).import, None);
    let has_all = |it: &Follower| {
        let count = it.mirror.root.as_ref()?.active_sessions;
        (count == Some(5)).then_some(())
    };
    client.until("the number of sessions", has_all).await;

    // Only the one that somebody opens gets into Sepulkit.
    client.open_all(&talk_of(&logs[0])).await;
    let list = client.list().await;
    let find = |log: &Log| {
        let session = talk_of(log).session;
        list.iter().find(|it| it.resource == session).unwrap()
    };
    assert!(!import_of(find(&logs[0])).is_coming);
    assert!(import_of(find(&logs[1])).is_coming);
    assert_eq!((list.len(), client.import(false).await.new), (5, 0));
    assert!(!trusts_the_store(&rig));
    let report = client.import(true).await;
    assert_eq!((report.sessions, report.new, report.updated), (4, 3, 0));
    assert_eq!(report.problems, []);
    let list = client.list().await;
    let coming = list.iter().filter(|it| {
        let import = extra(it.meta.as_ref()).import;
        import.is_some_and(|import| import.is_coming)
    });
    assert_eq!((list.len(), coming.count()), (5, 0));
    let chat = list
        .iter()
        .find(|it| it.resource == talk_of(&logs[3]).session);
    assert!(is_chat(chat.unwrap()));
    let last = list
        .iter()
        .find(|it| it.resource == talk_of(&logs[2]).session);
    assert_eq!(
        last.unwrap().title,
        "Hi",
        "it has got the start of its prompt"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_goes_on_with_a_session_of_copilot() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut log = new_log(&copilot, &rig, 1);
    log.prompt("Read it");
    log.call("1", "view", json!({ "path": "a.txt" }));
    log.result("1", &"long ".repeat(10_000));
    log.reply("It's long.");
    rig.start_host();
    let mut client = rig.client().await;
    let talk = talk_of(&log);
    client.open_all(&talk).await;
    assert_eq!(prompts(client.chat(&talk)), ["Read it"]);
    let turn = &client.chat(&talk).turns[0];
    assert_eq!(text(turn), "It's long.");

    // Large outputs are only fetched when somebody wants to see them.
    let output = large_output(turn);
    let params = json!({ "channel": "ahp-root://", "uri": output });
    let read: Value = client.client.request("resourceRead", params).await.unwrap();
    assert_eq!(read["data"].as_str().unwrap().len(), 50_000);

    let answer = client.ask(&talk, &prompt("Go on", &[say("Gladly.")])).await;
    assert_eq!(text(&answer), "Gladly.");
    assert_eq!(rig.requests()[0].model, "scripted-large");
    let session = extra(client.session(&talk).meta.as_ref());
    assert!(session.import.unwrap().continued);
    let list = client.list().await;
    assert!(import_of(&list[0]).continued);

    // From here on, what's new in Copilot is a session of its own.
    log.prompt("Something else");
    let report = client.import(true).await;
    assert_eq!((report.sessions, report.new, report.updated), (1, 0, 1));
    let list = client.list().await;
    let titles: Vec<_> = list.iter().map(|it| it.title.as_str()).collect();
    assert_eq!(titles, ["Session 1", "Session 1 (from Copilot)"]);
    let added = |event: &Event| matches!(event, Event::SessionAdded(new) if new.title.ends_with("(from Copilot)"));
    let is_there = |it: &Follower| it.events.iter().any(added).then_some(());
    client.until("the other session", is_there).await;
    client.assert_up_to_date(&rig, &talk).await;
}

/// They come in several answers, and each one can be found, also in a session that nobody has opened
/// before.
#[test]
fn all_calls_of_a_long_session_are_in_its_list() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut log = new_log(&copilot, &rig, 1);
    let count = 450;
    for number in 0..count {
        if number % 90 == 0 {
            log.prompt("Read more");
        }
        let id = number.to_string();
        log.call(&id, "view", json!({ "path": format!("{number}.txt") }));
        log.result(&id, &format!("This is {number}."));
    }
    let list = cli::fine(&rig, &["output", "Session 1", "--list"]);
    let calls = list
        .lines()
        .map(|line| line.split("  ").collect::<Vec<_>>());
    let calls: Vec<_> = calls.collect();
    let titles: Vec<_> = calls.iter().map(|call| call[2].to_owned()).collect();
    let expected = (0..count).rev().map(|number| format!("Read {number}.txt"));
    assert_eq!(titles, expected.collect::<Vec<_>>());
    for number in [0, count - 1] {
        let id = calls[count - 1 - number][0];
        let output = cli::fine(&rig, &["output", "Session 1", id]);
        assert_eq!(output, format!("Read {number}.txt\n\nThis is {number}.\n"));
    }
}

/// The reference to the output of the first call.
fn large_output(turn: &Turn) -> String {
    let call = calls(&turn.response_parts).next().unwrap();
    let ToolCallState::Completed(call) = call else {
        panic!("{call:?}");
    };
    match &call.content.as_ref().unwrap()[0] {
        ToolResultContent::Resource(output) => output.uri.clone(),
        content => panic!("{content:?}"),
    }
}

/// The log only says where they are, and Copilot can delete them at any time.
#[tokio::test(flavor = "multi_thread")]
async fn images_of_copilot_outlive_its_files() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut log = new_log(&copilot, &rig, 1);
    let content = drawn(40, 30);
    let cat = copilot.file("cat.png", &content);
    let attachment = json!({ "type": "file", "path": cat });
    let prompt = json!({ "content": "Look", "attachments": [attachment] });
    log.add("user.message", prompt);
    let message = json!({ "message": "It's here." });
    log.call("1", "publish_chat_update", message);
    let result = json!({ "attachments": [
        published("image", "A cat", &cat, None),
        published("image", "A dog", &copilot.path("dog.png"), None),
    ] });
    log.result("1", &result.to_string());
    rig.start_host();
    let mut client = rig.client().await;
    let talk = talk_of(&log);
    client.open_all(&talk).await;
    fs::remove_file(&cat).unwrap();

    let turn = client.chat(&talk).turns[0].clone();
    assert_eq!((&*turn.message.text, &*text(&turn)), ("Look", "It's here."));
    let attachments = turn.message.attachments.unwrap();
    let [MessageAttachment::Resource(attached)] = &attachments[..] else {
        panic!("{attachments:?}");
    };
    let ToolCallState::Completed(call) = first_call(&client.chat(&talk).turns[0]) else {
        panic!("it has ended");
    };
    let shown: CallExtra = extension::from_meta(call.meta.as_ref()).unwrap();
    let [here, gone] = &shown.pictures[..] else {
        panic!("{:?}", shown.pictures);
    };
    let size = Some(ImageExtra {
        width: 40,
        height: 30,
    });
    assert_eq!(extension::from_meta(attached.meta.as_ref()), size);
    assert_eq!((&*attached.label, &*here.name), ("cat.png", "A cat"));
    assert_eq!((here.size, gone.size), (size, None));
    let read = |uri: &str| {
        let params = json!({ "channel": talk.chat, "uri": uri, "encoding": "base64" });
        client.client.request::<Value>("resourceRead", params)
    };
    for uri in [&attached.uri, &here.uri] {
        let read = read(uri).await.unwrap();
        let data = BASE64_STANDARD.decode(read["data"].as_str().unwrap());
        assert_eq!(data.unwrap(), content);
    }
    let problem = read(&gone.uri).await.unwrap_err().to_string();
    let expected = "It was gone already when Sepulkit copied this session.";
    assert_eq!((&*gone.name, &*problem), ("A dog", expected));

    // A terminal can't show them, but it says which ones there are.
    let id = &here.uri.rsplit('/').next().unwrap()[..8];
    let shown = cli::fine(&rig, &["show", talk.name()]);
    for expected in [
        format!("> Look\nImage {id}: cat.png, 40 × 30\n\nIt's here.\n\n"),
        format!("\n  Image {id}: A cat, 40 × 30\n  Image: A dog. Sepulkit doesn't have it.\n"),
    ] {
        assert!(shown.contains(&expected), "{shown}");
    }
}

/// Clients see the end of a large session at once. What they want in the meantime happens later, in
/// the same order, and nothing on the screen gets another name.
#[tokio::test(flavor = "multi_thread")]
async fn a_large_session_shows_its_end_first() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    let mut log = new_log(&copilot, &rig, 1);
    write_a_lot(&mut log);
    log.prompt("Look");
    log.call("1", "view", json!({ "path": "a.txt" }));
    log.result("1", &"long ".repeat(10_000));
    log.reply("Fine.");
    log.prompt("And now?");
    log.reply("Nothing.");
    rig.start_host();
    let mut client = rig.client().await;
    let talk = talk_of(&log);
    client.open(&talk, Some(2)).await;
    let early = client.chat(&talk).clone();
    assert!(client.is_coming(&talk));
    assert!(early.activity.is_some());
    assert_eq!(prompts(&early), ["Look", "And now?"]);
    assert!(early.turns_next_cursor.is_some());
    assert_eq!(client.session(&talk).title, "Session 1");

    // Another client comes, and both want something.
    let mut other = rig.client().await;
    other.open(&talk, Some(1)).await;
    assert!(other.is_coming(&talk));
    assert_eq!(prompts(other.chat(&talk)), ["And now?"]);
    let output = json!({ "channel": "ahp-root://", "uri": large_output(&early.turns[0]) });
    let older = json!({ "channel": talk.chat, "cursor": early.turns_next_cursor });
    let next = prompt("Next", &[say("Here.")]);
    let (output, older, prompted) = tokio::join!(
        client.client.request::<Value>("resourceRead", output),
        client.client.request::<Value>("fetchTurns", older),
        client.prompt(&talk, "next", &next),
    );
    assert_eq!(output.unwrap()["data"].as_str().unwrap().len(), 50_000);
    older.unwrap();
    prompted.unwrap();
    let answer = client.end_of(&talk, "next").await;
    assert_eq!(text(&answer), "Here.");

    let chat = client.chat(&talk);
    assert_eq!((chat.turns.len(), &chat.turns_next_cursor), (23, &None));
    let same = &chat.turns[20..22];
    assert_eq!(same, early.turns, "they're still the same");
    let replaced = client.events.iter().any(|event| match event {
        Event::Changed(change) => json!(change.action)["type"] == "chat/truncated",
        _ => false,
    });
    assert!(!replaced, "nothing was drawn anew");
    client.assert_up_to_date(&rig, &talk).await;
    other.end_of(&talk, "next").await;
    other.assert_up_to_date(&rig, &talk).await;
    let mut late = rig.client().await;
    late.open(&talk, None).await;
    let chat = late.chat(&talk);
    assert_eq!((chat.turns.len(), &chat.turns_next_cursor), (23, &None));
}

/// Somebody looks at another session while one is still coming, and then comes back to it.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_can_come_back_while_a_session_is_coming() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    let mut log = new_log(&copilot, &rig, 1);
    write_a_lot(&mut log);
    log.prompt("Hi");
    rig.start_host();
    let mut client = rig.client().await;
    let talk = talk_of(&log);
    client.open(&talk, Some(1)).await;
    assert!(client.is_coming(&talk));
    let next = prompt("Next", &[say("Here.")]);
    let come_back = async {
        for channel in [&talk.session, &talk.chat] {
            client.client.unsubscribe(channel);
            client.client.subscribe(channel, Some(1)).await.unwrap();
        }
    };
    let (prompted, ()) = tokio::join!(client.prompt(&talk, "next", &next), come_back);
    prompted.unwrap();
    assert_eq!(text(&client.end_of(&talk, "next").await), "Here.");
    client.assert_up_to_date(&rig, &talk).await;
}

/// A session is closed when nobody needs it. If it's imported again after that, those who come
/// back later still have to learn what's new.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_was_away_learns_what_an_import_has_changed() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut log = new_log(&copilot, &rig, 1);
    log.prompt("One");
    rig.start_host_with(&[(LINGER, "100")]);
    let client = rig.client().await;
    let proxy = Proxy::new(&rig).await;
    let mut away = Follower::connect(proxy.options()).await;
    let talk = talk_of(&log);
    away.open_all(&talk).await;
    proxy.close();
    until_closed(&rig).await;
    log.prompt("Two");
    assert_eq!(client.import(false).await.updated, 1);
    proxy.open();
    let has_both = |it: &Follower| {
        let chat = it.mirror.chats.get(&talk.chat)?;
        (prompts(chat) == ["One", "Two"]).then_some(())
    };
    away.until("what's new", has_both).await;
    away.assert_up_to_date(&rig, &talk).await;
}

async fn until_closed(rig: &Rig) {
    let is_closed = async || rig.log().contains("closed a session").then_some(());
    eventually("the end of the session", is_closed).await;
}

/// Clients have already seen the end of a session when its import fails. If another one works
/// later, everybody gets the rest, wherever they were in the meantime.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_import_can_work_later() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    let mut log = new_log(&copilot, &rig, 1);
    write_a_lot(&mut log);
    log.prompt("Hi");
    rig.start_host();
    let mut client = rig.client().await;
    let proxy = Proxy::new(&rig).await;
    let mut away = Follower::connect(proxy.options()).await;
    let talk = talk_of(&log);
    // Nothing can be saved there.
    let obstacle = rig.file_of(&talk);
    fs::create_dir_all(&obstacle).unwrap();
    for client in [&mut client, &mut away] {
        client.open(&talk, Some(1)).await;
        assert!(client.is_coming(&talk));
    }
    proxy.close();
    let problem = |it: &Follower| extra(it.session(&talk).meta.as_ref()).import?.problem;
    let problem = client.until("the problem", problem).await;
    assert!(problem.contains("couldn't be imported"), "{problem}");
    assert!(client.is_coming(&talk) && client.chat(&talk).activity.is_none());

    fs::remove_dir(&obstacle).unwrap();
    assert_eq!(client.import(true).await.new, 1);
    client.until_imported(&talk).await;
    client.assert_up_to_date(&rig, &talk).await;
    proxy.open();
    away.until_imported(&talk).await;
    away.assert_up_to_date(&rig, &talk).await;
}

/// What's new in Copilot goes into another session. While that one is imported, the user can go on
/// with this one.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_goes_on_in_sepulkit_never_waits_for_copilot() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut log = new_log(&copilot, &rig, 1);
    log.prompt("One");
    rig.start_host_with(&[(LINGER, "100")]);
    let mut client = rig.client().await;
    let talk = talk_of(&log);
    client.open_all(&talk).await;
    client.ask(&talk, "Two").await;
    client.client.unsubscribe(&talk.chat);
    client.client.unsubscribe(&talk.session);
    until_closed(&rig).await;

    write_a_lot(&mut log);
    let other = rig.client().await;
    let import = tokio::spawn(async move { other.import(true).await });
    let begins = |it: &Follower| it.mirror.host.as_ref()?.importing;
    client.until("the import", begins).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    client.open(&talk, None).await;
    assert!(!client.is_coming(&talk));
    assert_eq!(prompts(client.chat(&talk)), ["One", "Two"]);
    client.ask(&talk, "Three").await;
    let report = import.await.unwrap();
    assert_eq!((report.sessions, report.updated), (1, 1));
    assert_eq!(client.list().await.len(), 2);
}

/// Copilot goes on writing while Sepulkit reads. What clients have seen by then isn't the end.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_can_grow_while_its_imported() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    let mut log = new_log(&copilot, &rig, 1);
    write_a_lot(&mut log);
    log.prompt("Wait");
    log.call("wait", "powershell", json!({ "command": "sleep 1" }));
    rig.start_host();
    let mut client = rig.client().await;
    let talk = talk_of(&log);
    client.open(&talk, Some(3)).await;
    let early = client.chat(&talk).clone();
    assert!(client.is_coming(&talk));
    // How many come with it depends on how fast the computer can read.
    let wait = early.turns.last().unwrap();
    assert_eq!(wait.message.text, "Wait");
    // Copilot is still at work on it, so nothing has failed.
    assert_eq!(wait.state, TurnState::Cancelled);
    assert!(!SessionStatus(early.status).contains(SessionStatus::Error));
    let ToolCallState::Completed(call) = first_call(wait) else {
        panic!("{wait:?}");
    };
    let call: CallExtra = extension::from_meta(call.meta.as_ref()).unwrap();
    assert_eq!(call.end, Some(CallEnding::Unfinished));
    let Some(ResponsePart::SystemNotification(note)) = wait.response_parts.last() else {
        panic!("{wait:?}");
    };
    let about = extension::from_meta(note.meta.as_ref());
    assert_eq!(about, Some(NoteExtra::Unfinished));
    log.result("wait", "Done.");
    log.reply("I've waited.");
    log.prompt("Once more");
    log.add("session.error", json!({ "message": "No power." }));
    client.until_imported(&talk).await;
    client.assert_up_to_date(&rig, &talk).await;
    let chat = client.chat(&talk);
    let last = &chat.turns[chat.turns.len() - 2..];
    assert_eq!(last[0].id, wait.id);
    assert_eq!(text(&last[0]), "I've waited.");
    assert_eq!(last[1].message.text, "Once more");
    assert!(SessionStatus(chat.status).contains(SessionStatus::Error));

    // Somebody has it open, and there's more once again.
    log.prompt("Are you there?");
    log.reply("Yes.");
    client.import(false).await;
    client
        .until("the new turn", |it| {
            let last = it.chat(&talk).turns.last()?;
            (last.message.text == "Are you there?").then_some(())
        })
        .await;
    assert_eq!(client.chat(&talk).turns.len(), 20);
    client.assert_up_to_date(&rig, &talk).await;

    // And once nobody looks, whoever comes back gets everything, too.
    client.client.unsubscribe(&talk.chat);
    client.client.unsubscribe(&talk.session);
    log.prompt("Bye");
    let mut late = rig.client().await;
    let start = Instant::now();
    loop {
        // The host may not have heard yet that the other one has gone.
        late.open(&talk, Some(1)).await;
        if prompts(late.chat(&talk)) == ["Bye"] {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(60));
        late.client.unsubscribe(&talk.chat);
        late.client.unsubscribe(&talk.session);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_session_never_comes_back() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    let logs = [1, 2, 3, 4].map(|number| {
        let mut log = new_log(&copilot, &rig, number);
        if number == 3 {
            write_a_lot(&mut log);
        }
        log.prompt("Hi");
        log
    });
    let talks = logs.each_ref().map(talk_of);
    rig.start_host();
    let mut client = rig.client().await;
    let mut other = rig.client().await;
    assert_eq!(client.list().await.len(), 4);
    // One was never imported, one is, and one is on its way.
    client.open_all(&talks[1]).await;
    client.open(&talks[2], Some(1)).await;
    assert!(client.is_coming(&talks[2]));
    for talk in &talks[..3] {
        client.delete(talk).await.unwrap();
        let is_gone =
            |event: &Event| matches!(event, Event::SessionRemoved(it) if *it == talk.session);
        let is_gone = |it: &Follower| it.events.iter().any(is_gone).then_some(());
        other.until("the end of the session", is_gone).await;
        assert!(client.delete(talk).await.is_err(), "there's nothing left");
    }
    let is_only_the_last = |list: Vec<SessionSummary>| {
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].resource, talks[3].session);
    };
    is_only_the_last(client.list().await);
    assert_eq!(client.import(true).await.sessions, 1);
    is_only_the_last(client.list().await);
    let count = |it: &Follower| it.mirror.root.as_ref()?.active_sessions;
    client
        .until("the new count", |it| (count(it) == Some(1)).then_some(()))
        .await;

    rig.kill_host();
    rig.start_host();
    let client = rig.client().await;
    is_only_the_last(client.list().await);
    assert_eq!(client.import(true).await.sessions, 1);
    is_only_the_last(client.list().await);
}

/// Both are normal for old sessions: models come and go, and worktrees get deleted.
#[tokio::test(flavor = "multi_thread")]
async fn the_choice_of_a_long_context_comes_from_copilot() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    // In the newest one, nobody has chosen anything.
    let tiers = [json!("default"), json!("long_context"), Value::Null];
    let logs: Vec<Log> = (1..)
        .zip(tiers)
        .map(|(number, tier)| {
            let mut log = new_log(&copilot, &rig, number);
            let choice = json!({ "newModel": "scripted-large", "contextTier": tier });
            log.add("session.model_change", choice);
            log.prompt("Hi");
            log.reply("Hello.");
            log
        })
        .collect();
    rig.start_host();
    let mut client = rig.client().await;
    let next = |it: &Follower| {
        let model = it.mirror.host.as_ref()?.model.as_ref()?;
        context_of(model).map(str::to_owned)
    };
    let is_long = |it: &Follower| (next(it)? == LONG_CONTEXT).then_some(());
    client.until("the choice from Copilot", is_long).await;
    let new = client.new_session(&rig).await;
    assert_eq!(client.context(&new).as_deref(), Some(LONG_CONTEXT));

    // Sessions keep theirs. If there's none, it's the same as for new ones.
    let expected = [DEFAULT_CONTEXT, LONG_CONTEXT, LONG_CONTEXT];
    for (log, expected) in logs.iter().zip(expected) {
        let talk = talk_of(log);
        client.open_all(&talk).await;
        assert_eq!(client.context(&talk).as_deref(), Some(expected));
        client.ask(&talk, &prompt("Go on", &[say("Yes.")])).await;
        assert_eq!(client.context(&talk).as_deref(), Some(expected));
    }

    // Once the user has chosen in Sepulkit, Copilot doesn't count any more.
    let choice = with_context(select_model("scripted-large", None), DEFAULT_CONTEXT);
    client.use_model(HOST, json!(choice)).await.unwrap();
    assert_eq!(client.context(&new).as_deref(), Some(LONG_CONTEXT));
    rig.kill_host();
    rig.start_host();
    let mut client = rig.client().await;
    // After this, the host has looked at Copilot's sessions again.
    client.import(true).await;
    let choice = client.until("the choice for new sessions", next).await;
    assert_eq!(choice, DEFAULT_CONTEXT);
    let new = client.new_session(&rig).await;
    assert_eq!(client.context(&new).as_deref(), Some(DEFAULT_CONTEXT));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_without_its_model_and_its_folder_can_go_on() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let gone = rig.project().join("gone");
    // Nobody knows where the second one has worked. It was put away, too.
    let folders = [format!("cwd: {}\n", gone.display()), String::new()];
    let logs = [1, 2].map(|number| {
        let mut log = new_log(&copilot, &rig, number);
        let about = format!("{}name: Old", folders[number as usize - 1]);
        fs::write(log.folder.join("workspace.yaml"), about).unwrap();
        log.add("session.model_change", json!({ "newModel": "retired" }));
        log.model = "retired";
        log.prompt("Hi");
        log.reply("Hello.");
        log
    });
    let sql = format!(
        "INSERT INTO sessions VALUES ('{}', 'Old', '2026-01-01T00:00:00Z')",
        logs[1].id
    );
    copilot.database().execute_batch(&sql).unwrap();
    rig.start_host();
    for (log, is_archived) in logs.iter().zip([false, true]) {
        go_on_elsewhere(&rig, &talk_of(log), &gone, is_archived).await;
    }
}

/// An import can name any folder. Windows would sign in on another computer as soon as anyone looks, so
/// nobody does before the user wants to work there.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn a_session_from_another_computer_can_be_read_without_going_there() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut log = new_log(&copilot, &rig, 1);
    // It's this one, and it has nothing with that name.
    let about = "cwd: \\\\localhost\\sepulkit-none\\shop\nname: Old";
    fs::write(log.folder.join("workspace.yaml"), about).unwrap();
    log.prompt("Hi");
    log.reply("Hello.");
    rig.start_host();
    let talk = talk_of(&log);
    let mut client = rig.client().await;
    client.open_all(&talk).await;
    let is_missing = |it: &Follower| extra(it.session(&talk).meta.as_ref()).folder_missing;
    assert!(!is_missing(&client), "somebody has looked");
    client.prompt(&talk, "1", "Go on").await.unwrap();
    client
        .until("the missing folder", |it| is_missing(it).then_some(()))
        .await;
}

async fn go_on_elsewhere(rig: &Rig, talk: &Talk, gone: &Path, was_archived: bool) {
    let mut client = rig.client().await;
    client.open_all(talk).await;
    let is_archived =
        |it: &Follower| SessionStatus(it.session(talk).status).contains(SessionStatus::IsArchived);
    assert_eq!(is_archived(&client), was_archived);
    let flags = |it: &Follower| {
        let extra = extra(it.session(talk).meta.as_ref());
        (extra.model_missing, extra.folder_missing)
    };
    client
        .until("both problems", |it| {
            (flags(it) == (true, true)).then_some(())
        })
        .await;

    let refused = client.prompt(talk, "1", "Go on").await.unwrap_err();
    assert!(refused.to_string().contains("\"retired\""), "{refused}");
    let params = json!({
        "channel": talk.chat,
        "model": select_model("scripted-small", None),
    });
    let chosen = client.client.request::<Value>(extension::USE_MODEL, params);
    chosen.await.unwrap();
    // Nobody chooses a model for something that's over.
    let is_back = |it: &Follower| (!is_archived(it)).then_some(());
    client.until("the session in the list", is_back).await;

    let move_to = async |folder: &Path| {
        let params = json!({ "channel": talk.session, "folder": files::uri(folder) });
        let moved = client
            .client
            .request::<Value>(extension::MOVE_SESSION, params);
        moved.await
    };
    assert!(move_to(gone).await.is_err());
    let new = rig.project().join(format!("new-{was_archived}"));
    fs::create_dir(&new).unwrap();
    fs::write(new.join("AGENTS.md"), "Be brief.").unwrap();
    move_to(&new).await.unwrap();
    assert_eq!(move_to(&new).await.unwrap()["already"], true);
    client
        .until("no problems", |it| {
            (flags(it) == (false, false)).then_some(())
        })
        .await;
    let expected = files::uri(&files::real_path(&new).unwrap());
    let session = client.session(talk);
    assert_eq!(session.working_directories, Some(vec![expected.clone()]));
    let list = client.list().await;
    let listed = list.iter().find(|it| it.resource == talk.session).unwrap();
    assert_eq!(listed.working_directories, Some(vec![expected.clone()]));
    // The new folder is in the repository of the project.
    let repository = files::uri(&files::real_path(&rig.project()).unwrap());
    assert_eq!(listed.project.as_ref().unwrap().uri, repository);
    let told = |event: &Event| match event {
        Event::SessionChanged { session, changes } => {
            *session == talk.session && changes.working_directories == Some(vec![expected.clone()])
        }
        _ => false,
    };
    let is_told = |it: &Follower| it.events.iter().any(told).then_some(());
    client.until("the new folder in the list", is_told).await;

    let answer = client.ask(talk, &prompt("Go on", &[say("Yes.")])).await;
    assert_eq!(text(&answer), "Yes.");
    assert_eq!(rig.requests().last().unwrap().model, "scripted-small");
    client.assert_up_to_date(rig, talk).await;
}

/// A prompt for which the agent has asked another one, "The one who looks".
pub fn ask_an_agent(log: &mut Log) {
    log.prompt("Ask somebody");
    log.call("1", "task", json!({ "prompt": "Look." }));
    let started = json!({ "toolCallId": "1", "agentDescription": "The one who looks" });
    log.add_for("a", "subagent.started", started);
    log.add_for(
        "a",
        "user.message",
        json!({ "content": "Look.", "source": "agent-main" }),
    );
    let request = json!({ "toolCallId": "2", "name": "view", "arguments": { "path": "a" } });
    let calls = json!({ "content": "I'll look.", "toolRequests": [request] });
    log.add_for("a", "assistant.message", calls);
    let result = json!({ "content": "long ".repeat(10_000) });
    log.add_for(
        "a",
        "tool.execution_complete",
        json!({ "toolCallId": "2", "success": true, "result": result }),
    );
    log.add_for("a", "assistant.message", json!({ "content": "I see." }));
    log.add_for("a", "subagent.completed", json!({ "toolCallId": "1" }));
    log.result("1", "I see.");
    log.reply("They see.");
}

/// Everyone can read what they did, but nobody can talk to them.
#[tokio::test(flavor = "multi_thread")]
async fn sub_agents_have_chats_of_their_own() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut log = new_log(&copilot, &rig, 1);
    ask_an_agent(&mut log);
    rig.start_host();
    let mut client = rig.client().await;
    let talk = talk_of(&log);
    client.open_all(&talk).await;

    let [main, agent] = &client.session(&talk).chats[..] else {
        panic!("{:?}", client.session(&talk).chats);
    };
    assert_eq!(main.resource, talk.chat);
    let agent = agent.clone();
    assert_eq!(agent.title, "The one who looks");
    assert_eq!(agent.interactivity, Some(ChatInteractivity::ReadOnly));
    let ToolCallState::Completed(call) = first_call(&client.chat(&talk).turns[0]) else {
        panic!("the call has ended");
    };
    let origin = ChatOrigin::Tool {
        chat: talk.chat.clone(),
        tool_call_id: call.tool_call_id.clone(),
    };
    assert_eq!(agent.origin, Some(origin));

    let theirs = Talk {
        session: talk.session.clone(),
        chat: agent.resource.clone(),
    };
    client.open(&theirs, None).await;
    let chat = client.chat(&theirs);
    assert_eq!(
        (prompts(chat), chat.turns_next_cursor.as_ref()),
        (vec!["Look."], None)
    );
    assert_eq!(text(&chat.turns[0]), "I'll look.|I see.");
    assert_eq!(chat.origin, agent.origin);
    let message = &chat.turns[0].message;
    assert_eq!(json!(message.origin.kind), "agent");
    assert_eq!(
        extension::from_meta::<MessageExtra>(message.meta.as_ref()),
        None
    );
    let output = json!({ "channel": "ahp-root://", "uri": large_output(&chat.turns[0]) });
    let output: Value = client.client.request("resourceRead", output).await.unwrap();
    assert_eq!(output["data"].as_str().unwrap().len(), 50_000);
    assert!(client.prompt(&theirs, "1", "Hi").await.is_err());
    let nobody = agent.resource.replace(|c: char| c.is_ascii_digit(), "0");
    assert!(client.client.subscribe(&nobody, None).await.is_err());

    // If they have done more by now, everyone who has them open sees that.
    log.add_for(
        "a",
        "user.message",
        json!({ "content": "Look again.", "source": "agent-main" }),
    );
    log.add_for(
        "a",
        "assistant.message",
        json!({ "content": "Still there." }),
    );
    client.import(false).await;
    client
        .until("the rest of their work", |it| {
            (prompts(it.mirror.chats.get(&theirs.chat)?) == ["Look.", "Look again."]).then_some(())
        })
        .await;
}

fn first_call(turn: &Turn) -> &ToolCallState {
    calls(&turn.response_parts).next().unwrap()
}

/// If the user wants that, it happens by itself, and nobody has to wait for it. It also doesn't need
/// their temporary folder, and leaves nothing there.
#[tokio::test(flavor = "multi_thread")]
async fn everything_is_imported_in_the_background() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut logs = [1, 2, 3, 4, 5].map(|number| {
        let mut log = new_log(&copilot, &rig, number);
        write_a_lot(&mut log);
        log
    });
    let nowhere = rig.project().join("nowhere");
    let nowhere = nowhere.to_str().unwrap();
    rig.start_host_with(&["TEMP", "TMP", "TMPDIR"].map(|name| (name, nowhere)));
    let mut client = rig.client().await;
    let own = client.new_session(&rig).await;
    let left = |it: &Follower| it.mirror.host.as_ref()?.importing;
    client.until("the import", left).await;
    for number in 0..20 {
        let answer = prompt(&format!("Prompt {number}"), &[say("Done.")]);
        assert_eq!(text(&client.ask(&own, &answer).await), "Done.");
    }
    assert!(left(&client).is_some(), "it's still going on");
    // Whoever wants one of them comes first.
    let last = talk_of(&logs[0]);
    client.open(&last, Some(1)).await;
    client.until_imported(&last).await;
    assert!(left(&client).is_some(), "the others aren't done yet");
    assert!(!trusts_the_store(&rig));
    client
        .until("the end of the import", |it| {
            left(it).is_none().then_some(())
        })
        .await;
    assert!(trusts_the_store(&rig));
    let list = client.list().await;
    let is_here = |log: &Log| {
        let session = talk_of(log).session;
        let summary = list.iter().find(|it| it.resource == session).unwrap();
        !import_of(summary).is_coming
    };
    assert!(logs.iter().all(is_here));
    // Those who already had the list were told.
    let told = client.events.iter().filter_map(|event| match event {
        Event::SessionChanged { session, changes } => {
            let import = extra(changes.meta.as_ref()).import?;
            (!import.is_coming).then_some(session)
        }
        _ => None,
    });
    assert_eq!(told.collect::<HashSet<_>>().len(), 5);

    // The next time, only what's new.
    logs[1].prompt("One more");
    let report = client.import(false).await;
    assert_eq!((report.updated, report.problems), (1, vec![]));
}

/// One bad session never affects the others, and the user learns why it's missing.
#[tokio::test(flavor = "multi_thread")]
async fn what_cant_be_imported_is_explained() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut good = new_log(&copilot, &rig, 1);
    good.prompt("Hi");
    let [bad, unwanted] = [2, 3].map(|number| {
        let log = new_log(&copilot, &rig, number);
        // It looks as if there was a prompt, but there's none.
        log.raw("{\"type\":\"x\",\"data\":\"\\\"user.message\\\" \",\"id\":\"1\"}\n");
        log.raw("{\"type\":\"session.title\",\"data\":{\"like\":\"user.message\"}}\n");
        log
    });
    rig.start_host();
    let mut client = rig.client().await;
    let report = client.import(true).await;
    assert_eq!((report.sessions, report.problems.len()), (3, 2));
    client.delete(&talk_of(&unwanted)).await.unwrap();
    let report = client.import(true).await;
    assert_eq!((report.sessions, report.problems.len()), (2, 1));
    let problem = &report.problems[0];
    let talk = talk_of(&bad);
    assert_eq!(problem.session.as_ref(), Some(&talk.session));
    let list = client.list().await;
    let listed = list.iter().find(|it| it.resource == talk.session).unwrap();
    assert_eq!(import_of(listed).problem.as_ref(), Some(&problem.problem));
    let refused = client.client.subscribe(&talk.session, None).await;
    let refused = refused.unwrap_err().to_string();
    assert!(refused.contains(&problem.problem), "{refused}");
    client.open_all(&talk_of(&good)).await;
    assert_eq!(prompts(client.chat(&talk_of(&good))), ["Hi"]);

    // It's worth another try as soon as Copilot has written something.
    let mut bad = bad;
    bad.prompt("After all");
    let is_there = async || client.client.subscribe(&talk.session, None).await.ok();
    eventually("the session", is_there).await;
}

/// The host dies again and again while it imports. In the end, everything is there once.
#[tokio::test(flavor = "multi_thread")]
async fn killing_the_host_while_it_imports_does_no_harm() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let logs = [1, 2, 3, 4, 5, 6].map(|number| {
        let mut log = new_log(&copilot, &rig, number);
        if number % 2 == 0 {
            write_a_lot(&mut log);
        }
        log.prompt("The last one");
        log.reply("Done.");
        log
    });
    let opened = talk_of(&logs[1]);
    let mut random: u64 = 5;
    for _ in 0..12 {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        rig.start_host();
        let mut client = rig.client().await;
        let list = client.list().await;
        assert_eq!(list.len(), logs.len(), "each is there once");
        if random >> 63 == 0 {
            // Somebody opens one of them in the middle of that.
            client.open(&opened, Some(1)).await;
            assert_eq!(prompts(client.chat(&opened)), ["The last one"]);
        }
        tokio::time::sleep(Duration::from_millis((random >> 33) % 1_500)).await;
        rig.kill_host();
    }
    rig.start_host();
    let mut client = rig.client().await;
    let report = client.import(true).await;
    assert_eq!((report.sessions, report.problems.len()), (6, 0));
    assert_eq!(client.list().await.len(), logs.len());
    for log in &logs {
        let talk = talk_of(log);
        client.open_all(&talk).await;
        let turns = &client.chat(&talk).turns;
        assert_eq!(turns.last().unwrap().message.text, "The last one");
        assert!(turns.len() == 1 || turns.len() == 21, "{}", turns.len());
    }
    let answer = client.ask(&opened, &prompt("Go on", &[say("Yes.")])).await;
    assert_eq!(text(&answer), "Yes.");
}
