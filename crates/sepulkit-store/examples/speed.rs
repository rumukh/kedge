//! Measures what the store costs, with small sessions and with very large ones.
//!
//! ```sh
//! cargo run --release -p sepulkit-store --example speed -- <empty folder>
//! ```
//!
//! It writes about 1.5 GB into the folder and leaves it there.

use std::{
    collections::VecDeque,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use sepulkit_core::{
    agent::{Action, Delivery, Input, Limits, ModelChoice, Prompt, Setup},
    id::{PromptId, SessionId},
    message::{
        AssistantMessage, AssistantPart, Author, NativeReply, Part, StopReason, ToolCall, Usage,
        UserMessage,
    },
    model::ReplyEvent,
    time::Timestamp,
    tool::{CallCheck, ToolOutcome, ToolSpec},
};
use sepulkit_store::{NewSession, Session, Store};
use serde_json::{Value, json, value::RawValue};

const NOW: Timestamp = Timestamp(1_800_000_000_000);

fn setup() -> Setup {
    let tool = |name: &str| ToolSpec {
        name: name.into(),
        description: "Does something useful. ".repeat(20),
        parameters: json!({"type": "object"}),
    };
    Setup {
        system: "You are Sepulkit. ".repeat(400).into(),
        trust: Default::default(),
        tools: Arc::from([tool("shell"), tool("read"), tool("edit"), tool("write")]),
        earlier: Arc::default(),
        limits: Limits::default(),
    }
}

fn new_session() -> NewSession {
    NewSession {
        id: SessionId::new(),
        title: "Speed".into(),
        folder: "somewhere".into(),
        model: ModelChoice::unknown("m"),
    }
}

fn prompt() -> Input {
    Input::Prompt(Prompt {
        id: PromptId::new(),
        message: UserMessage {
            author: Author::User,
            parts: vec![Part::Text("Please go on with the next part of it.".into())],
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
    })
}

#[derive(Default)]
struct Times(Vec<(&'static str, Duration)>);

impl Times {
    fn measure<T>(&mut self, name: &'static str, work: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = work();
        self.0.push((name, start.elapsed()));
        result
    }

    fn print(&self, title: &str) {
        println!("\n{title}");
        let mut names: Vec<&str> = Vec::new();
        for (name, _) in &self.0 {
            if !names.contains(name) {
                names.push(name);
            }
        }
        for name in names {
            let all = self.0.iter().filter(|(it, _)| *it == name);
            let mut all: Vec<Duration> = all.map(|(_, time)| *time).collect();
            all.sort();
            let at = |percent: usize| all[(all.len() - 1) * percent / 100];
            println!(
                "  {name:<34} {:>4}x  median {:>9.2?}  95% {:>9.2?}  longest {:>9.2?}",
                all.len(),
                at(50),
                at(95),
                at(100)
            );
        }
    }
}

/// A model that calls a tool `calls` times and then ends the turn. The thinking and the outputs
/// have the sizes that are usual for coding.
fn run_turn(session: &mut Session, calls: usize, output: usize) -> PromptId {
    let prompt = prompt();
    let Input::Prompt(Prompt { id, .. }) = &prompt else {
        unreachable!();
    };
    let turn = *id;
    let mut inputs = VecDeque::from([prompt]);
    let mut left = calls;
    let mut read = 8_000;
    while let Some(input) = inputs.pop_front() {
        for action in session.handle(NOW, input).unwrap().actions {
            match action {
                Action::Ask { id, .. } => {
                    let mut parts = vec![AssistantPart::Text("I'll look at that.".into())];
                    if left > 0 {
                        parts.push(AssistantPart::ToolCall(ToolCall {
                            id: "0".into(),
                            name: "shell".into(),
                            arguments: json!({"command": "cat src/main.rs", "n": left}).to_string(),
                        }));
                    }
                    left = left.saturating_sub(1);
                    read += output as u64 * 2 / 7 + 1_000;
                    let body = format!(r#"[{{"signature":"{}"}}]"#, "Zm9v".repeat(500));
                    let reply = AssistantMessage {
                        model: "m".into(),
                        parts,
                        native: Some(NativeReply {
                            api: "anthropic-messages".into(),
                            body: Arc::from(RawValue::from_string(body).unwrap()),
                        }),
                        stop: StopReason::ToolCalls,
                        usage: Some(Usage {
                            input: if read > 200_000 { 0 } else { read },
                            ..Usage::default()
                        }),
                    };
                    if read > 200_000 {
                        read = 60_000;
                    }
                    let event = ReplyEvent::Finished(Box::new(reply));
                    inputs.push_back(Input::Reply { request: id, event });
                }
                Action::Check(work) => {
                    let check = Ok(CallCheck {
                        title: "Run cat src/main.rs".into(),
                        read_only: false,
                        needs_approval: None,
                        details: Value::Null,
                    });
                    let call = work.call;
                    inputs.push_back(Input::Checked { call, check });
                }
                Action::Run(work) => {
                    let outcome = ToolOutcome {
                        parts: vec![Part::Text("let x = 1;\n".repeat(output / 11))],
                        details: json!({"exit_code": 0}),
                        ..ToolOutcome::default()
                    };
                    let call = work.call;
                    inputs.push_back(Input::Ran { call, outcome });
                }
                _ => {}
            }
        }
    }
    turn
}

fn small_sessions(folder: &Path) {
    let mut times = Times::default();
    for _ in 0..40 {
        let store = times.measure("open the store", || {
            Store::open(folder, Duration::from_secs(1)).unwrap()
        });
        let new = new_session();
        let id = new.id;
        let mut session = times.measure("create a session", || {
            store.create(new, setup(), NOW).unwrap()
        });
        session.handle(NOW, Input::Release).unwrap();
        times.measure("save the first prompt, ask", || {
            session.handle(NOW, prompt()).unwrap()
        });
        for _ in 0..5 {
            times.measure("save a waiting prompt", || {
                session.handle(NOW, prompt()).unwrap()
            });
        }
        times.measure("close the session", || drop(session));
        let opened = times.measure("open the session", || {
            store.session(id, setup(), NOW).unwrap()
        });
        let reader = times.measure("open a reader", || store.read(id).unwrap());
        times.measure("read 20 heads", || reader.heads(None, 20).unwrap());
        drop((reader, opened));
        times.measure("list the sessions", || store.list().unwrap());
        store.delete(id).unwrap();
        times.measure("close the store", || drop(store));
    }
    times.print("Small sessions");
}

fn many_sessions(folder: &Path) {
    let store = Store::open_for_simulation(folder, 1).unwrap();
    for _ in 0..250 {
        let mut session = store.create(new_session(), setup(), NOW).unwrap();
        session.handle(NOW, Input::Release).unwrap();
        run_turn(&mut session, 5, 3_000);
        session.handle(NOW, prompt()).unwrap();
    }
    drop(store);
    let mut times = Times::default();
    let open = || Store::open(folder, Duration::from_secs(1)).unwrap();
    let store = times.measure("open the store", open);
    times.measure("list them", || store.list().unwrap());
    let ids = times.measure("which are unfinished", || store.unfinished().unwrap());
    assert_eq!(ids.len(), 250);
    let sessions: Vec<_> = times.measure("open all of them", || {
        let sessions = ids.iter().map(|id| {
            let start = Instant::now();
            let session = store.session(*id, setup(), NOW).unwrap();
            (session, start.elapsed())
        });
        sessions.collect()
    });
    for (_, time) in &sessions {
        times.0.push(("open one of them", *time));
    }
    times.measure("close all of them", || drop(sessions));
    drop(store);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(folder.join(format!("index.db{suffix}")));
    }
    let store = times.measure("open the store without an index", open);
    times.measure("list without an index", || store.list().unwrap());
    times.print("250 sessions with unfinished work");
}

fn large_session(folder: &Path, megabytes: usize) {
    let new = new_session();
    let id = new.id;
    let store = Store::open_for_simulation(folder, 1).unwrap();
    let mut session = store.create(new, setup(), NOW).unwrap();
    session.handle(NOW, Input::Release).unwrap();
    let file = folder.join(format!("sessions/{id}.db"));
    while std::fs::metadata(&file).unwrap().len() < megabytes as u64 * 1_000_000 {
        run_turn(&mut session, 40, 24_000);
    }
    let longest = run_turn(&mut session, 800, 24_000);
    drop((session, store));

    let store = Store::open(folder, Duration::from_secs(1)).unwrap();
    let mut times = Times::default();
    let mut turns = 0;
    for _ in 0..20 {
        let reader = times.measure("open it to show it", || store.read(id).unwrap());
        let heads = times.measure("read 20 heads", || reader.heads(None, 20).unwrap());
        turns = times.measure("read all heads", || {
            reader.heads(None, usize::MAX).unwrap().len()
        });
        assert_eq!(heads.len(), 20.min(turns));
        let turn = times.measure("read a turn with 800 calls", || {
            reader.turn(longest).unwrap().unwrap()
        });
        assert!(turn.items.len() > 1_600);
        let call = turn.items.iter().rev().find_map(|item| match item {
            sepulkit_core::agent::Item::Call(call) => Some(call.id),
            _ => None,
        });
        times.measure("read one large output", || {
            reader.call(call.unwrap()).unwrap().unwrap()
        });
        drop(reader);
        let (mut session, _) = times.measure("open it to go on", || {
            store.session(id, setup(), NOW).unwrap()
        });
        session.handle(NOW, Input::Release).unwrap();
        let output = times.measure("save a prompt, ask", || {
            session.handle(NOW, prompt()).unwrap()
        });
        let asks = output
            .actions
            .iter()
            .any(|it| matches!(it, Action::Ask { .. }));
        assert!(asks);
        let turn = session.agent().turn().unwrap();
        times.measure("stop", || {
            session.handle(NOW, Input::Stop { turn }).unwrap()
        });
        times.measure("close it", || drop(session));
    }
    let size = std::fs::metadata(&file).unwrap().len() / 1_000_000;
    times.print(&format!("One session of {size} MB with {turns} turns"));
}

fn main() {
    let folder = std::env::args().nth(1).expect("which folder?");
    let folder = Path::new(&folder);
    small_sessions(&folder.join("small"));
    many_sessions(&folder.join("many"));
    for megabytes in [4, 800] {
        large_session(&folder.join(format!("{megabytes}")), megabytes);
    }
}
