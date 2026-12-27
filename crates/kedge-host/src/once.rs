//! Requests that are only done once, however often they come.
//!
//! After a lost connection, a client sends everything again that has no answer yet. For prompts and
//! approvals, an ID says that they're the same, even after a restart of the host. The rest changes
//! something that somebody else may have changed back by then, for example what a device may do. So
//! the host remembers what came of the last ones.

use std::{
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use kedge_link::{
    devices::{CHANGE_DEVICE, REMOVE_DEVICE},
    extension::{
        DISPATCH, IMPORT, MOVE_SESSION, SIGN_IN, SIGN_OUT, STOP_HOST, TRUST_FOLDER, USE_MODEL,
    },
    remote::key::DeviceId,
};
use serde_json::{Value, value::RawValue};

use crate::{hub::Reply, rpc::Fault};

/// Only Kedge's own clients send these, and they never use the ID of a request for another one.
const ONCE: [&str; 10] = [
    CHANGE_DEVICE,
    DISPATCH,
    IMPORT,
    MOVE_SESSION,
    REMOVE_DEVICE,
    SIGN_IN,
    SIGN_OUT,
    STOP_HOST,
    TRUST_FOLDER,
    USE_MODEL,
];

/// More than a client can have under way when it loses its connection.
const MOST: usize = 1_000;

/// Says which request it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    device: Option<DeviceId>,
    client: Arc<str>,
    id: Box<str>,
    /// The method and its parameters, in case another program numbers its requests in another way.
    content: u64,
}

impl Key {
    /// `None` if it doesn't matter how often this is done.
    pub fn new(
        device: Option<DeviceId>,
        client: &str,
        id: &RawValue,
        method: &str,
        params: &RawValue,
    ) -> Option<Self> {
        let mut hasher = DefaultHasher::new();
        (method, params.get()).hash(&mut hasher);
        ONCE.contains(&method).then(|| Self {
            device,
            client: client.into(),
            id: id.get().into(),
            content: hasher.finish(),
        })
    }
}

pub type Outcome = Result<Value, Fault>;

enum State {
    /// These want to know as well what comes of it.
    UnderWay(Vec<Reply>),
    Done(Outcome),
}

#[derive(Default)]
pub struct Once(Mutex<VecDeque<(Key, State)>>);

impl Once {
    fn lock(&self) -> MutexGuard<'_, VecDeque<(Key, State)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// If the request was here before, the reply gets what came of it, now or later. Otherwise, this
    /// returns the reply.
    pub fn look_up(&self, key: &Key, reply: Reply) -> Option<Reply> {
        let mut known = self.lock();
        let outcome = match known.iter_mut().find(|(it, _)| it == key) {
            None => return Some(reply),
            Some((_, State::UnderWay(waiting))) => {
                waiting.push(reply);
                return None;
            }
            Some((_, State::Done(outcome))) => outcome.clone(),
        };
        drop(known);
        reply.send(outcome);
        None
    }

    /// From now on, somebody is doing it.
    pub fn begin(&self, key: Key) {
        let mut known = self.lock();
        known.push_back((key, State::UnderWay(Vec::new())));
        if known.len() > MOST {
            // Whoever waits for the oldest one gets to know that something is wrong.
            let oldest = known.pop_front();
            drop(known);
            drop(oldest);
        }
    }

    /// `None` means that nothing was done, so somebody can try it once more.
    pub fn end(&self, key: &Key, outcome: Option<Outcome>) {
        let waiting = {
            let mut known = self.lock();
            let Some(at) = known.iter().position(|(it, _)| it == key) else {
                return;
            };
            let state = match &outcome {
                Some(outcome) => {
                    let done = State::Done(outcome.clone());
                    std::mem::replace(&mut known[at].1, done)
                }
                None => match known.remove(at) {
                    Some((_, state)) => state,
                    None => return,
                },
            };
            match state {
                State::UnderWay(waiting) => waiting,
                State::Done(_) => Vec::new(),
            }
        };
        if let Some(outcome) = outcome {
            waiting.into_iter().for_each(|it| it.send(outcome.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use kedge_link::devices::Rights;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::hub::{Hub, outbox};

    #[test]
    fn a_request_that_comes_again_gets_the_first_answer() {
        let hub = Arc::new(Hub::new(0, CancellationToken::new()));
        let once = Arc::new(Once::default());
        let (outbox, mut outgoing) = outbox(CancellationToken::new());
        let connection = hub.connect(outbox, Rights::Full);
        let raw = |text: &str| RawValue::from_string(text.into()).unwrap();
        let key = |id: &str, params: &str| {
            Key::new(None, "a", &raw(id), TRUST_FOLDER, &raw(params)).unwrap()
        };
        let reply = || Reply::new(hub.clone(), connection, raw("7"));
        let mut answers = || {
            let frames = std::iter::from_fn(|| outgoing.try_next());
            let read = |frame: &str| serde_json::from_str::<Value>(frame).unwrap();
            frames
                .map(|it| read(&it)["result"].clone())
                .collect::<Vec<_>>()
        };

        let first = once.look_up(&key("7", "{}"), reply()).unwrap();
        once.begin(key("7", "{}"));
        let first = first.once(once.clone(), key("7", "{}"));
        assert!(once.look_up(&key("7", "{}"), reply()).is_none());
        assert_eq!(answers(), [Value::Null; 0], "it's still under way");
        first.send(Ok("done"));
        assert_eq!(answers(), ["done", "done"]);
        assert!(once.look_up(&key("7", "{}"), reply()).is_none());
        assert_eq!(answers(), ["done"]);

        // Something else is something else, and what was never done can be tried again.
        assert!(once.look_up(&key("8", "{}"), reply()).is_some());
        assert!(once.look_up(&key("7", "[]"), reply()).is_some());
        once.begin(key("9", "{}"));
        drop(reply().once(once.clone(), key("9", "{}")));
        assert!(once.look_up(&key("9", "{}"), reply()).is_some());
        assert_eq!(
            Key::new(None, "a", &raw("1"), "listSessions", &raw("{}")),
            None
        );
    }
}
