//! Sessions that another program has recorded.

use std::{
    collections::BTreeMap, fs, ops::ControlFlow, path::Path, slice, sync::Arc, time::Duration,
};

use sepulkit_core::{
    agent::{
        CallEnd, CallEnded, Delivery, Entry, Input, Item, LeftOut, Limits, ModelChoice, Prompt,
        Record, Setup, Status, Stretch, TurnEnd,
    },
    id::{ExecutionId, PromptId, RequestId, SessionId},
    message::{
        AssistantMessage, AssistantPart, Author, Part, StopReason, ToolCall, Usage, UserMessage,
    },
    time::Timestamp,
};
use sepulkit_store::{
    Branch, Import, Origin, Reader, Recording, Session, SessionInfo, Since, Store, StoreError,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

const SESSION: SessionId = SessionId(Uuid::from_u128(1));
const NOW: Timestamp = Timestamp(1_800_000_000_000);

fn temporary_folder() -> TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

fn open(folder: &Path) -> Store {
    Store::open(folder, Duration::from_secs(5)).unwrap()
}

fn model(name: &str) -> ModelChoice {
    ModelChoice::unknown(name)
}

fn info(id: SessionId, title: &str) -> SessionInfo {
    SessionInfo {
        id,
        title: title.into(),
        folder: "somewhere".into(),
        created: NOW,
        changed: NOW,
        status: Status::Idle,
        grants: Vec::new(),
        extra: BTreeMap::from([("import".to_owned(), json!({"from": "test"}))]),
    }
}

fn prompt_id(number: u128) -> PromptId {
    PromptId(Uuid::from_u128(number))
}

/// A turn with one call.
fn turn(number: u128) -> Vec<Entry> {
    let turn = prompt_id(number);
    let call = ExecutionId(Uuid::from_u128(number));
    let reply = AssistantMessage {
        model: "m".into(),
        parts: vec![AssistantPart::ToolCall(ToolCall {
            id: "0".into(),
            name: "shell".into(),
            arguments: "{}".into(),
        })],
        native: None,
        stop: StopReason::ToolCalls,
        usage: Some(Usage {
            output: 10,
            ..Usage::default()
        }),
    };
    let records = [
        Record::TurnStarted {
            turn,
            message: UserMessage {
                author: Author::User,
                parts: vec![Part::Text(format!("Prompt {number}"))],
            },
            model: "m".into(),
            effort: None,
            extra: Value::Null,
            work: None,
        },
        Record::Replied {
            request: RequestId(Uuid::from_u128(number)),
            reply,
            calls: vec![call],
            thinking: BTreeMap::new(),
            pictures: BTreeMap::new(),
        },
        Record::CallEnded(CallEnded {
            call,
            end: CallEnd::Finished,
            is_error: false,
            parts: vec![Part::Text("output ".repeat(1_000))],
            details: Value::Null,
            pictures: Vec::new(),
            state: None,
            by: None,
            background: None,
            instructions: Vec::new(),
            left_out: LeftOut::default(),
        }),
    ];
    records.map(|record| Entry { at: NOW, record }).into()
}

fn turn_end(number: u128, end: TurnEnd) -> Entry {
    let turn = prompt_id(number);
    Entry {
        at: NOW,
        record: Record::TurnEnded { turn, end },
    }
}

fn first_import(store: &Store) {
    let import = store.import(SESSION).unwrap();
    let mut session = import.new_session().unwrap();
    session.add(&turn(1)).unwrap();
    session.add(&[turn_end(1, TurnEnd::Completed)]).unwrap();
    session.finish(&info(SESSION, "A"), &json!(1)).unwrap();
}

fn setup() -> Setup {
    Setup {
        system: "You are Sepulkit.".into(),
        trust: Default::default(),
        tools: Arc::from([]),
        earlier: Arc::default(),
        limits: Limits::default(),
    }
}

/// An agent can go on with this one. Returns the number of its last record.
fn first_import_for_an_agent(store: &Store) -> i64 {
    let import = store.import(SESSION).unwrap();
    let mut session = import.new_session().unwrap();
    session.add(&turn(1)).unwrap();
    let summary = "What happened so far.".to_owned();
    let stretch = Stretch::summarised_elsewhere(summary, Usage::default(), model("m"));
    let record = Record::StretchStarted(Box::new(stretch));
    session.add(&[Entry { at: NOW, record }]).unwrap();
    session.add(&[turn_end(1, TurnEnd::Completed)]).unwrap();
    let last = session.last().unwrap();
    session.finish(&info(SESSION, "A"), &json!(1)).unwrap();
    last
}

fn an_agent_goes_on(store: &Store) -> Session {
    let (mut session, _) = store.session(SESSION, setup(), NOW).unwrap();
    session.handle(NOW, Input::Release).unwrap();
    let prompt = Prompt {
        id: prompt_id(7),
        message: UserMessage {
            author: Author::User,
            parts: vec![Part::Text("Go on.".into())],
        },
        delivery: Delivery::Queue,
        model: None,
        extra: Value::Null,
        work: None,
        from_agent: false,
        by: None,
        ended: None,
        silent: None,
        missing: None,
    };
    session.handle(NOW, Input::Prompt(prompt)).unwrap();
    session
}

fn go_on(import: &Import) -> Recording<'_> {
    import.session().unwrap().expect("it's there")
}

fn is_in_use(store: &Store) -> bool {
    matches!(store.import(SESSION), Err(StoreError::AlreadyOpen))
}

/// Each turn with the number of its items and how it ended.
fn turns(reader: &Reader) -> Vec<(u128, usize, Option<TurnEnd>)> {
    let heads = reader.heads(None, usize::MAX).unwrap().into_iter();
    let turns = heads.map(|head| {
        let turn = reader.turn(head.id).unwrap().unwrap();
        let end = head.ended.map(|ended| ended.end);
        assert_eq!(turn.head.ended.map(|ended| ended.end), end);
        (head.id.0.as_u128(), turn.items.len(), end)
    });
    turns.collect()
}

#[test]
fn a_new_session_only_counts_when_its_complete() {
    let folder = temporary_folder();
    let store = open(folder.path());
    let import = store.import(SESSION).unwrap();
    assert!(import.session().unwrap().is_none());
    let mut session = import.new_session().unwrap();
    session.add(&turn(1)).unwrap();
    assert!(session.info().unwrap().is_none());
    assert!(store.list().unwrap().is_empty());
    assert!(matches!(store.read(SESSION), Err(StoreError::NotFound)));
    assert!(is_in_use(&store));
    let unfinished = folder.path().join("unfinished");
    assert_eq!(fs::read_dir(&unfinished).unwrap().count(), 1);
    drop(session);
    assert_eq!(fs::read_dir(&unfinished).unwrap().count(), 0);
    drop(import);

    first_import(&store);
    let expected = [(1, 1, Some(TurnEnd::Completed))];
    assert_eq!(turns(&store.read(SESSION).unwrap()), expected);
    // If Sepulkit had died in the middle of another one, this would be left.
    fs::create_dir_all(&unfinished).unwrap();
    fs::write(unfinished.join("1.db"), "half").unwrap();
    drop(store);

    let store = open(folder.path());
    assert!(!unfinished.exists());
    let listed = store.list().unwrap();
    assert_eq!(listed[0].info, info(SESSION, "A"));
    assert!(store.unfinished().unwrap().is_empty());
    assert!(store.read(SESSION).unwrap().branches().unwrap().is_empty());
}

#[test]
fn a_call_is_found_by_the_end_of_its_id() {
    let folder = temporary_folder();
    let store = open(folder.path());
    let import = store.import(SESSION).unwrap();
    let mut session = import.new_session().unwrap();
    // Two of the IDs end the same.
    let numbers = [0x2b_68b7, 0xa2b_68b7, 0xffff];
    for (at, number) in (1..).zip(numbers) {
        let call = ExecutionId(Uuid::from_u128(number));
        let mut entries = turn(number);
        let about = match number {
            0x2b_68b7 => Some(Record::CallStarted {
                call,
                title: "Run it".into(),
                read_only: false,
            }),
            // Nobody has allowed it.
            0xa2b_68b7 => Some(Record::ApprovalWanted {
                call,
                title: "Delete it".into(),
                read_only: false,
                reason: String::new(),
                details: Value::Null,
            }),
            // It never came that far.
            _ => None,
        };
        let about = about.map(|record| Entry { at: NOW, record });
        entries.splice(2..2, about);
        entries.last_mut().unwrap().at = NOW + Duration::from_secs(at);
        session.add(&entries).unwrap();
        let end = turn_end(number, TurnEnd::Completed);
        session.add(&[end]).unwrap();
    }
    session.finish(&info(SESSION, "A"), &json!(1)).unwrap();
    drop(import);

    let reader = store.read(SESSION).unwrap();
    let find = |end: Option<&str>, before: Option<u128>, newest: usize| {
        let before = before.map(|number| ExecutionId(Uuid::from_u128(number)));
        let calls = reader.calls(end, before, newest).unwrap().into_iter();
        let calls = calls.map(|call| {
            let seconds = call.ended.since(NOW).as_secs();
            let turn = reader.turn(call.turn.unwrap()).unwrap().unwrap();
            let is_it = |item: &Item| matches!(item, Item::Call(it) if it.id == call.id);
            assert!(turn.items.iter().any(is_it), "it wasn't in that turn");
            (call.id.0.as_u128(), call.title, seconds)
        });
        calls.collect::<Vec<_>>()
    };
    let all = [
        (numbers[2], "shell".to_owned(), 3),
        (numbers[1], "Delete it".to_owned(), 2),
        (numbers[0], "Run it".to_owned(), 1),
    ];
    assert_eq!(find(None, None, 9), all);
    assert_eq!(find(None, None, 2), all[..2]);
    assert_eq!(find(None, Some(numbers[1]), 9), all[2..]);
    assert_eq!(find(None, Some(5), 9), []);
    assert_eq!(find(Some("2b68b7"), None, 9), all[1..]);
    assert_eq!(find(Some("2b68b7"), None, 1), all[1..2]);
    assert_eq!(find(Some("2b68b7"), Some(numbers[1]), 9), all[2..]);
    assert_eq!(find(Some("a2b68b7"), None, 9), all[1..2]);
    let whole = Uuid::from_u128(numbers[0]).to_string();
    assert_eq!(find(Some(&whole), None, 9), all[2..]);
    for nothing in ["", "%", "_", "2B68B7", "2b68b", &format!("0{whole}")] {
        assert_eq!(find(Some(nothing), None, 9), [], "{nothing}");
    }
}

#[test]
fn readers_see_all_of_an_import_or_nothing() {
    let folder = temporary_folder();
    let store = open(folder.path());
    first_import(&store);
    let before = [(1, 1, Some(TurnEnd::Completed))];
    let reader = store.read(SESSION).unwrap();

    for is_finished in [false, true] {
        let import = store.import(SESSION).unwrap();
        let mut session = go_on(&import);
        assert_eq!(session.state().unwrap(), Some(json!(1)));
        assert_eq!(session.info().unwrap(), Some(info(SESSION, "A")));
        // The end of the first turn wasn't the last word.
        let last = session.last().unwrap();
        session.take_back(last).unwrap();
        session.add(&[turn_end(1, TurnEnd::Stopped)]).unwrap();
        session.add(&turn(2)).unwrap();
        assert_eq!(session.turns().unwrap(), [prompt_id(1), prompt_id(2)]);
        assert_eq!(turns(&reader), before);
        if is_finished {
            session.finish(&info(SESSION, "B"), &json!(2)).unwrap();
        }
    }
    let after = [(1, 1, Some(TurnEnd::Stopped)), (2, 1, None)];
    assert_eq!(turns(&reader), after);
    assert_eq!(turns(&store.read(SESSION).unwrap()), after);
    assert_eq!(store.list().unwrap()[0].info.title, "B");

    let import = store.import(SESSION).unwrap();
    let session = go_on(&import);
    assert_eq!(session.state().unwrap(), Some(json!(2)));
    let mut kinds = Vec::new();
    let visit = |entry: Entry| {
        kinds.push(format!("{:?}", entry.record));
        match kinds.len() {
            2 => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        }
    };
    session.go_back(visit).unwrap();
    assert!(kinds[0].starts_with("CallEnded") && kinds[1].starts_with("Replied"));
}

#[test]
fn an_import_knows_what_an_agent_has_added() {
    let folder = temporary_folder();
    let store = open(folder.path());
    let last = first_import_for_an_agent(&store);
    let import = store.import(SESSION).unwrap();
    let newest = go_on(&import).newest_stretch().unwrap().unwrap();
    assert_eq!(newest.summary_text(), Some("What happened so far."));
    drop(import);
    let since = || {
        let import = store.import(SESSION).unwrap();
        go_on(&import).since(last).unwrap()
    };
    assert_eq!(since(), Since::Nothing);

    let (mut session, _) = store.session(SESSION, setup(), NOW).unwrap();
    assert!(is_in_use(&store));
    session.handle(NOW, Input::Release).unwrap();
    for name in ["n", "o"] {
        session.handle(NOW, Input::UseModel(model(name))).unwrap();
    }
    drop(session);
    assert_eq!(since(), Since::Model(model("o")));

    drop(an_agent_goes_on(&store));
    assert_eq!(since(), Since::More);
}

fn branch(number: u128, origin: Origin) -> Branch {
    Branch {
        id: SessionId(Uuid::from_u128(number)),
        title: format!("Branch {number}"),
        origin,
        created: Timestamp(number as u64),
        changed: NOW,
    }
}

/// The next host was waiting when the last one ended. So what an agent had added is only in the log next to the file, and
/// nobody has opened it since.
#[test]
fn an_import_knows_what_was_left_in_a_log() {
    let after_that = |work: &dyn Fn(&Store, &Path)| {
        let folder = temporary_folder();
        let [file, log] = ["db", "db-wal"].map(|kind| {
            let name = format!("sessions/{SESSION}.{kind}");
            folder.path().join(name)
        });
        let store = open(folder.path());
        first_import_for_an_agent(&store);
        let session = an_agent_goes_on(&store);
        store.leave_logs();
        drop((session, store));
        assert!(fs::metadata(&log).unwrap().len() > 0, "it was tidied up");
        work(&open(folder.path()), &file);
        assert!(!log.exists(), "nobody has tidied up");
    };
    after_that(&|store, _| {
        let import = store.import(SESSION).unwrap();
        let turns = go_on(&import).turns().unwrap();
        assert_eq!(turns, [1, 7].map(prompt_id));
    });
    after_that(&|store, _| {
        let import = store.import(SESSION).unwrap();
        let kept = branch(2, Origin::Left { after: None });
        import.keep(None, &kept, &[]).unwrap();
        let copy = store.branch(SESSION, kept.id).unwrap();
        let heads = copy.heads(None, 9).unwrap().into_iter();
        let both = heads.map(|head| head.id).collect::<Vec<_>>();
        assert_eq!(both, [1, 7].map(prompt_id));
    });
    let replace = |store: &Store| {
        first_import(store);
        let reader = store.read(SESSION).unwrap();
        assert_eq!(reader.info().unwrap(), info(SESSION, "A"));
        assert_eq!(turns(&reader), [(1, 1, Some(TurnEnd::Completed))]);
    };
    after_that(&|store, _| replace(store));
    // Somebody has deleted the file by hand, but not its log.
    after_that(&|store, file| {
        fs::remove_file(file).unwrap();
        replace(store);
    });
}

#[test]
fn branches_belong_to_their_session() {
    let folder = temporary_folder();
    let store = open(folder.path());
    first_import(&store);
    let call = Some(ExecutionId(Uuid::from_u128(1)));
    let agent = branch(10, Origin::Agent { call, caller: None });

    let import = store.import(SESSION).unwrap();
    assert!(import.branch(agent.id).unwrap().is_none());
    let mut recording = import.new_branch(agent.id).unwrap();
    recording.add(&turn(5)).unwrap();
    // Not all of them can be open all the time.
    recording.pause().unwrap();
    assert!(recording.last().is_err());
    recording.resume().unwrap();
    recording.add(&turn(6)).unwrap();
    let state = json!("x");
    recording.finish(&info(agent.id, "Agent"), &state).unwrap();
    let session = go_on(&import);
    let unknown = branch(
        10,
        Origin::Agent {
            call: None,
            caller: None,
        },
    );
    session.add_branch(&unknown).unwrap();
    session.add_branch(&agent).unwrap();
    session.finish(&info(SESSION, "A"), &json!(2)).unwrap();
    drop(import);

    // Only the session is in the list.
    assert_eq!(store.list().unwrap().len(), 1);
    let branches = store.read(SESSION).unwrap().branches().unwrap();
    assert_eq!(branches, slice::from_ref(&agent));
    let reader = store.branch(SESSION, agent.id).unwrap();
    assert_eq!(turns(&reader), [(5, 1, None), (6, 1, None)]);
    drop(reader);

    store.delete(SESSION).unwrap();
    let branch = store.branch(SESSION, agent.id);
    assert!(matches!(branch, Err(StoreError::NotFound)));
    assert!(!folder.path().join(format!("branches/{SESSION}")).exists());
}

/// Somebody shows the session all the time while it's replaced. What it was before stays.
#[test]
fn a_session_is_replaced_while_someone_reads_it() {
    let folder = temporary_folder();
    let store = open(folder.path());
    first_import(&store);
    let agent = branch(
        10,
        Origin::Agent {
            call: None,
            caller: None,
        },
    );
    let write_agent = |import: &Import, number| {
        let mut recording = import.new_branch(agent.id).unwrap();
        recording.add(&turn(number)).unwrap();
        recording
            .finish(&info(agent.id, "Agent"), &Value::Null)
            .unwrap();
    };
    let import = store.import(SESSION).unwrap();
    write_agent(&import, 5);
    let session = go_on(&import);
    session.add_branch(&agent).unwrap();
    session.finish(&info(SESSION, "A"), &json!(1)).unwrap();
    assert!(!import.is_torn());
    let readers = [
        store.read(SESSION).unwrap(),
        store.branch(SESSION, agent.id).unwrap(),
    ];
    let before = readers.each_ref().map(turns);

    let kept = branch(11, agent.origin.clone());
    let left = branch(20, Origin::Left { after: None });
    import.keep(Some(agent.id), &kept, &[]).unwrap();
    import
        .keep(None, &left, &[(agent.id, kept.clone())])
        .unwrap();
    write_agent(&import, 6);
    // If Sepulkit dies now, the session doesn't know yet what its sub-agent has done.
    assert!(import.is_torn());
    let mut session = import.new_session().unwrap();
    session.add(&turn(2)).unwrap();
    for branch in [&agent, &kept, &left] {
        session.add_branch(branch).unwrap();
    }
    assert_eq!(turns(&readers[0]), before[0]);
    session.finish(&info(SESSION, "New"), &json!(2)).unwrap();
    assert!(!import.is_torn());
    drop(import);

    assert_eq!(turns(&readers[0]), [(2, 1, None)]);
    assert_eq!(turns(&readers[1]), [(6, 1, None)]);
    let branches = readers[0].branches().unwrap();
    assert_eq!(branches, [agent, kept.clone(), left.clone()]);
    let left = store.branch(SESSION, left.id).unwrap();
    assert_eq!(turns(&left), before[0]);
    assert_eq!(left.info().unwrap().title, "Branch 20");
    assert_eq!(left.branches().unwrap(), slice::from_ref(&kept));
    let kept = store.branch(SESSION, kept.id).unwrap();
    assert_eq!(turns(&kept), before[1]);
}
