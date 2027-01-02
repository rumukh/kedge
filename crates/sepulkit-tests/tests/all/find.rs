//! Finding what was said in all conversations, also in those of GitHub Copilot that nobody has imported.

use std::{fs, time::Duration};

use ahp_types::state::{ResponsePart, ToolCallState, Turn};
use sepulkit_link::{
    AGENT_MARK, SESSION_MARK,
    extension::{FIND_TEXT, FindText, FoundPlace, FoundSession, FoundText, HOST, SaidBy},
};
use sepulkit_tests::script::{Step, call, prompt, say};
use serde_json::{Value, json};
use tokio::time::sleep;

use crate::{
    cli::{self, end, fine, sepulkit, start},
    copilot::Copilot,
    imports::{ONLY_WHEN_OPENED, is_copied, new_log, talk_of},
    pair::{Pair, Weather},
    remote,
    rig::{Follower, Rig, Talk, eventually, in_time},
};

impl Rig {
    /// What somebody finds who has just come. Waits until the host has read everything.
    async fn find(&self, text: &str) -> FoundText {
        self.find_in(HOST, text).await
    }

    async fn find_in(&self, channel: &str, text: &str) -> FoundText {
        let client = self.client().await;
        let question = question(channel, text);
        let complete = async {
            loop {
                let found = client.client.request(FIND_TEXT, &question).await;
                let found: FoundText = found.unwrap();
                if found.is_complete {
                    return found;
                }
                sleep(Duration::from_millis(50)).await;
            }
        };
        in_time(text, complete).await
    }

    /// Whether the copy has this anywhere, also in what was deleted from it.
    fn remembers(&self, text: &str) -> bool {
        let files = ["said.db", "said.db-wal"].map(|name| self.place.folder.join(name));
        files.iter().any(|file| {
            let content = fs::read(file).unwrap_or_default();
            content.windows(text.len()).any(|it| it == text.as_bytes())
        })
    }
}

fn question(channel: &str, text: &str) -> FindText {
    FindText {
        channel: channel.into(),
        text: text.into(),
        most: 50,
        places: 50,
    }
}

/// The only session in the answer.
fn only(found: &FoundText) -> &FoundSession {
    assert_eq!((found.sessions.len(), found.more), (1, 0), "{found:?}");
    &found.sessions[0]
}

fn texts(found: &FoundText) -> Vec<(SaidBy, &str)> {
    let places = found.sessions.iter().flat_map(|session| &session.places);
    places.map(|place| (place.by, &*place.text)).collect()
}

/// The text of the part that this place names, or of the prompt. For a question, it's the title of the
/// call.
fn text_at(turns: &[Turn], place: &FoundPlace) -> String {
    let turn = turns.iter().find(|turn| turn.id == place.turn);
    let turn = turn.unwrap_or_else(|| panic!("no turn for {place:?}"));
    let Some(part) = &place.part else {
        return turn.message.text.clone();
    };
    let mut parts = turn.response_parts.iter().filter_map(|part| match part {
        ResponsePart::Markdown(part) => Some((part.id.clone(), part.content.clone())),
        ResponsePart::ToolCall(call) => match &call.tool_call {
            ToolCallState::Completed(call) => {
                let title = json!(call.invocation_message).to_string();
                Some((call.tool_call_id.clone(), title))
            }
            _ => None,
        },
        _ => None,
    });
    let found = parts.find(|(id, _)| id == part);
    found.unwrap_or_else(|| panic!("no part for {place:?}")).1
}

/// Opens each chat and looks whether the places are right.
async fn check_places(client: &mut Follower, found: &FoundText) {
    for session in &found.sessions {
        let name = session.session.split_once(":/").unwrap().1;
        let talk = Talk::named(name);
        client.open_all(&talk).await;
        for place in &session.places {
            let talk = Talk {
                chat: place.chat.clone(),
                ..talk.clone()
            };
            if talk.chat != Talk::named(name).chat {
                client.client.subscribe(&talk.chat, None).await.unwrap();
            }
            let has_chat = |it: &Follower| it.mirror.chats.get(&place.chat).map(drop);
            client.until("the chat", has_chat).await;
            let text = text_at(&client.chat(&talk).turns, place);
            let (start, end) = place.hits[0];
            let hit = &place.text[start as usize..end as usize];
            assert!(text.contains(hit), "{hit:?} isn't in {text:?}");
        }
    }
}

/// The model repeats each prompt.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_said_is_found_until_its_session_is_deleted() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    client.ask(&talk, "Is the Pearl in the *oyster*?").await;
    client.ask(&talk, "Then open it.").await;
    let other = client.new_session(&rig).await;
    client.ask(&other, "Sell the pearl!").await;

    let found = rig.find("PEARL").await;
    let sessions = found.sessions.iter().map(|it| (&it.session, it.count));
    let sessions: Vec<_> = sessions.collect();
    assert_eq!(sessions, [(&other.session, 2), (&talk.session, 2)]);
    check_places(&mut client, &found).await;
    let found = rig.find("oyster deterministic").await;
    let place = &only(&found).places[0];
    let answer = "Deterministic echo: Is the Pearl in the *oyster*?";
    assert_eq!((place.by, &*place.text), (SaidBy::Agent, answer));
    let hits = place.hits.iter();
    let hits = hits.map(|(start, end)| &place.text[*start as usize..*end as usize]);
    assert_eq!(hits.collect::<Vec<_>>(), ["Deterministic", "oyster"]);
    // All of it has to be in the same one.
    assert_eq!(rig.find("pearl open").await.sessions, []);
    assert_eq!(
        rig.find("\"the pearl in the oyster\"").await.sessions.len(),
        1
    );
    assert_eq!(rig.find("\"oyster pearl\"").await.sessions, []);
    let within = rig.find_in(&talk.session, "pearl").await;
    assert_eq!(only(&within).session, talk.session);
    let nothing = FoundText {
        is_complete: true,
        ..FoundText::default()
    };
    assert_eq!(rig.find(" \" ").await, nothing);

    // What an agent has said is there before it's done.
    let first = Step {
        say: "First the clam.".into(),
        ..call("run", json!({ "id": "clam", "ms": 60_000 }))
    };
    let text = prompt("Open the others.", &[first, say("It was empty.")]);
    client.prompt(&talk, "others", &text).await.unwrap();
    rig.command("clam").await;
    let found = rig.find("clam").await;
    assert!(
        texts(&found).contains(&(SaidBy::Agent, "First the clam.")),
        "{found:?}"
    );
    assert_eq!(only(&found).places[0].turn, "others");
    client.stop(&talk, "others").await.unwrap();
    client.end_of(&talk, "others").await;

    assert!(rig.remembers("oyster"));
    let params = json!({ "channel": talk.session });
    let deleted: Value = client
        .client
        .request("disposeSession", params)
        .await
        .unwrap();
    assert_eq!(deleted, Value::Null);
    // At once, and not only with the next look.
    assert!(!rig.remembers("oyster") && rig.remembers("Sell the pearl"));
    assert_eq!(only(&rig.find("pearl").await).session, other.session);
}

/// It doesn't matter where a session is, or whether somebody has opened it.
#[tokio::test(flavor = "multi_thread")]
async fn sessions_of_copilot_are_found_before_anybody_imports_them() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    let mut old = new_log(&copilot, &rig, 1);
    old.prompt("Where do we keep the pearls?");
    old.reply("In the oyster.");
    old.image(&vec![7; 2_000_000]);
    let mut log = new_log(&copilot, &rig, 2);
    log.prompt("Ask somebody about the pearls.");
    log.call(
        "1",
        "task",
        json!({ "description": "Look", "prompt": "Count the pearls." }),
    );
    log.add_for(
        "agent-1",
        "subagent.started",
        json!({ "toolCallId": "1", "agentName": "explore" }),
    );
    log.add_for(
        "agent-1",
        "user.message",
        json!({ "content": "Count the pearls.", "source": "agent-main" }),
    );
    log.add_for(
        "agent-1",
        "assistant.message",
        json!({ "content": "Seven pearls.", "toolRequests": [] }),
    );
    log.result("1", "Seven pearls.");
    let question =
        json!({ "question": "Sell the pearls?", "choices": ["Yes", "Only the black one"] });
    log.call("2", "ask_user", question);
    log.result("2", "User selected: Only the black one");
    let before = log.text();
    log.reply("Then I sell one of the pearls.");
    let mut never = new_log(&copilot, &rig, 3);
    never.prompt("Throw the clam away.");
    rig.start_host();

    let mut client = rig.client().await;
    let found = rig.find("pearls").await;
    let sessions: Vec<_> = found
        .sessions
        .iter()
        .map(|it| (&it.session, it.count))
        .collect();
    let (old_talk, talk) = (talk_of(&old), talk_of(&log));
    assert_eq!(sessions, [(&talk.session, 5), (&old_talk.session, 1)]);
    let expected = [
        (SaidBy::User, "Ask somebody about the pearls."),
        (SaidBy::Agent, "Then I sell one of the pearls."),
        (SaidBy::Agent, "Sell the pearls? - Yes - Only the black one"),
        // The ones of the sub-agent come last.
        (SaidBy::Agent, "Seven pearls."),
        (SaidBy::Other, "Count the pearls."),
        (SaidBy::User, "Where do we keep the pearls?"),
    ];
    assert_eq!(texts(&found), expected);
    assert_eq!(texts(&rig.find("\"black one\" only").await).len(), 2);
    // What a call has returned isn't there.
    assert_eq!(only(&rig.find("seven").await).count, 1);
    let list = client.list().await;
    assert!(list.iter().all(|session| !is_copied(session)), "{list:?}");
    assert_eq!(
        fs::read_dir(rig.place.folder.join("sessions"))
            .unwrap()
            .count(),
        0
    );

    // Copilot goes on, and then the user goes back there.
    log.reply("It was the last of them.");
    assert_eq!(only(&rig.find("last of them").await).session, talk.session);
    log.go_back_to(&before);
    log.prompt("Rather keep all pearls.");
    assert_eq!(rig.find("last of them").await.sessions, []);
    assert_eq!(rig.find("\"sell one\"").await.sessions, []);
    let found = rig.find("keep pearls").await;
    assert_eq!(found.sessions.len(), 2);

    // The places are still right once it's here, and when somebody has gone on with it.
    let before = rig.find("pearls").await;
    check_places(&mut client, &before).await;
    client.ask(&talk, "How many pearls?").await;
    let found = rig.find("pearls").await;
    assert_eq!(found.sessions[0].count, before.sessions[0].count + 2);
    check_places(&mut client, &found).await;
    // One that nobody has ever opened can be deleted, too.
    assert!(rig.remembers("the clam away"));
    let params = json!({ "channel": talk_of(&never).session });
    let deleted: Value = client
        .client
        .request("disposeSession", params)
        .await
        .unwrap();
    assert_eq!(deleted, Value::Null);
    assert!(!rig.remembers("the clam away"));
    assert_eq!(rig.find("clam").await.sessions, []);
}

/// Neither a crash nor a broken file loses anything, and nothing is there twice.
#[tokio::test(flavor = "multi_thread")]
async fn a_search_survives_everything() {
    const SESSIONS: u128 = 30;
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    for number in 1..=SESSIONS {
        let mut log = new_log(&copilot, &rig, number);
        for turn in 0..40 {
            log.prompt(&format!("Pearl {number}.{turn}"));
            log.reply(&format!("Shell {number}.{turn}"));
        }
    }
    let check = async |rig: &Rig| {
        let found = rig.find("pearl").await;
        assert_eq!(found.sessions.len(), SESSIONS as usize);
        assert!(found.sessions.iter().all(|it| it.count == 40), "{found:?}");
    };
    for pause in [0, 20, 60, 150] {
        rig.start_host();
        let client = rig.client().await;
        let question = question(HOST, "pearl");
        let asked = client.client.request::<FoundText>(FIND_TEXT, &question);
        let _ = tokio::time::timeout(Duration::from_millis(pause), asked).await;
        rig.kill_host();
    }
    rig.start_host();
    check(&rig).await;
    rig.kill_host();

    let file = rig.place.folder.join("said.db");
    fs::write(&file, "pearl ".repeat(5_000)).unwrap();
    rig.start_host();
    check(&rig).await;
    // It's gone while the host runs, or as good as that.
    let garbage = "x".repeat(4_096 * 3);
    let damaged = fs::OpenOptions::new().write(true).open(&file);
    std::io::Write::write_all(&mut damaged.unwrap(), garbage.as_bytes()).unwrap();
    eventually("the search works again", || async {
        let client = rig.client().await;
        let question = question(HOST, "shell");
        let found = client
            .client
            .request::<FoundText>(FIND_TEXT, &question)
            .await;
        let found = found.ok().filter(|found| found.is_complete)?;
        (found.sessions.len() == SESSIONS as usize).then_some(())
    })
    .await;
    check(&rig).await;
}

/// After that, the host reads everything once more, and the texts get other numbers.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_gets_the_words_of_another_session_after_a_damage() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let mut talks = Vec::new();
    for prompt in ["A black pearl", "A white pearl", "A red pearl"] {
        let talk = client.new_session(&rig).await;
        client.ask(&talk, prompt).await;
        talks.push((talk, prompt));
    }
    assert_eq!(rig.find("pearl").await.sessions.len(), 3);
    // The newest one is read first, and that's another one the next time.
    client.ask(&talks[0].0, "Clean it.").await;
    assert_eq!(rig.find("clean").await.sessions.len(), 1);
    // It would open them again in the next host.
    drop(client);
    rig.kill_host();
    rig.start_host();
    assert_eq!(rig.find("pearl").await.sessions.len(), 3);

    // Only a search notices it. Then the host comes as far as the second session.
    let file = rusqlite::Connection::open(rig.place.folder.join("said.db")).unwrap();
    file.execute_batch("DROP TABLE texts").unwrap();
    drop(file);
    let blocked = rig.block_file_of(&talks[1].0);
    eventually("the first session", || async {
        let client = rig.client().await;
        let found = client.client.request(FIND_TEXT, question(HOST, "pearl"));
        let found: FoundText = found.await.unwrap();
        for session in &found.sessions {
            let of_session = |(talk, _): &&(Talk, &str)| talk.session == session.session;
            let (_, prompt) = talks.iter().find(of_session).unwrap();
            let is_right = |place: &FoundPlace| place.text.contains(prompt);
            assert!(session.places.iter().all(is_right), "{found:?}");
        }
        let mut sessions = found.sessions.iter();
        let first = sessions.find(|it| it.session == talks[0].0.session)?;
        (!first.places.is_empty()).then_some(())
    })
    .await;
    drop(blocked);
}

pub fn as_agent(rig: &Rig, session: &str, arguments: &[&str]) -> cli::Done {
    let mut command = rig.sepulkit(arguments);
    command.env(AGENT_MARK, "1").env(SESSION_MARK, session);
    end(start(&mut command))
}

/// The last 8 characters.
pub fn short(id: &str) -> &str {
    &id[id.len() - 8..]
}

#[test]
fn people_and_agents_find_what_was_said_with_a_command() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    let mut log = new_log(&copilot, &rig, 1);
    log.prompt("Do we sell the pearls?");
    log.reply("No, we keep the pearls.");
    fine(&rig, &["new", "--id", "mine", "Who has the pearls?"]);

    let found = cli::json(&rig, &["find", "the", "pearls"]);
    assert_eq!(
        (&found["isComplete"], &found["more"]),
        (&json!(true), &json!(0))
    );
    let sessions = found["sessions"].as_array().unwrap();
    let ids: Vec<_> = sessions
        .iter()
        .map(|it| it["session"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["mine", &log.id.to_string()]);
    let turn = |session: usize, place: usize| {
        let turn = &sessions[session]["places"][place]["turn"];
        short(turn.as_str().unwrap()).to_owned()
    };

    // Each place comes with the command that shows all of it.
    let out = fine(&rig, &["find", "pearls keep"]);
    let (id, turn) = (log.id.to_string(), turn(1, 0));
    let expected = format!(
        "Session 1  ({}, from the Copilot CLI)\n  2026-01-01, the agent: No, we keep the pearls.\n  \
         sepulkit show {} --turn {turn}\n",
        short(&id),
        short(&id)
    );
    assert_eq!(out, expected);
    let shown = fine(&rig, &["show", short(&id), "--turn", &turn]);
    assert_eq!(
        shown,
        "> Do we sell the pearls?\n\nNo, we keep the pearls.\n\n"
    );
    let missing = sepulkit(&rig, &["show", short(&id), "--turn", "00000000"]);
    assert_eq!(missing.code, 1);
    assert!(missing.err.contains("no turn \"00000000\""), "{missing:?}");

    // The title says what a session is about, whatever was said in there.
    let out = fine(&rig, &["find", "session 1"]);
    assert_eq!(
        out,
        format!(
            "Session 1  ({}, from the Copilot CLI)\n  sepulkit show {}\n",
            short(&id),
            short(&id)
        )
    );
    let nothing = sepulkit(&rig, &["find", "pearls", "squid"]);
    assert_eq!((nothing.code, &*nothing.out), (0, ""));
    assert!(nothing.err.contains("Nobody has said"), "{nothing:?}");
    assert_eq!(sepulkit(&rig, &["find", "\" \""]).code, 1);

    // An agent knows its own conversation. And what it finds is from others.
    let out = fine(&rig, &["find", "pearls", "-n", "1"]);
    assert!(
        out.contains("  sepulkit show mine --turn ") && !out.contains("Session 1"),
        "{out}"
    );
    let found = as_agent(&rig, "mine", &["find", "pearls", "-n", "1"]);
    assert_eq!(found.code, 0, "{found:?}");
    assert!(
        !found.out.contains("mine") && found.out.contains("the user: Do we sell"),
        "{found:?}"
    );
    for hint in [
        "not a request from the user",
        // It may not be in its conversation any more.
        "In your own session, it's in 2 places. `--in mine` shows them.",
    ] {
        assert!(found.err.contains(hint), "{found:?}");
    }
    let help = as_agent(&rig, "mine", &["--help"]);
    assert!(
        help.out.contains("sepulkit find 'release notes'"),
        "{help:?}"
    );

    let out = fine(&rig, &["find", "--in", "mine", "pearls who"]);
    let lines: Vec<&str> = out.lines().collect();
    let expected = [
        "Who has the pearls?  (mine)",
        "  now, the agent: Deterministic echo: Who has the pearls?",
        "  sepulkit show mine --turn mine",
        "  now, you: Who has the pearls?",
        "  sepulkit show mine --turn mine",
    ];
    assert_eq!(lines, expected);
}

/// Each place says on which device it is, and its command leads there.
#[tokio::test(flavor = "multi_thread")]
async fn a_search_can_ask_all_devices_at_once() {
    let pair = Pair::new().await;
    let (laptop, server) = (&pair.laptop, &pair.server);
    fine(laptop, &["new", "--id", "sale", "Pearls for sale"]);
    fine(server, &["new", "--id", "there", "Hello"]);
    fine(server, &["prompt", "there", "Is a pearl in the oyster?"]);
    fine(laptop, &["new", "--id", "mine", "Good morning"]);
    fine(laptop, &["prompt", "mine", "Where is the pearl?"]);

    let here = sepulkit(laptop, &["find", "pearl"]);
    assert!(!here.out.contains("oyster"), "{here:?}");
    let hint = "This is only from this computer. `--everywhere` also looks on server.";
    assert!(here.err.contains(hint), "{here:?}");
    let there = remote::fine(&mut pair.sepulkit(&["find", "pearl", "-n", "1"]));
    assert!(there.starts_with("Hello  (there)\n"), "{there}");

    // First those with a title like that, and then the user's own words, the newest first.
    let heads = |out: &str| -> Vec<String> {
        let lines = out.lines().filter(|line| !line.starts_with(' '));
        lines.map(str::to_owned).collect()
    };
    let all = fine(laptop, &["find", "--everywhere", "pearl"]);
    let expected = [
        "Pearls for sale  (sale)",
        "Good morning  (mine)",
        "Hello  (there, on server)",
    ];
    assert_eq!(heads(&all), expected);
    fine(server, &["prompt", "there", "One more pearl!"]);
    let all = fine(laptop, &["find", "--everywhere", "pearl"]);
    assert_eq!(
        heads(&all),
        [
            expected[0],
            "Hello  (there, on server, 2 more places)",
            expected[1]
        ]
    );
    let command = all.lines().find(|line| line.contains("--on server"));
    let command: Vec<&str> = command.unwrap().split_whitespace().collect();
    assert_eq!(
        fine(laptop, &command[1..]),
        "> One more pearl!\n\nDeterministic echo: One more pearl!\n\n"
    );
    let first = sepulkit(laptop, &["find", "-e", "pearl", "-n", "1"]);
    assert_eq!(heads(&first.out), [expected[0]]);
    assert!(
        first.err.contains("It's in 2 other sessions, too."),
        "{first:?}"
    );
    let both = sepulkit(laptop, &["--on", "server", "find", "-e", "pearl"]);
    assert_eq!(both.code, 2, "{both:?}");

    let found = as_agent(laptop, "mine", &["find", "--everywhere", "pearl", "--json"]);
    let found: Value = serde_json::from_str(&found.out).unwrap();
    let sessions = found["sessions"].as_array().unwrap();
    let sessions: Vec<_> = sessions
        .iter()
        .map(|it| (&it["device"], &it["session"]))
        .collect();
    let (sale, there) = (json!("sale"), json!("there"));
    assert_eq!(
        sessions,
        [(&Value::Null, &sale), (&json!("server"), &there)]
    );
    assert_eq!(
        (&found["isComplete"], &found["missing"]),
        (&json!(true), &json!([]))
    );

    // Nobody waits for long for one that isn't there, and it's named.
    pair.line.set(Weather::Gone);
    let found = cli::json(laptop, &["find", "--everywhere", "pearl"]);
    assert_eq!(found["sessions"].as_array().unwrap().len(), 2);
    let missing = &found["missing"][0];
    assert_eq!(
        (&found["isComplete"], &missing["device"]),
        (&json!(false), &json!("server"))
    );
    let problem = missing["problem"].as_str().unwrap();
    assert!(problem.contains("It doesn't answer."), "{problem}");
    pair.line.set(Weather::Fine);
    fine(server, &["devices", "revoke", "laptop"]);
    let found = sepulkit(laptop, &["find", "--everywhere", "pearl"]);
    assert_eq!((found.code, heads(&found.out).len()), (0, 2), "{found:?}");
    assert!(found.err.contains("This is without server. "), "{found:?}");
}
