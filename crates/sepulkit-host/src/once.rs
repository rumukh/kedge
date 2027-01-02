//! Requests that are only done once, however often they come.
//!
//! After a lost connection, a client sends everything again that has no answer yet. For prompts and
//! approvals, an ID says that they're the same, even after a restart of the host. The rest changes
//! something that somebody else may have changed back by then, for example what a device may do. So
//! the host remembers what came of the last ones.
//!
//! The next host knows nothing of this. For most of them, that doesn't matter, because they say how
//! something should be. If it's about more rights, the client doesn't ask that one again. What
//! extensions have to do has its own IDs, see [`extensions`](crate::extensions).

use std::{
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use sepulkit_link::{
    automations::CHANGE_AUTOMATION,
    devices::{CHANGE_DEVICE, REMOVE_DEVICE},
    extension::{
        ALLOW_ALL, DISPATCH, IMPORT, MOVE_SESSION, SIGN_IN, SIGN_OUT, STOP_HOST, TRUST_FOLDER,
        USE_MODEL,
    },
    remote::key::DeviceId,
    sources::REMOVE_SOURCE,
    versions::UPDATE,
};
use serde_json::value::RawValue;

use crate::{hub::Reply, rpc::Fault};

/// Only Sepulkit's own clients send these, and they never use the ID of a request for another one.
const ONCE: [&str; 14] = [
    ALLOW_ALL,
    CHANGE_AUTOMATION,
    CHANGE_DEVICE,
    DISPATCH,
    IMPORT,
    MOVE_SESSION,
    REMOVE_DEVICE,
    REMOVE_SOURCE,
    SIGN_IN,
    SIGN_OUT,
    STOP_HOST,
    TRUST_FOLDER,
    UPDATE,
    USE_MODEL,
];

/// A client may be away for hours before it asks again, and others go on in the meantime.
const MOST: usize = 5_000;

/// So many connections can wait for the answer to the same request. More than one only happens after
/// outages, and then all but the last one are dead.
const MOST_WAITING: usize = 64;

/// Says which request it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    /// The method and its parameters, in case another program numbers its requests in another way.
    /// It comes first because it tells most of them apart.
    content: u64,
    id: Box<str>,
    client: Arc<str>,
    device: Option<DeviceId>,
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
        if !ONCE.contains(&method) {
            return None;
        }
        let mut hasher = DefaultHasher::new();
        (method, params.get()).hash(&mut hasher);
        Some(Self {
            content: hasher.finish(),
            id: id.get().into(),
            client: client.into(),
            device,
        })
    }
}

/// As JSON, so that it doesn't have to be written again.
pub type Outcome = Result<Arc<RawValue>, Fault>;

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
    /// returns the reply, and whoever gets it has to do what the request says.
    ///
    /// If it isn't `allowed`, only the answer to an old one counts, and nothing is remembered.
    pub fn enter(self: &Arc<Self>, key: Key, reply: Reply, allowed: bool) -> Option<Reply> {
        let mut known = self.lock();
        let Some((_, state)) = known.iter_mut().find(|(it, _)| *it == key) else {
            if !allowed {
                return Some(reply);
            }
            known.push_back((key.clone(), State::UnderWay(Vec::new())));
            let is_done = |(_, state): &(Key, State)| matches!(state, State::Done(_));
            if known.len() > MOST
                && let Some(oldest) = known.iter().position(is_done)
            {
                known.remove(oldest);
            }
            return Some(reply.once(self.clone(), key));
        };
        let outcome = match state {
            State::UnderWay(waiting) => {
                // Each connection gets one answer.
                if waiting
                    .iter()
                    .any(|it| it.connection() == reply.connection())
                {
                    reply.forget();
                    return None;
                }
                if waiting.len() >= MOST_WAITING {
                    waiting.remove(0).forget();
                }
                waiting.push(reply);
                return None;
            }
            State::Done(outcome) => outcome.clone(),
        };
        drop(known);
        reply.send(outcome.as_deref().map_err(Fault::clone));
        None
    }

    /// `None` means that nothing was done, so somebody can try it once more.
    pub fn end(&self, key: &Key, outcome: Option<Outcome>) {
        let state = {
            let mut known = self.lock();
            let Some(at) = known.iter().rposition(|(it, _)| it == key) else {
                return;
            };
            match &outcome {
                Some(outcome) => {
                    let done = State::Done(outcome.clone());
                    std::mem::replace(&mut known[at].1, done)
                }
                None => match known.remove(at) {
                    Some((_, state)) => state,
                    None => return,
                },
            }
        };
        if let (State::UnderWay(waiting), Some(outcome)) = (state, outcome) {
            for reply in waiting {
                reply.send(outcome.as_deref().map_err(Fault::clone));
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use sepulkit_link::devices::Rights;
    use serde_json::Value;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::hub::{Hub, outbox};

    #[test]
    fn a_request_that_comes_again_gets_the_first_answer() {
        let hub = Arc::new(Hub::new(0, CancellationToken::new()));
        let once = Arc::new(Once::default());
        let (outbox, mut outgoing) = outbox(CancellationToken::new(), None);
        let connect = || hub.connect(outbox.clone(), Rights::Full);
        let connection = connect();
        let raw = |text: &str| RawValue::from_string(text.into()).unwrap();
        let key = |id: &str, params: &str| {
            Key::new(None, "a", &raw(id), TRUST_FOLDER, &raw(params)).unwrap()
        };
        let reply_to = |connection| Reply::new(hub.clone(), connection, raw("7"));
        let reply = || reply_to(connection);
        let enter = |key, reply| once.enter(key, reply, true);
        let mut answers = || {
            let frames = std::iter::from_fn(|| outgoing.try_next());
            let read = |frame: &str| serde_json::from_str::<Value>(frame).unwrap();
            frames
                .map(|it| read(&it)["result"].clone())
                .collect::<Vec<_>>()
        };

        let first = enter(key("7", "{}"), reply()).unwrap();
        // The client has come back twice, and once it has asked twice.
        let others = [connect(), connect()];
        for connection in [others[0], others[0], others[1]] {
            assert!(enter(key("7", "{}"), reply_to(connection)).is_none());
        }
        assert_eq!(answers(), [Value::Null; 0], "it's still under way");
        first.send(Ok("done"));
        assert_eq!(answers(), ["done"; 3]);
        assert!(enter(key("7", "{}"), reply()).is_none());
        assert_eq!(answers(), ["done"]);

        // Something else is something else, and what was never done can be tried again.
        assert!(enter(key("8", "{}"), reply()).is_some());
        assert!(enter(key("7", "[]"), reply()).is_some());
        drop(enter(key("9", "{}"), reply()));
        assert!(enter(key("9", "{}"), reply()).is_some());

        // Whoever has lost their rights still gets the old answers, but leaves nothing new behind.
        for _ in 0..2 {
            assert!(once.enter(key("10", "{}"), reply(), false).is_some());
        }
        answers();
        assert!(once.enter(key("7", "{}"), reply(), false).is_none());
        assert_eq!(answers(), ["done"]);

        // After many outages, whoever is here now gets the answer.
        let first = enter(key("11", "{}"), reply()).unwrap();
        for _ in 0..MOST_WAITING {
            let dead = connect();
            assert!(enter(key("11", "{}"), reply_to(dead)).is_none());
            hub.disconnect(dead);
        }
        assert!(enter(key("11", "{}"), reply_to(connect())).is_none());
        first.send(Ok("done"));
        assert_eq!(answers(), ["done"; 2]);
        assert_eq!(
            Key::new(None, "a", &raw("1"), "listSessions", &raw("{}")),
            None
        );
    }
}
