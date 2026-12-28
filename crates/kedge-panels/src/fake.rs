//! A host for tests. The test decides when it answers.

use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use kedge_link::client::Failure;
use serde_json::Value;
use tokio::sync::oneshot;

use crate::door::Host;

pub type Answer = Result<Value, Failure>;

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
}

impl Fake {
    /// What has come without an answer yet.
    pub fn asked(&self, method: &str) -> Vec<Value> {
        let open = self.open.lock().unwrap();
        let asked = open.iter().filter(|asked| asked.method == method);
        asked.map(|asked| asked.params.clone()).collect()
    }

    /// Answers the first of these, and returns what it was.
    pub fn answer(&self, method: &str, answer: Answer) -> Value {
        let asked = {
            let mut open = self.open.lock().unwrap();
            let place = open.iter().position(|asked| asked.method == method);
            open.remove(place.unwrap_or_else(|| panic!("nobody has asked for {method}")))
        };
        let _ = asked.answer.send(answer);
        asked.params
    }

    pub fn happened(&self) -> Vec<&'static str> {
        self.all.lock().unwrap().clone()
    }
}

impl Host for Fake {
    fn request(&self, method: &'static str, params: Value) -> BoxFuture<'static, Answer> {
        let (answer, answered) = oneshot::channel();
        self.all.lock().unwrap().push(method);
        self.open.lock().unwrap().push(Asked {
            method,
            params,
            answer,
        });
        Box::pin(async move { answered.await.unwrap_or(Err(Failure::Closed)) })
    }

    fn subscribe(&self, _: String) -> BoxFuture<'static, Result<(), Failure>> {
        self.all.lock().unwrap().push("open");
        Box::pin(async { Ok(()) })
    }

    fn unsubscribe(&self, _: &str) {
        self.all.lock().unwrap().push("close");
    }
}
