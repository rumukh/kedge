//! A host for tests. The test decides when it answers.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use futures_util::future::BoxFuture;
use sepulkit_link::client::Failure;
use serde_json::Value;
use tokio::sync::oneshot;

use crate::door::Host;

pub type Answer = Result<Value, Failure>;

/// What a panel asks for when somebody looks at it.
pub const OPEN: &str = "open";
pub const CLOSE: &str = "close";

struct Asked {
    method: &'static str,
    params: Value,
    answer: oneshot::Sender<Answer>,
}

#[derive(Clone, Default)]
pub struct Fake {
    /// What has no answer yet.
    open: Arc<Mutex<Vec<Asked>>>,
    /// Everything that has ever come, in this order.
    all: Arc<Mutex<Vec<&'static str>>>,
    opens_slowly: Arc<AtomicBool>,
}

impl Fake {
    /// From now on, [`OPEN`] needs an answer, too.
    pub fn open_slowly(&self) {
        self.opens_slowly.store(true, Ordering::Relaxed);
    }

    /// What has come without an answer yet.
    pub fn asked(&self, method: &str) -> Vec<Value> {
        let open = self.open.lock().unwrap();
        let asked = open.iter().filter(|asked| asked.method == method);
        asked.map(|asked| asked.params.clone()).collect()
    }

    /// Answers the first of these, and returns what it was.
    pub fn answer(&self, method: &str, answer: Answer) -> Value {
        self.answer_nth(method, 0, answer)
    }

    pub fn answer_nth(&self, method: &str, index: usize, answer: Answer) -> Value {
        let asked = {
            let mut open = self.open.lock().unwrap();
            let mut places = open.iter().enumerate();
            let mut places = places.by_ref().filter(|(_, asked)| asked.method == method);
            let place = places.nth(index).map(|(place, _)| place);
            open.remove(place.unwrap_or_else(|| panic!("nobody has asked for {method}")))
        };
        let _ = asked.answer.send(answer);
        asked.params
    }

    pub fn happened(&self) -> Vec<&'static str> {
        self.all.lock().unwrap().clone()
    }

    fn hear(&self, method: &'static str, params: Value) -> oneshot::Receiver<Answer> {
        let (answer, answered) = oneshot::channel();
        self.all.lock().unwrap().push(method);
        self.open.lock().unwrap().push(Asked {
            method,
            params,
            answer,
        });
        answered
    }
}

/// As with a real one, requests only go out once somebody waits for the answer.
impl Host for Fake {
    fn request(&self, method: &'static str, params: Value) -> BoxFuture<'static, Answer> {
        let host = self.clone();
        Box::pin(async move {
            let answered = host.hear(method, params);
            answered.await.unwrap_or(Err(Failure::Closed))
        })
    }

    fn request_now(&self, method: &'static str, params: Value) -> BoxFuture<'static, Answer> {
        self.request(method, params)
    }

    fn subscribe(&self, _: String) -> BoxFuture<'static, Result<(), Failure>> {
        let host = self.clone();
        Box::pin(async move {
            let answered = host.hear(OPEN, Value::Null);
            if !host.opens_slowly.load(Ordering::Relaxed) {
                host.answer(OPEN, Ok(Value::Null));
            }
            answered.await.unwrap_or(Err(Failure::Closed)).map(drop)
        })
    }

    fn unsubscribe(&self, _: &str) {
        self.all.lock().unwrap().push(CLOSE);
    }
}
