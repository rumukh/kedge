//! Files from other versions of Sepulkit.
//!
//! `versions/*.sql` are session files as earlier versions wrote them, with every kind of record.
//! `versions/*.jsonl` is what the model had got until then. **Never change these files.** If a
//! test here fails, the code has to change, because users have files like that.
//!
//! When the format grows, add another pair:
//!
//! ```sh
//! SEPULKIT_WRITE_VERSION=2027-01-31 cargo test -p sepulkit-store --test versions
//! ```

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use rusqlite::{Connection, types::ValueRef};
use sepulkit_core::{
    agent::{
        Action, CallEnd, CallState, Changed, Decision, Delivery, Event, FailureKind, Input, Item,
        Limits, ModelChoice, NoteReason, Output, Prompt, Record, Setup, Stopped, Stretch,
        StretchReason, TimesKept, TurnEnd, Work,
    },
    blob::BlobId,
    id::{ExecutionId, GrantId, PromptId, RequestId, SessionId},
    message::{
        AssistantMessage, AssistantPart, Author, Cost, Message, NativeReply, Part, Picture,
        StopReason, ToolCall, Usage, UserMessage,
    },
    model::{ModelError, ModelErrorKind, ModelRequest, ReplyEvent},
    time::Timestamp,
    tool::{Background, CallCheck, ToolOutcome, ToolSpec},
};
use sepulkit_store::{AllChanged, Care, NewSession, Session, Store};
use serde_json::{json, value::RawValue};
use uuid::Uuid;

const SESSION: SessionId = SessionId(Uuid::from_u128(0x5e55));

fn folder_of_versions() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/versions")
}

fn setup() -> Setup {
    let tool = |name: &str| ToolSpec {
        name: name.into(),
        description: format!("Does {name}."),
        parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
    };
    Setup {
        system: "You are Sepulkit. é".into(),
        trust: [("somewhere".into(), true)].into(),
        tools: Arc::from([tool("shell"), tool("read")]),
        earlier: Arc::default(),
        limits: Limits::default(),
    }
}

fn id(number: u128) -> PromptId {
    PromptId(Uuid::from_u128(number))
}

/// What the host says when these turns end. About the first one, it only knows everything later. The other one goes on
/// with that.
fn what_has_changed(turn: PromptId, is_late: bool) -> Option<Changed> {
    let (from, title) = match turn.0.as_u128() {
        1 if is_late => (None, "1 file changed +1 −0"),
        1 => (None, "Looking at what has changed"),
        3 => (Some(id(1)), "2 files changed +3 −1"),
        _ => return None,
    };
    Some(Changed {
        turn,
        from,
        extra: json!({ "title": title }),
        is_late,
        all: json!({ "files": title }).to_string().into(),
    })
}

/// Plays the host, slowly, so that all times differ.
struct Player {
    session: Session,
    now: Timestamp,
    /// With which right everything is sent.
    by: Option<GrantId>,
    /// Another agent writes the prompts, not the user.
    is_agent: bool,
    events: Vec<Event>,
    actions: Vec<Action>,
}

impl Player {
    fn send(&mut self, input: Input) {
        self.now.0 += 1_250;
        let Output {
            answer,
            events,
            actions,
        } = self
            .session
            .handle_and_say(self.by, self.now, input, |turn, _| {
                what_has_changed(turn, false)
            })
            .unwrap();
        answer.unwrap();
        self.events.extend(events);
        self.actions.extend(actions);
    }

    fn prompt(&mut self, number: u128, parts: Vec<Part>, delivery: Delivery) {
        self.send(Input::Prompt(Prompt {
            id: id(number),
            message: UserMessage {
                author: match delivery {
                    Delivery::Note => Author::Sepulkit,
                    _ => Author::User,
                },
                parts,
            },
            delivery,
            model: None,
            extra: json!({"turn": format!("turn-{number}")}),
            work: None,
            from_agent: self.is_agent,
            by: None,
            ended: None,
            silent: None,
            missing: None,
        }));
    }

    fn ask(&mut self) -> (RequestId, ModelRequest) {
        let mut asks = self.actions.iter().filter_map(|action| match action {
            Action::Ask { id, request } => Some((*id, request.clone())),
            _ => None,
        });
        let ask = asks.next_back().expect("nobody asks");
        self.actions.clear();
        ask
    }

    /// Extensions have something to say before the model is asked.
    fn advise(&mut self, notes: &[(NoteReason, &str)]) {
        let mut consults = self.actions.iter().filter_map(|action| match action {
            Action::Consult { id, .. } => Some(*id),
            _ => None,
        });
        let request = consults.next_back().expect("nobody is asked for advice");
        self.actions.clear();
        let message = |words: &str| UserMessage {
            author: Author::Sepulkit,
            parts: vec![text(words)],
        };
        let notes = notes.iter();
        let notes = notes.map(|(reason, words)| (*reason, message(words)));
        let notes = notes.collect();
        self.send(Input::Advised { request, notes });
    }

    fn work(&mut self) -> Work {
        let mut works = self.actions.iter().filter_map(|action| match action {
            Action::Check(work) | Action::Run(work) => Some(work.clone()),
            _ => None,
        });
        let work = works.next_back().expect("nothing to do");
        self.actions.clear();
        work
    }

    fn stream(&mut self, request: RequestId, events: impl IntoIterator<Item = ReplyEvent>) {
        for event in events {
            self.send(Input::Reply { request, event });
        }
    }

    fn reply(&mut self, parts: Vec<AssistantPart>, native: Option<&str>) {
        let (request, _) = self.ask();
        let thinks = matches!(parts.first(), Some(AssistantPart::Thinking(_)));
        if thinks {
            self.stream(request, [ReplyEvent::Thinking("Let me".into())]);
        }
        self.finish(request, parts, native, StopReason::Other("pause".into()));
    }

    /// The model was still at work when somebody had something new to say, and has finished this until
    /// then.
    fn make_way(&mut self, parts: Vec<AssistantPart>, native: &str, words: &str) {
        let (request, _) = self.ask();
        self.stream(request, [ReplyEvent::Thinking("It's".into())]);
        let number = words.len() as u128;
        self.prompt(number, vec![text(words)], Delivery::Steer);
        let is_wanted = |action: &Action| match action {
            Action::MakeWay { id, is_wanted } => *id == request && *is_wanted,
            _ => false,
        };
        assert!(self.actions.iter().any(is_wanted));
        self.finish(request, parts, Some(native), StopReason::made_way());
        self.advise(&[]);
    }

    fn finish(
        &mut self,
        request: RequestId,
        parts: Vec<AssistantPart>,
        native: Option<&str>,
        stop: StopReason,
    ) {
        let model = self.session.agent().model().model.clone();
        // That's another company, which takes dollars.
        let is_elsewhere = model.starts_with("elsewhere/");
        let api = match is_elsewhere {
            true => "openai-responses@elsewhere",
            false => "anthropic-messages",
        };
        let native = native.map(|body| NativeReply {
            api: api.into(),
            body: Arc::from(RawValue::from_string(body.into()).unwrap()),
        });
        let is_estimate = stop.is_made_way();
        let reply = AssistantMessage {
            model,
            parts,
            native,
            stop,
            usage: Some(Usage {
                input: 1_000,
                cache_read: 900,
                cache_write: 50,
                output: 70,
                cost: Some(Cost {
                    in_dollars: if is_elsewhere { 5 } else { 0 },
                    is_estimate,
                    ..Cost::credits(5)
                }),
            }),
        };
        self.stream(request, [ReplyEvent::Finished(Box::new(reply))]);
    }

    fn keep(&mut self) {
        let mut asks = self.actions.iter().filter_map(|action| match action {
            Action::Refresh { id, .. } => Some(*id),
            _ => None,
        });
        let request = asks.next_back().expect("nobody keeps it in the cache");
        self.actions.clear();
        let result = Ok(Usage {
            input: 1_000,
            cache_read: 1_000,
            output: 1,
            ..Usage::default()
        });
        self.send(Input::Refreshed { request, result });
    }

    fn fail(&mut self, kind: ModelErrorKind) {
        let (request, _) = self.ask();
        let error = ModelError {
            kind,
            message: "It didn't work.".into(),
            retry_after: None,
        };
        self.send(Input::ReplyFailed { request, error });
    }

    fn check(&mut self, read_only: bool, needs_approval: Option<&str>) -> ExecutionId {
        let call = self.work().call;
        let check = Ok(CallCheck {
            title: "Do it".into(),
            read_only,
            needs_approval: needs_approval.map(str::to_owned),
            details: needs_approval.map_or_else(Default::default, |_| json!({"wants": ["more"]})),
        });
        self.send(Input::Checked { call, check });
        call
    }

    fn ran(&mut self, call: ExecutionId, text: String) {
        let outcome = ToolOutcome {
            parts: vec![Part::Text(text), image()],
            is_error: false,
            details: json!({"exit_code": 0}),
            state: Some(json!({"folder": "src"})),
            ..ToolOutcome::default()
        };
        self.send(Input::Ran { call, outcome });
    }

    /// The model reads a file, and it's a recording.
    fn hear(&mut self, path: &str) {
        let arguments = json!({ "path": path }).to_string();
        self.reply(vec![calls("read", &arguments)], Some("[2.50]"));
        let call = self.check(true, None);
        let outcome = ToolOutcome {
            parts: vec![text("Recording, 0:02 min"), recording(path)],
            ..ToolOutcome::default()
        };
        self.send(Input::Ran { call, outcome });
        self.advise(&[]);
    }

    /// The call returns, but something of it goes on.
    fn leave(&mut self, call: ExecutionId, kind: Background) {
        let outcome = ToolOutcome {
            parts: vec![text("It goes on.")],
            details: json!({"command": "make"}),
            background: Some(kind),
            ..ToolOutcome::default()
        };
        self.send(Input::Ran { call, outcome });
    }
}

fn image() -> Part {
    Part::Image {
        blob: BlobId("0123456789abcdef".repeat(4)),
        media_type: "image/png".into(),
    }
}

fn recording(path: &str) -> Part {
    Part::File {
        blob: BlobId(format!("{:064x}", path.len())),
        media_type: "audio/ogg".into(),
        millis: Some(2_000),
    }
}

fn text(text: &str) -> Part {
    Part::Text(text.into())
}

fn says(text: &str) -> AssistantPart {
    AssistantPart::Text(text.into())
}

fn calls(name: &str, arguments: &str) -> AssistantPart {
    AssistantPart::ToolCall(ToolCall {
        id: "toolu_1".into(),
        name: name.into(),
        arguments: arguments.into(),
    })
}

/// A session in which everything happens that can be saved. Returns the lines that the model got
/// last.
fn write_everything(folder: &Path) -> Vec<String> {
    let store = Store::open_for_simulation(folder, 1).unwrap();
    let now = Timestamp(1_800_000_000_000);
    let new = NewSession {
        id: SESSION,
        title: "Everything".into(),
        folder: "somewhere".into(),
        model: ModelChoice {
            effort: Some("high".into()),
            max_input_tokens: 1_000_000,
            max_request_bytes: Some(32 << 20),
            price_step: Some(100_000),
            long_context: Some(true),
            cache_minutes: Some(60),
            cache_renews: true,
            short_cache_minutes: Some(5),
            ..ModelChoice::unknown("claude-haiku-5.5")
        },
    };
    let limits = Limits {
        kept_from: 1_000,
        ..Limits::default()
    };
    let careful = Setup {
        system: "Ask before you do something.".into(),
        trust: [("somewhere".into(), false)].into(),
        limits,
        ..setup()
    };
    let mut session = store.create(new, setup(), now).unwrap();
    session.keeps_cache(true);
    session
        .set_extra("read", Some(json!(false)), Care::Sync)
        .unwrap();
    let mut player = Player {
        session,
        now,
        by: None,
        is_agent: true,
        events: Vec::new(),
        actions: Vec::new(),
    };
    player.send(Input::Release);

    // Another agent has started it. So the server only keeps it for five minutes, and a command takes almost
    // as long.
    player.prompt(10, vec![text("Build it.")], Delivery::Queue);
    player.reply(vec![calls("shell", r#"{"path":"make"}"#)], None);
    let make = player.check(false, None);
    player.now.0 += 4 * 60_000 + 30_000;
    player.send(Input::Wake);
    player.keep();
    player.ran(make, "It's built.".into());
    player.reply(vec![says("It's built.")], None);
    player.is_agent = false;

    // Then the user goes on, and doesn't trust that folder.
    player.session.set_setup(careful);

    // From a device that gets lost right after that.
    let lost = GrantId(Uuid::from_u128(0xde2));
    player.by = Some(lost);
    player.prompt(6, vec![text("Prompt 6")], Delivery::Queue);
    player.by = None;
    player.send(Input::TakeBack(vec![lost]));

    player.prompt(1, vec![text("Look at this."), image()], Delivery::Queue);
    player.prompt(9, vec![text("An extension was updated.")], Delivery::Note);
    let native = r#"[{"type":"thinking","signature":"Zg=="}, {"input":{"b":1.0,"a":"\u00e9"}}]"#;
    let parts = vec![
        AssistantPart::Thinking("Let me see.".into()),
        says("I'll look. "),
        calls("read", r#"{"path":"a", "b":1.0}"#),
        calls("shell", "{}"),
        calls("fly", "{}"),
    ];
    player.reply(parts, Some(native));
    let read = player.check(true, None);
    player.ran(read, "long ".repeat(2_000));
    let call = player.check(false, Some("It deletes files."));
    // The user takes so long to decide that the server would forget the conversation.
    player.now.0 += 57 * 60_000;
    player.send(Input::Wake);
    player.keep();
    // They've decided to trust the folder.
    player.session.set_setup(setup());
    let decision = Decision::Approve;
    // From another device.
    player.by = Some(GrantId(Uuid::from_u128(0xde1)));
    player.send(Input::Decide { call, decision });
    player.ran(call, "gone".into());
    player.reply(vec![calls("shell", r#"{"path":"c"}"#)], None);
    let call = player.check(false, Some("It deletes more."));
    let message = Some("Look at it first.".into());
    let decision = Decision::Deny { message };
    player.send(Input::Decide { call, decision });
    player.fail(ModelErrorKind::Connection);
    player.now.0 += 60_000;
    player.send(Input::Wake);
    for number in 2..=4 {
        let words = format!("Prompt {number}");
        player.prompt(number, vec![text(&words)], Delivery::Queue);
    }
    player.send(Input::OrderPrompts(vec![id(3), id(2)]));
    player.send(Input::RemovePrompt(id(4)));
    player.reply(vec![says("Done.")], None);
    let late = what_has_changed(id(1), true).unwrap();
    player.send(Input::Changed(late.into()));

    // The next turn leaves something in the background. A server and a task that hangs are there until
    // the host dies.
    let all = vec![
        calls("shell", r#"{"path":"serve"}"#),
        calls("shell", r#"{"path":"build"}"#),
        calls("shell", r#"{"path":"watch"}"#),
        calls("shell", r#"{"path":"hang"}"#),
    ];
    player.reply(all, None);
    let server = player.check(false, None);
    player.leave(server, Background::Server);
    let build = player.check(false, None);
    player.leave(build, Background::Task);
    let outcome = ToolOutcome {
        parts: vec![text("It's built.")],
        details: json!({"exit_code": 0}),
        ..ToolOutcome::default()
    };
    player.send(Input::BackgroundEnded {
        call: build,
        outcome,
    });
    let watch = player.check(false, None);
    player.leave(watch, Background::Server);
    player.send(Input::StopBackground {
        call: watch,
        why: Stopped::Forgotten,
    });
    player.send(Input::BackgroundEnded {
        call: watch,
        outcome: ToolOutcome::default(),
    });
    let hang = player.check(false, None);
    player.leave(hang, Background::Task);
    player.send(Input::BackgroundSilent {
        call: hang,
        parts: vec![text("It's silent.")],
    });
    // The server asks a model something by itself.
    player.send(Input::Spent {
        call: Some(server),
        model: "gpt-6.3-astra".into(),
        usage: Usage {
            input: 300,
            output: 20,
            cost: Some(Cost::credits(7)),
            ..Usage::default()
        },
    });

    // It fails and goes on.
    player.fail(ModelErrorKind::SignInNeeded);
    player.send(Input::Resume { turn: id(3) });
    player.by = None;
    let (request, _) = player.ask();
    let pieces = [
        ReplyEvent::Thinking("Well".into()),
        ReplyEvent::Text("I was about to".into()),
    ];
    player.stream(request, pieces);
    player.send(Input::Picture {
        request,
        address: "out/a.png".into(),
        picture: Picture {
            name: "A picture".into(),
            blob: Some(BlobId("fedcba9876543210".repeat(4))),
            media_type: "image/png".into(),
            size: Some((640, 480)),
            millis: None,
        },
    });
    player.send(Input::Stop { turn: id(3) });
    player.send(Input::UseModel(ModelChoice {
        max_input_tokens: 1_000_000,
        // Otherwise, the words that stand for a recording could never change any more.
        accepts_audio: true,
        ..ModelChoice::unknown("elsewhere/gpt-6-luna")
    }));

    // The user moves the session, and comes back when no server has it in its cache any more. Here,
    // it's already long enough for a fresh stretch because of that.
    let (from, to) = ("somewhere".into(), "elsewhere".into());
    player.send(Input::Moved { from, to });
    player.now.0 += 2 * 60 * 60 * 1_000;
    let limits = Limits {
        after_break: 1_000,
        ..Limits::default()
    };
    player.session.set_setup(Setup { limits, ..setup() });

    // In the middle of a command, the host dies.
    player.session.consults(true);
    player.by = Some(GrantId(Uuid::from_u128(0xde1)));
    player.prompt(5, vec![text("Prompt 5")], Delivery::Steer);
    player.by = None;
    player.advise(&[
        (NoteReason::News, "There are new tools."),
        (NoteReason::Advice, "An extension says: Hello."),
    ]);
    player.session.set_setup(setup());
    // The server doesn't take all of it, first because of its bytes, and then because of its tokens. So it
    // starts over with less. Extensions aren't asked again, because the model hasn't seen yet what they've
    // said, so it still gets that.
    player.fail(ModelErrorKind::TooManyBytes);
    player.fail(ModelErrorKind::InputTooLong);

    // It's still thinking when the user wants to know how far it is. It doesn't talk about its thoughts,
    // so it only gets what people can read of this one. The next one stays as it was.
    let thinks = |text: &str| AssistantPart::Thinking(text.into());
    let native = r#"[{"type":"thinking","signature":"c2U="}]"#;
    player.make_way(vec![thinks("It's in a.rs.")], native, "So far?");
    let (request, _) = player.ask();
    player.finish(request, vec![says("No.")], Some("[]"), StopReason::Refusal);
    let native = r#"[{"type":"thinking","signature":"Zy8="}, {"input":{"path":"\u0061"}}]"#;
    let parts = vec![
        thinks("It's in b.rs."),
        calls("read", r#"{"path":"\u0061"}"#),
    ];
    player.make_way(parts, native, "In b.rs?");

    // Its server doesn't take the first recording. So that goes out, the agent hears why, and goes on.
    player.hear("broken.ogg");
    player.fail(ModelErrorKind::Rejected);
    player.hear("a.ogg");

    let (request, sent) = player.ask();
    player.actions.push(Action::Ask {
        id: request,
        request: sent.clone(),
    });
    player.reply(vec![calls("shell", r#"{"path":"b"}"#)], Some("[1.50]"));
    player.check(false, None);
    lines(&sent)
}

/// What a model gets of a request.
fn lines(request: &ModelRequest) -> Vec<String> {
    let mut lines = vec![
        serde_json::to_string(&*request.system).unwrap(),
        serde_json::to_string(&*request.tools).unwrap(),
    ];
    let history = request.history.iter().map(|message| {
        let mut message = Message::clone(message);
        if let Message::ToolResult(result) = &mut message {
            // Only Sepulkit itself needs this one.
            result.execution = None;
        }
        serde_json::to_string(&message).unwrap()
    });
    lines.extend(history);
    lines
}

fn dump(file: &Path) -> String {
    let db = Connection::open(file).unwrap();
    let number = |pragma: &str| -> i64 {
        let pragma = format!("PRAGMA {pragma}");
        db.query_row(&pragma, [], |row| row.get(0)).unwrap()
    };
    let mut dump = format!(
        "PRAGMA application_id = {};\nPRAGMA user_version = {};\n",
        number("application_id"),
        number("user_version")
    );
    let mut schema = db
        .prepare("SELECT type, name, sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY rowid")
        .unwrap();
    let schema: Vec<(String, String, String)> = schema
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for (_, _, sql) in &schema {
        dump += &format!("{sql};\n");
    }
    for (kind, name, _) in &schema {
        if kind != "table" {
            continue;
        }
        let mut rows = db.prepare(&format!("SELECT * FROM {name}")).unwrap();
        let columns = rows.column_count();
        let mut rows = rows.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let values = (0..columns).map(|column| match row.get_ref(column).unwrap() {
                ValueRef::Null => "NULL".to_owned(),
                ValueRef::Integer(number) => number.to_string(),
                ValueRef::Text(text) => {
                    format!("'{}'", str::from_utf8(text).unwrap().replace('\'', "''"))
                }
                other => panic!("{other:?}"),
            });
            let values = values.collect::<Vec<_>>().join(", ");
            dump += &format!("INSERT INTO {name} VALUES ({values});\n");
        }
    }
    dump
}

/// Puts a file from another version where the store looks for it.
fn install(folder: &Path, sql: &str) -> PathBuf {
    let file = folder.join(format!("sessions/{SESSION}.db"));
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let db = Connection::open(&file).unwrap();
    db.execute_batch(sql).unwrap();
    file
}

fn temporary_folder() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

/// Goes on with an installed session and returns what the model gets next, and how much was lost of what
/// went on in the background.
fn go_on(folder: &Path) -> (Player, Vec<String>, usize) {
    let store = Store::open(folder, Duration::from_secs(5)).unwrap();
    // There's no index yet. This session has something to do.
    assert_eq!(store.unfinished().unwrap(), [SESSION]);
    let now = Timestamp(1_900_000_000_000);
    let (session, output) = store.session(SESSION, setup(), now).unwrap();
    let is_background = |event: &&Event| matches!(event, Event::BackgroundChanged);
    let gone = output.events.iter().filter(is_background).count();
    assert_eq!(output.events.len() - gone, 1, "the lost command");
    let mut player = Player {
        session,
        now,
        by: None,
        is_agent: false,
        events: Vec::new(),
        actions: Vec::new(),
    };
    player.send(Input::Release);
    let (request, sent) = player.ask();
    player.actions.push(Action::Ask {
        id: request,
        request: sent.clone(),
    });
    (player, lines(&sent), gone)
}

#[test]
fn files_of_earlier_versions_open() {
    if let Ok(name) = std::env::var("SEPULKIT_WRITE_VERSION") {
        let folder = temporary_folder();
        let sent = write_everything(folder.path());
        let file = folder.path().join(format!("sessions/{SESSION}.db"));
        let target = folder_of_versions();
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join(format!("{name}.sql")), dump(&file)).unwrap();
        let sent = sent.join("\n") + "\n";
        fs::write(target.join(format!("{name}.jsonl")), sent).unwrap();
    }

    let mut versions = 0;
    for file in fs::read_dir(folder_of_versions()).unwrap() {
        let file = file.unwrap().path();
        if file.extension().is_none_or(|it| it != "sql") {
            continue;
        }
        versions += 1;
        println!("{}", file.display());
        let folder = temporary_folder();
        install(folder.path(), &fs::read_to_string(&file).unwrap());
        let (mut player, sent, gone) = go_on(folder.path());

        // To the last byte.
        let before = fs::read_to_string(file.with_extension("jsonl")).unwrap();
        let before: Vec<&str> = before.lines().collect();
        assert_eq!(sent[..before.len()], before);
        assert_eq!(sent.len(), before.len() + 2 + gone);

        player.reply(vec![says("Fine.")], None);
        check_everything(folder.path(), &player);
        drop(player);

        // Many of them have only saved the end of a request that kept the conversation in the cache.
        let store = Store::open(folder.path(), Duration::from_secs(5)).unwrap();
        let reader = store.read(SESSION).unwrap();
        let mut times = TimesKept::default();
        let log = reader.log(1).unwrap();
        log.iter().for_each(|entry| times.see(entry));
        assert_eq!(reader.times_kept().unwrap(), times.all());
    }
    assert!(versions > 0);
}

/// What everyone sees who opens this session.
fn check_everything(folder: &Path, player: &Player) {
    let log = player.session.running_turn().unwrap();
    // Prompt 2 was still waiting and has started now.
    assert_eq!(log.unwrap().head.id, id(2));
    let db = Connection::open(folder.join(format!("sessions/{SESSION}.db"))).unwrap();
    let kinds: i64 = db
        .query_row("SELECT count(DISTINCT kind) FROM log", [], |row| row.get(0))
        .unwrap();
    assert!(kinds >= 17, "only {kinds} kinds of records");
    let info = player.session.info();
    assert_eq!(
        (info.title.as_str(), &info.extra["read"]),
        ("Everything", &json!(false))
    );
}

#[test]
fn a_file_of_a_newer_version_opens_and_keeps_what_it_has() {
    let folder = temporary_folder();
    write_everything(&folder.path().join("newer"));
    let written = folder.path().join(format!("newer/sessions/{SESSION}.db"));
    let mut sql = dump(&written);
    // More fields, in the middle of everything.
    for start in [
        "{\"model_chosen\":{",
        "{\"prompt_accepted\":{",
        "{\"replied\":{",
        "{\"stretch_started\":{",
        "{\"changed\":{",
    ] {
        sql = sql.replace(start, &format!("{start}\"mood\":{{\"happy\":[1]}},"));
    }
    let end = r#"{"turn_ended":{"turn":"00000000-0000-0000-0000-000000000001","end":"completed"}}"#;
    assert!(sql.contains(end));
    let sql = sql.replace(
        end,
        &end.replace("\"completed\"", "{\"asleep\":{\"until\":7}}"),
    );
    let file = install(folder.path(), &sql);
    let db = Connection::open(&file).unwrap();
    db.execute_batch(
        r#"ALTER TABLE log ADD COLUMN mood TEXT DEFAULT 'fine';
           ALTER TABLE turns ADD COLUMN mood TEXT;
           CREATE TABLE dreams (id INTEGER PRIMARY KEY, body TEXT NOT NULL);
           INSERT INTO dreams (body) VALUES ('of electric sheep');
           INSERT INTO info (key, value) VALUES ('dream', '{"of":"sheep"}');
           INSERT INTO log (at, turn, kind, body) VALUES (1, NULL, 'dreamt', '{"dreamt":{"of":1}}');
           PRAGMA user_version = 99;"#,
    )
    .unwrap();
    drop(db);

    let (mut player, _, gone) = go_on(folder.path());
    assert_eq!(gone, 2);
    player.reply(vec![says("Fine.")], None);
    let store = player.session;
    drop(store);

    let store = Store::open(folder.path(), Duration::from_secs(5)).unwrap();
    let reader = store.read(SESSION).unwrap();
    let heads = reader.heads(None, 10).unwrap();
    assert_eq!(heads.len(), 8);
    let head = heads.iter().find(|head| head.id == id(1)).unwrap();
    assert_eq!(head.ended.as_ref().unwrap().end, TurnEnd::Completed);
    let first = reader.turn(id(1)).unwrap().unwrap();
    assert_eq!(
        first.head.ended.unwrap().end,
        TurnEnd::Stopped,
        "the closest we know"
    );
    assert_eq!(first.items.len(), 10);

    let db = Connection::open(&file).unwrap();
    let count = |sql: &str| -> i64 { db.query_row(sql, [], |row| row.get(0)).unwrap() };
    assert_eq!(count("PRAGMA user_version"), 99);
    assert_eq!(count("SELECT count(*) FROM dreams"), 1);
    assert_eq!(count("SELECT count(*) FROM info WHERE key = 'dream'"), 1);
    assert_eq!(count("SELECT count(*) FROM log WHERE kind = 'dreamt'"), 1);
    assert_eq!(count("SELECT count(*) FROM log WHERE mood IS NULL"), 0);
}

/// What was said about the third turn is about the first one as well. So if somebody has something late to say about the
/// first one alone, that doesn't take its place.
#[test]
fn a_late_word_about_fewer_turns_replaces_nothing() {
    let folder = temporary_folder();
    write_everything(folder.path());
    let store = Store::open(folder.path(), Duration::from_secs(5)).unwrap();
    let all = || store.read(SESSION).unwrap().all_changed(..).unwrap();
    let now = Timestamp(1_900_000_000_000);
    let (mut session, _) = store.session(SESSION, setup(), now).unwrap();
    let before = all();
    let late = Changed {
        extra: json!({ "title": "`a.rs` was taken back" }),
        ..what_has_changed(id(1), true).unwrap()
    };
    let output = session.handle(now, Input::Changed(late.clone().into()));
    output.unwrap().answer.unwrap();
    assert_eq!(all(), before);
    let first = store.read(SESSION).unwrap().changed(id(1)).unwrap();
    assert_eq!(first, Some(late));
}

/// Everything that a turn can show is in the written files.
#[test]
fn the_written_session_has_everything_in_it() {
    let folder = temporary_folder();
    write_everything(folder.path());
    let store = Store::open(folder.path(), Duration::from_secs(5)).unwrap();
    let reader = store.read(SESSION).unwrap();

    let first = reader.turn(id(1)).unwrap().unwrap();
    let [
        Item::Thinking { took: Some(_), .. },
        Item::Text { .. },
        Item::Call(read),
        Item::Call(shell),
        Item::Call(fly),
        Item::Note { .. },
        Item::FreshStretch {
            why: StretchReason::NewTrust,
            ..
        },
        Item::Call(refused),
        Item::Text { .. },
        Item::Changed(changed),
    ] = &first.items[..]
    else {
        panic!("{:#?}", first.items);
    };
    let end = |call: &sepulkit_core::agent::Call| match &call.state {
        CallState::Ended(result) => (result.end, result.approved, result.left_out.parts > 0),
        state => panic!("{state:?}"),
    };
    assert_eq!(end(read), (CallEnd::Finished, false, true));
    assert_eq!(end(shell), (CallEnd::Finished, true, false));
    assert_eq!(end(fly), (CallEnd::NotRun, false, false));
    assert_eq!(end(refused), (CallEnd::Denied, false, false));

    let whole = |turn, is_late| what_has_changed(id(turn), is_late).unwrap();
    let light = Changed {
        all: "".into(),
        ..whole(1, true)
    };
    assert_eq!(**changed, light, "the last word counts");
    assert_eq!(reader.changed(id(1)).unwrap(), Some(whole(1, true)));
    assert_eq!(reader.changed(id(3)).unwrap(), Some(whole(3, false)));
    assert_eq!(reader.changed(id(5)).unwrap(), None);
    // Before that, another agent has started it, and nobody has said anything about its turn.
    let all = reader.all_changed(..=id(1)).unwrap();
    assert_eq!((all.known, all.unknown), (vec![whole(1, true)], 1));
    assert_eq!(reader.all_changed(..id(10)).unwrap(), AllChanged::default());
    // The third turn is also about the first one. After that, nobody has said anything either, and two of the turns had
    // calls.
    let all = reader.all_changed(..).unwrap();
    assert_eq!((all.known, all.unknown), (vec![whole(3, false)], 3));

    let third = reader.turn(id(3)).unwrap().unwrap();
    let pictures = third.items.iter().find_map(|item| match item {
        Item::Text { text, pictures, .. } => Some((text.len(), &pictures[..])),
        _ => None,
    });
    let Some((length, [picture])) = pictures else {
        panic!("{:#?}", third.items);
    };
    assert_eq!((picture.at, &*picture.address), (length, "out/a.png"));

    // Two of them had to make way for the next one, and people still see all that was finished.
    for (number, text) in [(5, "It's in a.rs."), (7, "It's in b.rs.")] {
        let turn = reader.turn(id(number)).unwrap().unwrap();
        assert_eq!(turn.head.ended.unwrap().end, TurnEnd::Steered);
        assert!(turn.head.usage.cost.unwrap().is_estimate);
        let is_thought =
            |item: &Item| matches!(item, Item::Thinking { text: it, .. } if it == text);
        assert!(turn.items.iter().any(is_thought), "{:#?}", turn.items);
    }
    assert!(reader.cost().unwrap().unwrap().all.is_estimate);

    let log = reader.log(1).unwrap();
    let is_failure = |record: &Record| match record {
        Record::TurnEnded {
            end: TurnEnd::Failed(failure),
            ..
        } => failure.kind == FailureKind::SignInNeeded,
        _ => false,
    };
    assert!(log.iter().any(|entry| is_failure(&entry.record)));
    let had_too_many_bytes = |record: &Record| {
        matches!(
            record,
            Record::RequestFailed {
                bytes: Some(1..),
                ..
            }
        )
    };
    assert!(log.iter().any(|it| had_too_many_bytes(&it.record)));
    let lost_files = |record: &Record| {
        matches!(
            record,
            Record::RequestFailed {
                without_files: true,
                ..
            }
        )
    };
    assert!(log.iter().any(|it| lost_files(&it.record)));
    let has_asked = |record: &Record| matches!(record, Record::Spent { call: Some(_), .. });
    assert!(log.iter().any(|it| has_asked(&it.record)));
    let stretches = log.iter().filter_map(|entry| match &entry.record {
        Record::StretchStarted(stretch) => Some(&**stretch),
        _ => None,
    });
    let stretches: Vec<&Stretch> = stretches.collect();
    let small = stretches.iter();
    let small: Vec<_> = small
        .map(|it| (it.why, it.cleared, it.cleared_images))
        .collect();
    let expected = [
        (StretchReason::First, 0, 0),
        (StretchReason::NewTrust, 0, 0),
        (StretchReason::NewTrust, 0, 0),
        (StretchReason::NewTools, 0, 0),
        (StretchReason::Break, 0, 0),
        (StretchReason::TooLong, 1, 3),
    ];
    assert_eq!(small, expected);

    // Only the first one is another agent's. What kept it in the cache is a part of its turn.
    let short = stretches.iter().map(|it| it.short_cache);
    assert_eq!(
        short.collect::<Vec<_>>(),
        [[true, false], [false; 2], [false; 2]].concat()
    );
    let kept = log.iter().filter_map(|it| match &it.record {
        Record::Refreshed { turn, .. } => Some(*turn),
        _ => None,
    });
    assert_eq!(kept.collect::<Vec<_>>(), [Some(id(10)), None]);
    let usage = reader.turn(id(10)).unwrap().unwrap().head.usage;
    assert_eq!((usage.input, usage.output), (3_000, 141));
}
