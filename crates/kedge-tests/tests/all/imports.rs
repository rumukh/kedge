//! Sessions of GitHub Copilot, from a made-up folder of its own programs.

use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use ahp_types::state::{
    ChatInteractivity, ChatOrigin, ChatState, SessionStatus, SessionSummary, ToolCallState,
    ToolResultContent, Turn,
};
use kedge_link::{
    client::{Event, Failure},
    extension::{
        self, ImportClient, ImportExtra, ImportReport, MessageExtra, SessionExtra, select_model,
    },
    files,
};
use kedge_tests::script::{prompt, say};
use serde_json::{Value, json};
use tokio::time::timeout;

use crate::{
    copilot::{Copilot, Log},
    rig::{Follower, Rig, Talk, calls, eventually, text},
};

/// The setting. If it's off, a session is only imported when somebody opens it.
pub const ONLY_WHEN_OPENED: &str = "import_in_background";

/// A session of the CLI that worked in the folder of the project. The scripted model could go on
/// with it.
pub fn new_log(copilot: &Copilot, rig: &Rig, number: u128) -> Log {
    let mut log = copilot.session(number);
    log.model = "scripted-large";
    let folder = rig.project();
    let about = format!(
        "id: {}\ncwd: {}\nclient_name: github/cli\nname: Session {number}\n",
        log.id,
        folder.display()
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

fn talk_of(log: &Log) -> Talk {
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
    async fn open_all(&mut self, talk: &Talk) {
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
            let mut session = json!(it.session(talk));
            // AHP has no action that tells clients about these.
            session["status"].take();
            session["project"].take();
            session
        }
        /// The newest turns, and everything else.
        fn chat(it: &Follower, talk: &Talk) -> Value {
            let mut chat = it.chat(talk).clone();
            let old = chat.turns.len() - 1;
            chat.turns.drain(..old);
            chat.turns_next_cursor = None;
            json!(chat)
        }
        let mut late = rig.client().await;
        late.open(talk, Some(1)).await;
        let start = Instant::now();
        while chat(self, talk) != chat(&late, talk) || session(self, talk) != session(&late, talk) {
            if start.elapsed() > Duration::from_secs(20) {
                assert_eq!(chat(self, talk), chat(&late, talk));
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
    let mut logs = [1, 2, 3].map(|number| new_log(&copilot, &rig, number));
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
    rig.start_host();
    let mut client = rig.client().await;
    let own = client.new_session(&rig).await;

    let list = client.list().await;
    let find = |talk: &Talk| list.iter().find(|it| it.resource == talk.session).unwrap();
    assert_eq!(list.len(), 4);
    let [first, second, third] = logs.each_ref().map(|log| find(&talk_of(log)));
    assert_eq!(
        [first, second, third].map(|it| it.title.as_str()),
        ["Session 1", "From the app", "Session from Copilot"]
    );
    let folder = files::uri(&rig.project());
    assert_eq!(first.working_directories, Some(vec![folder.clone()]));
    assert_eq!(first.project.as_ref().unwrap().uri, folder);
    assert_eq!(third.working_directories, None);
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
    let root = client.mirror.root.as_ref().unwrap();
    assert_eq!(root.active_sessions, Some(4));

    // Only the one that somebody opens gets into Kedge.
    client.open_all(&talk_of(&logs[0])).await;
    let list = client.list().await;
    let find = |log: &Log| {
        let session = talk_of(log).session;
        list.iter().find(|it| it.resource == session).unwrap()
    };
    assert!(!import_of(find(&logs[0])).is_coming);
    assert!(import_of(find(&logs[1])).is_coming);
    assert_eq!((list.len(), client.import(false).await.new), (4, 0));
    let report = client.import(true).await;
    assert_eq!((report.sessions, report.new, report.updated), (3, 2, 0));
    assert_eq!(report.problems, []);
    let list = client.list().await;
    let coming = list.iter().filter(|it| {
        let import = extra(it.meta.as_ref()).import;
        import.is_some_and(|import| import.is_coming)
    });
    assert_eq!((list.len(), coming.count()), (4, 0));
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
    assert_eq!(chat.turns.len(), 23);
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
}

/// Copilot goes on writing while Kedge reads. What clients have seen by then isn't the end.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_can_grow_while_its_imported() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    let mut log = new_log(&copilot, &rig, 1);
    write_a_lot(&mut log);
    log.prompt("Wait");
    rig.start_host();
    let mut client = rig.client().await;
    let talk = talk_of(&log);
    client.open(&talk, Some(3)).await;
    let early = client.chat(&talk).clone();
    assert!(client.is_coming(&talk));
    assert_eq!(early.turns[2].message.text, "Wait");
    log.reply("I've waited.");
    log.prompt("Once more");
    log.add("session.error", json!({ "message": "No power." }));
    client.until_imported(&talk).await;
    client.assert_up_to_date(&rig, &talk).await;
    let chat = client.chat(&talk);
    let last = &chat.turns[chat.turns.len() - 2..];
    assert_eq!(last[0].id, early.turns[2].id);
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
async fn a_session_without_its_model_and_its_folder_can_go_on() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut log = new_log(&copilot, &rig, 1);
    let folder = rig.project().join("gone");
    fs::write(
        log.folder.join("workspace.yaml"),
        format!("cwd: {}\nname: Old", folder.display()),
    )
    .unwrap();
    log.add("session.model_change", json!({ "newModel": "retired" }));
    log.model = "retired";
    log.prompt("Hi");
    log.reply("Hello.");
    rig.start_host();
    let mut client = rig.client().await;
    let talk = talk_of(&log);
    client.open_all(&talk).await;
    let flags = |it: &Follower| {
        let extra = extra(it.session(&talk).meta.as_ref());
        (extra.model_missing, extra.folder_missing)
    };
    client
        .until("both problems", |it| {
            (flags(it) == (true, true)).then_some(())
        })
        .await;

    let refused = client.prompt(&talk, "1", "Go on").await.unwrap_err();
    assert!(refused.to_string().contains("\"retired\""), "{refused}");
    let params = json!({
        "channel": talk.chat,
        "model": select_model("scripted-small", None),
    });
    let chosen = client.client.request::<Value>(extension::USE_MODEL, params);
    chosen.await.unwrap();

    let move_to = async |folder: &Path| {
        let params = json!({ "channel": talk.session, "folder": files::uri(folder) });
        let moved = client
            .client
            .request::<Value>(extension::MOVE_SESSION, params);
        moved.await
    };
    assert!(move_to(&folder).await.is_err());
    let new = rig.project().join("new");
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
    let session = client.session(&talk);
    assert_eq!(session.working_directories, Some(vec![expected.clone()]));
    let list = client.list().await;
    assert_eq!(list[0].working_directories, Some(vec![expected.clone()]));
    // The new folder is in the repository of the project.
    let repository = files::uri(&files::real_path(&rig.project()).unwrap());
    assert_eq!(list[0].project.as_ref().unwrap().uri, repository);
    let told = |event: &Event| match event {
        Event::SessionChanged { changes, .. } => {
            changes.working_directories == Some(vec![expected.clone()])
        }
        _ => false,
    };
    let is_told = |it: &Follower| it.events.iter().any(told).then_some(());
    client.until("the new folder in the list", is_told).await;

    let answer = client.ask(&talk, &prompt("Go on", &[say("Yes.")])).await;
    assert_eq!(text(&answer), "Yes.");
    assert_eq!(rig.requests()[0].model, "scripted-small");
    client.assert_up_to_date(&rig, &talk).await;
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

/// It happens by itself, and nobody has to wait for it.
#[tokio::test(flavor = "multi_thread")]
async fn everything_is_imported_in_the_background() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let logs = [1, 2, 3, 4, 5].map(|number| {
        let mut log = new_log(&copilot, &rig, number);
        write_a_lot(&mut log);
        log
    });
    rig.start_host();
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
    client
        .until("the end of the import", |it| {
            left(it).is_none().then_some(())
        })
        .await;
    let list = client.list().await;
    let is_here = |log: &Log| {
        let session = talk_of(log).session;
        let summary = list.iter().find(|it| it.resource == session).unwrap();
        !import_of(summary).is_coming
    };
    assert!(logs.iter().all(is_here));
    // Those who already had the list were told.
    let told = client.events.iter().filter(|event| match event {
        Event::SessionChanged { changes, .. } => extra(changes.meta.as_ref())
            .import
            .is_some_and(|import| !import.is_coming),
        _ => false,
    });
    assert_eq!(told.count(), 5);
}

/// One bad session never affects the others, and the user learns why it's missing.
#[tokio::test(flavor = "multi_thread")]
async fn what_cant_be_imported_is_explained() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut good = new_log(&copilot, &rig, 1);
    good.prompt("Hi");
    let bad = new_log(&copilot, &rig, 2);
    // It looks as if there was a prompt, but there's none.
    bad.raw("{\"type\":\"x\",\"data\":\"\\\"user.message\\\" \",\"id\":\"1\"}\n");
    bad.raw("{\"type\":\"session.title\",\"data\":{\"like\":\"user.message\"}}\n");
    rig.start_host();
    let mut client = rig.client().await;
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
