//! The store on a real disk.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use sepulkit_core::{
    agent::{
        Action, CallEnd, CallState, Decision, Delivery, Event, Input, Item, Limits, ModelChoice,
        Output, Prompt, Record, Refusal, Setup, Status, Taken, TurnEnd, Work,
    },
    id::{GrantId, PromptId, RequestId, SessionId},
    message::{
        AssistantMessage, AssistantPart, Author, Cost, Message, Part, StopReason, ToolCall, Usage,
        UserMessage,
    },
    model::{ModelError, ModelErrorKind, ModelRequest, ReplyEvent},
    time::Timestamp,
    tool::{CallCheck, ToolOutcome, ToolSpec},
};
use sepulkit_store::{Care, NewSession, Session, Spent, Store, StoreError};
use serde_json::json;
use tempfile::TempDir;
use uuid::Uuid;

const NOW: Timestamp = Timestamp(1_800_000_000_000);

fn setup() -> Setup {
    Setup {
        system: "You are Sepulkit.".into(),
        trust: Default::default(),
        tools: Arc::from([ToolSpec {
            name: "shell".into(),
            description: "Runs a command.".into(),
            parameters: json!({"type": "object"}),
        }]),
        earlier: Arc::default(),
        limits: Limits::default(),
    }
}

fn session_id(number: u128) -> SessionId {
    SessionId(Uuid::from_u128(number))
}

fn prompt_id(number: u128) -> PromptId {
    PromptId(Uuid::from_u128(number))
}

fn new_session(number: u128) -> NewSession {
    NewSession {
        id: session_id(number),
        title: format!("Session {number}"),
        folder: "somewhere".into(),
        model: ModelChoice::unknown("m"),
    }
}

/// Not the system's folder for temporary files, because that may be on a slow disk.
fn temporary_folder() -> TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

fn open(folder: &Path) -> Store {
    Store::open(folder, Duration::from_secs(5)).unwrap()
}

fn create(store: &Store, number: u128) -> Session {
    let mut session = store.create(new_session(number), setup(), NOW).unwrap();
    session.handle(NOW, Input::Release).unwrap();
    session
}

fn reopen(store: &Store, number: u128) -> (Session, Output) {
    store.session(session_id(number), setup(), NOW).unwrap()
}

fn prompt(number: u128, text: &str) -> Input {
    Input::Prompt(Prompt {
        id: prompt_id(number),
        message: UserMessage {
            author: Author::User,
            parts: vec![Part::Text(text.into())],
        },
        delivery: Delivery::Queue,
        model: None,
        extra: json!({"client": "a"}),
        work: None,
        from_agent: false,
        by: None,
        ended: None,
        silent: None,
        missing: None,
    })
}

fn the_request(output: &Output) -> (RequestId, ModelRequest) {
    let mut requests = output.actions.iter().filter_map(|action| match action {
        Action::Ask { id, request } => Some((*id, request.clone())),
        _ => None,
    });
    requests.next_back().expect("nobody asks the model")
}

fn the_call(output: &Output) -> Work {
    let mut calls = output.actions.iter().filter_map(|action| match action {
        Action::Check(work) | Action::Run(work) => Some(work.clone()),
        _ => None,
    });
    calls.next_back().expect("no call")
}

fn answer(session: &mut Session, request: RequestId, parts: Vec<AssistantPart>) -> Output {
    let event = ReplyEvent::Finished(Box::new(AssistantMessage {
        model: "m".into(),
        parts,
        native: None,
        stop: StopReason::EndTurn,
        usage: Some(Usage {
            input: 100,
            output: 10,
            ..Usage::default()
        }),
    }));
    let reply = Input::Reply { request, event };
    session.handle(NOW, reply).unwrap()
}

fn say(text: &str) -> Vec<AssistantPart> {
    vec![AssistantPart::Text(text.into())]
}

fn shell(arguments: &str) -> AssistantPart {
    AssistantPart::ToolCall(ToolCall {
        id: "0".into(),
        name: "shell".into(),
        arguments: arguments.into(),
    })
}

/// Starts the call that the agent wants to have checked.
fn start(session: &mut Session, output: &Output) -> Work {
    let call = the_call(output).call;
    let check = Ok(CallCheck {
        title: "Run it".into(),
        read_only: false,
        needs_approval: None,
        details: Default::default(),
    });
    let output = session.handle(NOW, Input::Checked { call, check });
    the_call(&output.unwrap())
}

fn end(session: &mut Session, work: &Work, text: &str) -> Output {
    let outcome = ToolOutcome {
        parts: vec![Part::Text(text.into())],
        details: json!({"exit_code": 0}),
        ..ToolOutcome::default()
    };
    let call = work.call;
    session.handle(NOW, Input::Ran { call, outcome }).unwrap()
}

/// Everything that's in a session, as any SQLite finds it.
fn rows(file: &Path) -> Vec<String> {
    let db = rusqlite::Connection::open(file).unwrap();
    let rows_of = |table| {
        let mut statement = db.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let columns = 0..statement.column_count();
        let rows = statement.query_map([], |row| {
            let values = columns
                .clone()
                .map(|at| row.get::<_, rusqlite::types::Value>(at));
            Ok(format!(
                "{table}: {:?}",
                values.collect::<Result<Vec<_>, _>>()?
            ))
        });
        rows.unwrap().map(Result::unwrap).collect::<Vec<_>>()
    };
    let tables = ["info", "log", "turns", "prompts", "calls", "blobs"];
    tables.into_iter().flat_map(rows_of).collect()
}

/// The next host was waiting when the last one ended, so that one hasn't tidied up. What it has saved is still in the logs
/// next to the files, and nobody knows what happens to each session first.
#[test]
fn whatever_was_left_in_a_log_belongs_to_its_session() {
    let folder = temporary_folder();
    let file = |number| {
        let name = format!("sessions/{}.db", session_id(number));
        folder.path().join(name)
    };
    let log = |file: &Path| PathBuf::from(format!("{}-wal", file.display()));
    let store = open(folder.path());
    let mut sessions: Vec<_> = (1..=4).map(|number| create(&store, number)).collect();
    for session in &mut sessions {
        let output = session.handle(NOW, prompt(1, "How are you?")).unwrap();
        answer(session, the_request(&output).0, say("Fine."));
        session.set_title("Another".into(), Care::Quick).unwrap();
    }
    let extensions = store.extensions().unwrap();
    let before = [1, 2, 3, 4].map(|number| rows(&file(number)));
    let infos = |store: &Store| {
        let listed = store.list().unwrap().into_iter();
        listed.map(|it| it.info).collect::<Vec<_>>()
    };
    let listed = infos(&store);
    store.leave_logs();
    drop((sessions, extensions, store));
    let others = ["index.db", "extensions.db"].map(|name| folder.path().join(name));
    for file in (1..=4).map(file).chain(others) {
        let size = fs::metadata(log(&file)).unwrap().len();
        assert!(size > 0, "{} was tidied up", file.display());
    }

    // Somebody goes back to an earlier version right after that, and it knows nothing about it.
    assert_eq!(rows(&file(1)), before[0]);

    let store = open(folder.path());
    assert_eq!(infos(&store), listed);
    let (mut session, _) = reopen(&store, 2);
    assert_eq!(rows(&file(2)), before[1]);
    // The host archives one like this.
    let archived = Some(json!(true));
    session.set_extra("archived", archived, Care::Sync).unwrap();
    let moved = session.move_to(NOW, "elsewhere".into(), setup(), BTreeMap::new());
    moved.unwrap();
    drop(session);
    assert!(!log(&file(2)).exists(), "nobody has tidied up");
    let info = store.read(session_id(2)).unwrap().info().unwrap();
    assert_eq!(info.folder, Path::new("elsewhere"));
    assert_eq!(info.extra["archived"], true);
    let after = rows(&file(2));
    let mut what_was_said = before[1].iter().filter(|row| row.starts_with("log"));
    assert!(what_was_said.all(|row| after.contains(row)), "{after:?}");

    store.delete(session_id(3)).unwrap();
    let name = session_id(3).to_string();
    let all = fs::read_dir(folder.path().join("sessions")).unwrap();
    let mut all = all.map(|it| it.unwrap().file_name().into_string().unwrap());
    assert_eq!(all.find(|it| it.starts_with(&name)), None);
    drop(create(&store, 3));
    let reader = store.read(session_id(3)).unwrap();
    assert_eq!(reader.info().unwrap().title, "Session 3");
    assert!(reader.heads(None, 9).unwrap().is_empty());

    // It doesn't matter how long nobody needs it.
    drop((reader, store));
    drop(open(folder.path()));
    assert_eq!(rows(&file(4)), before[3]);
}

/// Nobody has to read the outputs of all calls for that.
#[test]
fn what_was_said_is_read_from_any_place_on() {
    let folder = temporary_folder();
    let store = open(folder.path());
    let mut session = create(&store, 1);
    let output = session.handle(NOW, prompt(1, "Tidy up.")).unwrap();
    let mut parts = say("First I look around.");
    parts.push(shell(r#"{"command":"ls"}"#));
    let output = answer(&mut session, the_request(&output).0, parts);
    let listing = start(&mut session, &output);
    let output = end(&mut session, &listing, "a\nb");
    let mut parts = say("Now I delete a.");
    parts.push(shell(r#"{"command":"rm a"}"#));
    let output = answer(&mut session, the_request(&output).0, parts);
    let call = the_call(&output).call;
    let check = Ok(CallCheck {
        title: "Delete a".into(),
        read_only: false,
        needs_approval: Some("It can't be undone.".into()),
        details: Default::default(),
    });
    session.handle(NOW, Input::Checked { call, check }).unwrap();
    let message = Some("Rather move it.".into());
    let decision = Decision::Deny { message };
    let later = NOW + Duration::from_secs(60);
    let deny = Input::Decide { call, decision };
    let output = session.handle(later, deny).unwrap();
    answer(&mut session, the_request(&output).0, say("It's moved."));

    let reader = store.read(session_id(1)).unwrap();
    let read = |after, most| {
        let said = reader.said(after, most).unwrap();
        let texts = said.into_iter().map(|(number, entry)| {
            let text = match entry.record {
                Record::TurnStarted { message, .. } => format!("{:?}", message.parts),
                Record::Replied { reply, .. } => format!("{:?}", reply.parts[0]),
                Record::CallEnded(ended) => {
                    assert_eq!(
                        reader.end_of_call(call).unwrap(),
                        Some((later, ended.clone()))
                    );
                    ended.objection().unwrap().to_owned()
                }
                record => panic!("{record:?}"),
            };
            (number, text)
        });
        texts.collect::<Vec<_>>()
    };
    let all = read(0, 100);
    let texts: Vec<&str> = all.iter().map(|(_, text)| &**text).collect();
    let expected = [
        r#"[Text("Tidy up.")]"#,
        r#"Text("First I look around.")"#,
        r#"Text("Now I delete a.")"#,
        "Rather move it.",
        r#"Text("It's moved.")"#,
    ];
    assert_eq!(texts, expected);
    for (place, (number, _)) in all.iter().enumerate() {
        assert_eq!(read(*number, 100), all[place + 1..]);
        assert_eq!(read(number - 1, 1), [all[place].clone()]);
    }

    // It can also begin with a turn, and so much of its ID is enough.
    session.handle(later, prompt(0x1001, "And now?")).unwrap();
    let new = read(all.last().unwrap().0, 100);
    assert!(new.len() == 1 && new[0].1.contains("And now?"), "{new:?}");
    let (first, last) = (all[0].0, new[0].0);
    let starts = |end: &str| reader.starts_of_turns(end).unwrap();
    assert_eq!(starts("0001"), Some((first, first)));
    assert_eq!(starts("1001"), Some((last, last)));
    assert_eq!(starts("001"), Some((first, last)));
    assert_eq!((starts("2001"), starts("")), (None, None));
}

/// The sum of what's known and an estimate is an estimate. And it still says what was paid in dollars.
#[test]
fn the_sum_says_what_its_parts_were() {
    let folder = temporary_folder();
    let store = open(folder.path());
    let mut session = store.create(new_session(1), setup(), NOW).unwrap();
    session.handle(NOW, Input::Release).unwrap();
    let known = Cost::credits(500);
    let estimate = Cost {
        is_estimate: true,
        ..known
    };
    let mut expected = Cost::credits(0);
    for (number, cost) in (1..).zip([known, Cost::dollars(0.02), estimate, known]) {
        let output = session.handle(NOW, prompt(number, "go")).unwrap();
        let (request, _) = the_request(&output);
        let reply = AssistantMessage {
            model: "m".into(),
            parts: say("Done."),
            native: None,
            stop: StopReason::EndTurn,
            usage: Some(Usage {
                cost: Some(cost),
                ..Usage::default()
            }),
        };
        let event = ReplyEvent::Finished(Box::new(reply));
        session
            .handle(NOW, Input::Reply { request, event })
            .unwrap();
        let reader = store.read(session_id(1)).unwrap();
        expected = expected + cost;
        assert_eq!(reader.cost().unwrap().unwrap().all, expected);
        assert_eq!(reader.heads(None, 1).unwrap()[0].usage.cost, Some(cost));
    }
}

/// Nobody has done anything, so nothing changes but what the session has cost.
#[test]
fn keeping_a_conversation_in_the_cache_only_costs_something() {
    let dollars = |nanos| Cost {
        in_dollars: nanos,
        ..Cost::credits(nanos)
    };
    let used = |nanos| Usage {
        input: 60_000,
        cache_read: 60_000,
        output: 1,
        cost: Some(dollars(nanos)),
        ..Usage::default()
    };
    let folder = temporary_folder();
    let store = open(folder.path());
    let model = ModelChoice {
        cache_minutes: Some(60),
        cache_renews: true,
        ..ModelChoice::unknown("m")
    };
    let new = NewSession {
        model,
        ..new_session(1)
    };
    let mut session = store.create(new, setup(), NOW).unwrap();
    session.keeps_cache(true);
    session.handle(NOW, Input::Release).unwrap();
    let output = session.handle(NOW, prompt(1, "first")).unwrap();
    let reply = |request, nanos| Input::Reply {
        request,
        event: ReplyEvent::Finished(Box::new(AssistantMessage {
            model: "m".into(),
            parts: say("Done."),
            native: None,
            stop: StopReason::EndTurn,
            usage: Some(used(nanos)),
        })),
    };
    let (request, _) = the_request(&output);
    session.handle(NOW, reply(request, 500)).unwrap();
    let look = || {
        let reader = store.read(session_id(1)).unwrap();
        let turn = |number| reader.turn(prompt_id(number)).unwrap();
        (reader.heads(None, 9).unwrap(), turn(1), turn(2))
    };
    let spent = |all, kept| Spent {
        all: dollars(all),
        kept: (kept > 0).then(|| dollars(kept)),
    };
    let cost = || store.read(session_id(1)).unwrap().cost().unwrap();
    assert_eq!(cost(), Some(spent(500, 0)));

    let mut now = NOW;
    let mut keep = |session: &mut Session, nanos| {
        now = now + Duration::from_secs(57 * 60);
        let output = session.handle(now, Input::Wake).unwrap();
        let [Action::Refresh { id: request, .. }] = output.actions[..] else {
            panic!("{:?}", output.actions);
        };
        let result = Ok(used(nanos));
        let kept = Input::Refreshed { request, result };
        assert_eq!(session.handle(now, kept).unwrap().events, []);
        now
    };
    let before = (session.info().clone(), look());
    keep(&mut session, 20);
    let now = keep(&mut session, 30);
    assert_eq!((session.info().clone(), look()), before);
    assert_eq!(cost(), Some(spent(550, 50)));

    // A turn that has failed goes on after that, and after a restart.
    let output = session.handle(now, prompt(2, "second")).unwrap();
    let (request, _) = the_request(&output);
    let error = ModelError {
        kind: ModelErrorKind::SignInNeeded,
        message: "Sign in first.".into(),
        retry_after: None,
    };
    let failed = Input::ReplyFailed { request, error };
    session.handle(now, failed).unwrap();
    let keep = |session: &mut Session, nanos| {
        let now = now + Duration::from_secs(57 * 60);
        let output = session.handle(now, Input::Wake).unwrap();
        let Action::Refresh { id: request, .. } = output.actions[0] else {
            panic!("{:?}", output.actions);
        };
        let result = Ok(used(nanos));
        session
            .handle(now, Input::Refreshed { request, result })
            .unwrap();
    };
    keep(&mut session, 7);
    drop(session);
    let (mut session, _) = reopen(&store, 1);
    session.handle(now, Input::Release).unwrap();
    let turn = prompt_id(2);
    let output = session.handle(now, Input::Resume { turn }).unwrap();
    let (request, _) = the_request(&output);
    session.handle(now, reply(request, 1_000)).unwrap();
    assert_eq!(cost(), Some(spent(1_557, 57)));
    let (heads, ..) = look();
    let own: Vec<_> = heads.iter().map(|head| head.usage.cost).collect();
    assert_eq!(own, [Some(dollars(500)), Some(dollars(1_000))]);

    // What failed never reached its server. So all of this was the same time, and the next request has found the
    // conversation.
    let times = store.read(session_id(1)).unwrap().times_kept().unwrap();
    let times = times.iter().map(|it| (it.cost, it.has_helped()));
    assert_eq!(times.collect::<Vec<_>>(), [(Some(dollars(57)), Some(true))]);
}

/// It counts for the turn, also if that's over. Nobody has done anything then, so the session stays where it
/// is in the list.
#[test]
fn what_a_command_has_asked_counts_for_its_turn() {
    let folder = temporary_folder();
    let store = open(folder.path());
    let mut session = create(&store, 1);
    let output = session.handle(NOW, prompt(1, "first")).unwrap();
    let (request, _) = the_request(&output);
    let output = answer(&mut session, request, vec![shell("{}")]);
    let work = start(&mut session, &output);
    let spend = |session: &mut Session, now, nanos| {
        let (call, model) = (Some(work.call), "gpt-6.3-astra".into());
        let usage = Usage {
            cost: Some(Cost::credits(nanos)),
            ..Usage::default()
        };
        let input = Input::Spent { call, model, usage };
        let events = session.handle(now, input).unwrap().events.into_iter();
        let shown = events.filter_map(|event| match event {
            Event::UsageChanged { usage, .. } => usage.cost,
            _ => None,
        });
        shown.collect::<Vec<_>>()
    };
    assert_eq!(spend(&mut session, NOW, 20), [Cost::credits(20)]);
    let output = end(&mut session, &work, "a bell");
    let (request, _) = the_request(&output);
    answer(&mut session, request, say("It's a bell."));

    let info = session.info().clone();
    let later = NOW + Duration::from_secs(60);
    assert_eq!(spend(&mut session, later, 3), []);
    assert_eq!(*session.info(), info);
    let reader = store.read(session_id(1)).unwrap();
    let all = reader.cost().unwrap().unwrap();
    assert_eq!((all.all, all.kept), (Cost::credits(23), None));
    let head = reader.heads(None, 1).unwrap().remove(0);
    assert_eq!(head.usage.cost, Some(Cost::credits(23)));
    let turn = reader.turn(prompt_id(1)).unwrap().unwrap();
    assert_eq!(turn.head, head);
}

/// The server keeps another agent's conversation while a command runs. That's a part of its turn, even if it only
/// ends after that.
#[test]
fn what_keeps_a_helper_in_the_cache_counts_for_its_turn() {
    let folder = temporary_folder();
    let store = open(folder.path());
    let new = NewSession {
        model: ModelChoice {
            short_cache_minutes: Some(5),
            ..ModelChoice::unknown("m")
        },
        ..new_session(1)
    };
    let mut session = store.create(new, setup(), NOW).unwrap();
    session.handle(NOW, Input::Release).unwrap();
    let Input::Prompt(mut first) = prompt(1, "Build it.") else {
        unreachable!();
    };
    first.from_agent = true;
    let output = session.handle(NOW, Input::Prompt(first)).unwrap();
    let (request, _) = the_request(&output);
    let output = answer(&mut session, request, vec![shell("{}")]);
    let work = start(&mut session, &output);
    let late = NOW + Duration::from_secs(270);
    let output = session.handle(late, Input::Wake).unwrap();
    let [Action::Refresh { id: request, .. }] = output.actions[..] else {
        panic!("{:?}", output.actions);
    };
    let output = end(&mut session, &work, "It's built.");
    let (last, _) = the_request(&output);
    answer(&mut session, last, say("Done."));

    let info = session.info().clone();
    let cost = Cost::credits(7);
    let result = Ok(Usage {
        input: 100,
        cache_read: 100,
        output: 1,
        cost: Some(cost),
        ..Usage::default()
    });
    let output = session.handle(late, Input::Refreshed { request, result });
    assert_eq!(output.unwrap().events, []);
    assert_eq!(*session.info(), info);
    let reader = store.read(session_id(1)).unwrap();
    let all = reader.cost().unwrap().unwrap();
    assert_eq!((all.all, all.kept), (cost, None));
    let turn = reader.turn(prompt_id(1)).unwrap().unwrap();
    assert_eq!((turn.head.usage.input, turn.head.usage.output), (300, 21));
    assert_eq!(reader.heads(None, 1).unwrap(), [turn.head]);
}

/// Only the disk knows how large an image is, also for whoever opens the session later.
#[test]
fn a_request_never_has_more_bytes_than_its_server_takes() {
    const MOST: u64 = 1_000_000;
    let folder = temporary_folder();
    let mut store = open(folder.path());
    let new = NewSession {
        model: ModelChoice {
            max_request_bytes: Some(MOST),
            ..ModelChoice::unknown("m")
        },
        ..new_session(1)
    };
    let mut session = store.create(new, setup(), NOW).unwrap();
    session.handle(NOW, Input::Release).unwrap();
    let mut output = session.handle(NOW, prompt(1, "Watch it grow.")).unwrap();
    let mut largest = 0;
    for number in 0..40 {
        if number % 10 == 9 {
            drop((session, store));
            store = open(folder.path());
            session = reopen(&store, 1).0;
            output = session.handle(NOW, Input::Release).unwrap();
        }
        let (request, sent) = the_request(&output);
        let parts = sent.history.iter().flat_map(|message| match &**message {
            Message::ToolResult(result) => &result.parts[..],
            _ => &[],
        });
        let blobs: Vec<_> = parts.filter_map(Part::blob).collect();
        let content = |blob| store.blobs().read(blob).unwrap();
        let sizes = blobs.iter().map(|blob| content(blob).len() as u64);
        let size = sizes.sum::<u64>() / 3 * 4;
        assert!(size < MOST, "{size} in request {number}");
        largest = largest.max(size);
        if number > 0 {
            let last = content(blobs.last().expect("an image"));
            assert_eq!(last[0], number - 1, "the newest one is missing");
        }

        let answered = answer(&mut session, request, vec![shell("{}")]);
        let work = start(&mut session, &answered);
        let blob = store.blobs().write(&vec![number; 90_000]).unwrap();
        let outcome = ToolOutcome {
            parts: vec![Part::Image {
                blob,
                media_type: "image/png".into(),
            }],
            ..ToolOutcome::default()
        };
        let call = work.call;
        output = session.handle(NOW, Input::Ran { call, outcome }).unwrap();
    }
    assert!(largest > MOST / 10 * 7, "only {largest}");
}

#[test]
fn a_session_goes_on_after_a_restart_and_can_be_shown() {
    let folder = temporary_folder();
    let store = open(folder.path());
    let mut session = create(&store, 1);
    let output = session.handle(NOW, prompt(1, "first")).unwrap();
    let (request, _) = the_request(&output);
    let calls = vec![shell("{\"a\":1}"), shell("{}")];
    let output = answer(&mut session, request, calls);
    let first = start(&mut session, &output);
    let output = end(&mut session, &first, &"x".repeat(9_000));
    let second = start(&mut session, &output);
    session.handle(NOW, prompt(2, "second")).unwrap();
    assert_eq!(store.unfinished().unwrap(), [session_id(1)]);

    // The host dies in the middle of the second call.
    drop((session, store));
    let store = open(folder.path());
    assert_eq!(store.unfinished().unwrap(), [session_id(1)]);
    let (mut session, output) = reopen(&store, 1);
    assert!(output.actions.is_empty());
    let [Event::CallChanged { call, .. }] = &output.events[..] else {
        panic!("{:?}", output.events);
    };
    assert_eq!(call.id, second.call);
    assert!(matches!(&call.state, CallState::Ended(it) if it.end == CallEnd::Unknown));
    let output = session.handle(NOW, prompt(1, "first")).unwrap();
    assert_eq!(output.answer, Ok(Taken::Already));
    let output = session.handle(NOW, Input::Release).unwrap();
    let (request, sent) = the_request(&output);
    assert_eq!(sent.history.len(), 4);

    // While it runs, someone looks at it. Large outputs come separately.
    let reader = store.read(session_id(1)).unwrap();
    let turn = reader.turn(prompt_id(1)).unwrap().unwrap();
    assert!(turn.head.ended.is_none());
    let Item::Call(call) = &turn.items[0] else {
        panic!("not a call");
    };
    let CallState::Ended(result) = &call.state else {
        panic!("not ended");
    };
    assert!(result.parts.is_empty() && result.left_out.parts > 9_000);
    assert_eq!(result.details, json!({"exit_code": 0}));
    let full = reader.call(first.call).unwrap().unwrap();
    assert_eq!(full.parts, [Part::Text("x".repeat(9_000))]);

    let event = ReplyEvent::Text("I'm".into());
    let piece = Input::Reply { request, event };
    session.handle(NOW, piece).unwrap();
    let running = session.running_turn().unwrap().unwrap();
    assert_eq!(running.items.len(), 3);
    let output = answer(&mut session, request, say("I'm done"));
    let (request, _) = the_request(&output);
    answer(&mut session, request, say("again"));

    let heads = reader.heads(None, 10).unwrap();
    let ends: Vec<_> = heads
        .iter()
        .map(|head| (head.id, head.ended.clone().unwrap().end, head.usage.input))
        .collect();
    let expected = [
        (prompt_id(1), TurnEnd::Completed, 200),
        (prompt_id(2), TurnEnd::Completed, 100),
    ];
    assert_eq!(ends, expected);
    assert_eq!(heads[0].extra, json!({"client": "a"}));
    assert_eq!(heads[0].message.parts, [Part::Text("first".into())]);
    let before = reader.heads(Some(prompt_id(2)), 10).unwrap();
    assert_eq!(before, heads[..1]);
    assert_eq!(reader.heads(None, 1).unwrap(), heads[1..]);
    assert!(store.unfinished().unwrap().is_empty());
}

#[test]
fn the_list_of_sessions_can_be_rebuilt() {
    let folder = temporary_folder();
    let store = open(folder.path());
    create(&store, 1);
    create(&store, 3);
    let mut session = create(&store, 2);
    session.set_title("Better".into(), Care::Sync).unwrap();
    session
        .set_extra("read", Some(json!(true)), Care::Quick)
        .unwrap();
    let later = NOW + Duration::from_secs(9);
    let grant = GrantId(Uuid::from_u128(7));
    session
        .handle_for(Some(grant), later, prompt(1, "go"))
        .unwrap();
    let before = store.list().unwrap();
    assert_eq!(before.len(), 3);
    assert_eq!(before[0].info.grants, [grant]);
    assert_eq!(before[0].info.title, "Better");
    assert_eq!(before[0].info.status, Status::Working);
    assert_eq!(before[0].info.extra["read"], json!(true));
    drop((session, store));

    // One file was deleted by hand, and the index is garbage.
    let deleted = format!("sessions/{}.db", session_id(3));
    fs::remove_file(folder.path().join(deleted)).unwrap();
    for suffix in ["-wal", "-shm", ""] {
        let _ = fs::remove_file(folder.path().join(format!("index.db{suffix}")));
    }
    fs::write(folder.path().join("index.db"), "garbage".repeat(1_000)).unwrap();
    let store = open(folder.path());
    let mut after = before.clone();
    after.retain(|listed| listed.info.id != session_id(3));
    assert_eq!(store.unfinished().unwrap(), [session_id(2)]);
    assert_eq!(store.list().unwrap(), after);

    store.delete(session_id(1)).unwrap();
    let again = store.delete(session_id(1));
    assert!(matches!(again, Err(StoreError::NotFound)));
    assert_eq!(store.list().unwrap().len(), 1);
}

/// If a host dies between the session and the list, it leaves the same behind as here, where the list refuses it.
#[test]
fn what_the_list_hasnt_heard_of_is_found_at_the_next_start() {
    let folder = temporary_folder();
    let store = open(folder.path());
    let mut session = create(&store, 1);
    let list = rusqlite::Connection::open(folder.path().join("index.db")).unwrap();
    list.execute_batch(
        "CREATE TRIGGER refuse BEFORE UPDATE OF info ON sessions
         BEGIN SELECT RAISE(ABORT, 'The test wants it.'); END",
    )
    .unwrap();
    session
        .set_extra("read", Some(json!(true)), Care::Quick)
        .unwrap();
    drop((session, store));
    list.execute_batch("DROP TRIGGER refuse").unwrap();
    drop(list);

    let store = open(folder.path());
    assert!(!store.list().unwrap()[0].info.extra.contains_key("read"));
    assert_eq!(store.unfinished().unwrap(), [session_id(1)]);
    drop(reopen(&store, 1));
    assert_eq!(store.list().unwrap()[0].info.extra["read"], true);
    assert!(store.unfinished().unwrap().is_empty());
}

/// Nothing else has to be saved after that, and if a power cut undoes what the list knows, the session is still there.
#[test]
fn a_new_session_is_complete_at_once() {
    let folder = temporary_folder();
    drop(open(folder.path()));
    let list = folder.path().join("index.db");
    let before = fs::read(&list).unwrap();
    let store = open(folder.path());
    let extra = BTreeMap::from([("name".to_owned(), json!("my-task"))]);
    let session = store.create_with(new_session(1), setup(), NOW, extra.clone());
    drop(session.unwrap());
    assert_eq!(store.list().unwrap()[0].info.extra, extra);
    drop(store);

    fs::write(&list, before).unwrap();
    let store = open(folder.path());
    let listed = store.list().unwrap();
    assert_eq!((listed.len(), &listed[0].info.extra), (1, &extra));
}

/// The host has to find them without opening every session, also if it died right after they came.
#[test]
fn the_list_says_who_has_sent_what_still_waits() {
    let folder = temporary_folder();
    let grant = GrantId(Uuid::from_u128(7));
    let grants = |store: &Store| store.list().unwrap()[0].info.grants.clone();
    let store = open(folder.path());
    let mut session = create(&store, 1);
    session.handle(NOW, prompt(1, "go")).unwrap();
    let theirs = prompt(2, "later");
    session.handle_for(Some(grant), NOW, theirs).unwrap();
    let turn = prompt_id(1);
    session.handle(NOW, Input::Stop { turn }).unwrap();
    drop((session, store));

    let store = open(folder.path());
    assert_eq!(store.unfinished().unwrap(), [], "nothing is running");
    assert_eq!(grants(&store), [grant]);
    let (mut session, _) = reopen(&store, 1);
    let lost = Input::TakeBack(vec![grant]);
    session.handle(NOW, lost).unwrap();
    drop((session, store));
    assert_eq!(grants(&open(folder.path())), []);
}

#[test]
fn a_damaged_session_doesnt_keep_the_others_from_opening() {
    let folder = temporary_folder();
    let store = open(folder.path());
    for number in 1..=3 {
        let mut session = create(&store, number);
        session.handle(NOW, prompt(number, "go")).unwrap();
    }
    drop(store);
    let file = |number| {
        let name = format!("sessions/{}.db", session_id(number));
        folder.path().join(name)
    };
    fs::write(file(1), "garbage".repeat(5_000)).unwrap();
    // Not all of it, only the page with the newest records.
    let mut content = fs::read(file(2)).unwrap();
    let backup = content.clone();
    let place = content.windows(12).position(|it| it == b"turn_started");
    let page = place.unwrap() / 4096 * 4096;
    content[page..][..4096].fill(0xff);
    fs::write(file(2), &content).unwrap();

    let store = open(folder.path());
    let mut damaged = 0;
    for id in store.unfinished().unwrap() {
        match store.session(id, setup(), NOW) {
            Ok(_) => assert_eq!(id, session_id(3)),
            Err(StoreError::Damaged(_)) => damaged += 1,
            Err(error) => panic!("{error}"),
        }
    }
    assert_eq!(damaged, 2);
    // The next start doesn't stumble over them again, but they're still there.
    assert_eq!(store.unfinished().unwrap(), [session_id(3)]);
    let listed = store.list().unwrap();
    let damaged = listed.iter().filter(|listed| listed.damaged.is_some());
    assert_eq!(damaged.count(), 2);
    assert_eq!(fs::read(file(2)).unwrap(), content);

    // Once someone has repaired it, it counts again, even if the host dies at once.
    fs::write(file(2), backup).unwrap();
    drop(reopen(&store, 2));
    let mut unfinished = store.unfinished().unwrap();
    unfinished.sort();
    assert_eq!(unfinished, [session_id(2), session_id(3)]);
    let listed = store.list().unwrap();
    let damaged = listed.iter().filter(|listed| listed.damaged.is_some());
    assert_eq!(damaged.count(), 1);
}

#[test]
fn a_session_can_be_created_again_if_that_failed() {
    let folder = temporary_folder();
    drop(open(folder.path()));
    // Nothing but the file was there yet when the disk was full or Sepulkit died.
    let file = format!("sessions/{}.db", session_id(1));
    fs::write(folder.path().join(file), "").unwrap();
    let store = open(folder.path());
    assert!(store.unfinished().unwrap().is_empty());
    assert!(store.list().unwrap().is_empty());
    let missing = store.session(session_id(1), setup(), NOW);
    assert!(matches!(missing, Err(StoreError::NotFound)));
    let mut session = create(&store, 1);
    session.handle(NOW, prompt(1, "go")).unwrap();
}

#[test]
fn everything_has_one_owner() {
    let folder = temporary_folder();
    let store = open(folder.path());
    let session = create(&store, 1);
    let second = Store::open(folder.path(), Duration::from_millis(50));
    assert!(matches!(second, Err(StoreError::InUse)));
    let again = store.session(session_id(1), setup(), NOW);
    assert!(matches!(again, Err(StoreError::AlreadyOpen)));
    let delete = store.delete(session_id(1));
    assert!(matches!(delete, Err(StoreError::AlreadyOpen)));
    drop(session);
    let twice = store.create(new_session(1), setup(), NOW);
    assert!(matches!(twice, Err(StoreError::AlreadyExists)));
    drop(reopen(&store, 1));

    drop(store);
    let store = open(folder.path());
    store.lock_until_exit().unwrap();
    drop(store);
    let too_early = Store::open(folder.path(), Duration::from_millis(50));
    assert!(matches!(too_early, Err(StoreError::InUse)));
}

#[test]
fn a_session_can_move_to_another_folder() {
    let folder = temporary_folder();
    let store = open(folder.path());
    let mut session = create(&store, 1);
    let move_to = |session: &mut Session, folder: &str| {
        let extra = BTreeMap::from([("moved to".to_owned(), json!(folder))]);
        let moved = session.move_to(NOW, folder.into(), setup(), extra);
        moved.unwrap().answer
    };
    let moved_to = || {
        let saved = store.read(session_id(1)).unwrap().info().unwrap();
        assert_eq!(saved.extra["moved to"], json!(saved.folder));
        saved.folder
    };
    // Also before the first prompt, when there's nothing to save but the folder.
    assert_eq!(move_to(&mut session, "/new"), Ok(Taken::Done));
    assert_eq!(moved_to(), Path::new("/new"));
    assert_eq!(store.list().unwrap()[0].info.folder, Path::new("/new"));

    let output = session.handle(NOW, prompt(1, "go")).unwrap();
    assert_eq!(move_to(&mut session, "/other"), Err(Refusal::Busy));
    assert_eq!(session.info().folder, Path::new("/new"));
    assert_eq!(moved_to(), Path::new("/new"));
    let (request, _) = the_request(&output);
    answer(&mut session, request, say("Done."));
    assert_eq!(move_to(&mut session, "/other"), Ok(Taken::Done));
    assert_eq!(moved_to(), Path::new("/other"));
    assert_eq!(store.list().unwrap()[0].info.folder, Path::new("/other"));
    assert!(store.unfinished().unwrap().is_empty());
    drop(session);
    let (mut session, _) = reopen(&store, 1);
    assert_eq!(session.info().folder, Path::new("/other"));
    session.handle(NOW, Input::Release).unwrap();
    let output = session.handle(NOW, prompt(2, "again")).unwrap();
    assert_eq!(the_request(&output).1.history.len(), 4, "the model knows");
}

#[test]
fn only_going_on_with_a_turn_takes_its_end_back() {
    let folder = temporary_folder();
    let store = open(folder.path());
    let mut session = create(&store, 1);
    let ended = || {
        let head = store.read(session_id(1)).unwrap().heads(None, 1).unwrap();
        head[0].ended.clone().map(|ended| ended.end)
    };
    let output = session.handle(NOW, prompt(1, "go")).unwrap();
    let (request, _) = the_request(&output);
    let error = ModelError {
        kind: ModelErrorKind::SignInNeeded,
        message: "Sign in first.".into(),
        retry_after: None,
    };
    let failed = Input::ReplyFailed { request, error };
    session.handle(NOW, failed).unwrap();
    // A fresh stretch starts, although no turn is running.
    let moved = session.move_to(NOW, "/other".into(), setup(), BTreeMap::new());
    assert_eq!(moved.unwrap().answer, Ok(Taken::Done));
    assert!(matches!(ended(), Some(TurnEnd::Failed(_))));
    let turn = prompt_id(1);
    session.handle(NOW, Input::Resume { turn }).unwrap();
    assert_eq!(ended(), None);
}

#[test]
fn what_cant_be_saved_is_held_back_until_it_can() {
    let folder = temporary_folder();
    let store = open(folder.path());
    let mut session = create(&store, 1);
    let file = format!("sessions/{}.db", session_id(1));
    let saboteur = rusqlite::Connection::open(folder.path().join(file)).unwrap();
    let full = "CREATE TRIGGER full BEFORE INSERT ON log
                BEGIN SELECT RAISE(ABORT, 'the disk is full'); END";
    saboteur.execute_batch(full).unwrap();

    let error = session.handle(NOW, prompt(1, "go")).unwrap_err();
    assert!(matches!(error, StoreError::Disk(_)), "{error:?}");
    // Nothing was acknowledged. But the index knows that there may be something.
    assert_eq!(store.unfinished().unwrap(), [session_id(1)]);
    assert!(session.handle(NOW, prompt(2, "more")).is_err());
    assert!(session.save_again().is_err());

    saboteur.execute_batch("DROP TRIGGER full").unwrap();
    let output = session.save_again().unwrap();
    let is_start = |event: &&Event| matches!(event, Event::TurnStarted { .. });
    assert_eq!(output.events.iter().filter(is_start).count(), 1);
    let (_, request) = the_request(&output);
    assert_eq!(request.history.len(), 1);
    let output = session.handle(NOW, prompt(2, "more")).unwrap();
    assert_eq!(output.answer, Ok(Taken::Already));
    drop(session);
    let (session, _) = reopen(&store, 1);
    assert_eq!(session.agent().waiting().len(), 1);
}
