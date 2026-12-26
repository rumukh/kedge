//! Measures what the store costs. Run it with `--release`.

use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use kedge_core::{
    agent::{Delivery, Input, Limits, ModelChoice, Prompt, Setup},
    id::{PromptId, SessionId},
    message::{Author, Part, UserMessage},
    time::Timestamp,
};
use kedge_store::{NewSession, Store};
use serde_json::Value;

fn setup() -> Setup {
    Setup {
        system: "You are Kedge.".into(),
        tools: Arc::from([]),
        limits: Limits::default(),
    }
}

fn timed<T>(name: &str, times: &mut Vec<(String, Duration)>, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = work();
    times.push((name.to_owned(), start.elapsed()));
    result
}

fn prompt(delivery: Delivery) -> Input {
    Input::Prompt(Prompt {
        id: PromptId::new(),
        message: UserMessage {
            author: Author::User,
            parts: vec![Part::Text("Hello".into())],
        },
        delivery,
        model: None,
        extra: Value::Null,
    })
}

fn main() {
    let folder = tempfile::tempdir().unwrap();
    let path: &Path = folder.path();
    let now = Timestamp(1_800_000_000_000);
    let mut times = Vec::new();
    let id = SessionId::new();
    for _ in 0..20 {
        let store = timed("open the store", &mut times, || {
            Store::open(path, Duration::ZERO).unwrap()
        });
        let new = NewSession {
            id: SessionId::new(),
            title: "t".into(),
            folder: "f".into(),
            model: ModelChoice {
                model: "m".into(),
                effort: None,
                max_input_tokens: 0,
                accepts_images: true,
            },
        };
        let id2 = new.id;
        let mut session = timed("create a session", &mut times, || {
            store.create(new, setup(), now).unwrap()
        });
        timed("first prompt", &mut times, || {
            session.handle(now, prompt(Delivery::Queue)).unwrap()
        });
        timed("next prompt", &mut times, || {
            session.handle(now, prompt(Delivery::Queue)).unwrap()
        });
        timed("next prompt", &mut times, || {
            session.handle(now, prompt(Delivery::Queue)).unwrap()
        });
        timed("close a session", &mut times, || drop(session));
        let session = timed("open a session", &mut times, || {
            store.session(id2, setup(), now).unwrap()
        });
        let reader = timed("open a reader", &mut times, || store.read(id2).unwrap());
        timed("read the heads", &mut times, || {
            reader.heads(None, 20).unwrap()
        });
        timed("close a reader", &mut times, || drop(reader));
        timed("close a session", &mut times, || drop(session));
        timed("list", &mut times, || store.list().unwrap());
        timed("close the store", &mut times, || drop(store));
    }
    let _ = id;
    let mut names: Vec<&String> = Vec::new();
    for (name, _) in &times {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    for name in names {
        let mut all: Vec<Duration> = times
            .iter()
            .filter(|(it, _)| it == name)
            .map(|(_, time)| *time)
            .collect();
        all.sort();
        println!(
            "{name:<20} median {:>8.2?}  longest {:>8.2?}",
            all[all.len() / 2],
            all[all.len() - 1]
        );
    }
}
