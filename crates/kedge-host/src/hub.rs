//! Who gets which message.
//!
//! Every channel has one owner, for example the thread of a session. Only the owner publishes
//! its actions and attaches new subscribers. So a subscriber gets a state and then every later
//! action, without a gap and without a repetition.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use ahp_types::{
    actions::{ActionOrigin, StateAction},
    common::Uri,
};
use serde::Serialize;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_util::sync::CancellationToken;

use crate::rpc::{self, Fault, Frame, RequestId};

/// The log is for clients that reconnect. Those that come later get whole states instead.
const LONGEST_LOG: usize = 10_000;
const LARGEST_LOG: usize = 16 * 1024 * 1024;

/// After this long without subscribers, nobody comes back for the actions of a channel.
const FORGET_CHANNEL: Duration = Duration::from_secs(600);

/// A client that lets this many bytes pile up is stuck.
const LARGEST_QUEUE: usize = 512 * 1024 * 1024;

pub type ConnectionId = u64;

pub struct Hub {
    inner: Mutex<Inner>,
    connections: AtomicU64,
}

struct Inner {
    /// The number of the last action. It goes up over all channels.
    last: u64,
    log: VecDeque<Logged>,
    log_size: usize,
    /// Actions up to this one aren't in the log any more.
    forgotten: u64,
    channels: HashMap<Uri, Channel>,
    /// Channels that existed once, but don't any more.
    closed: HashSet<Uri>,
    connections: HashMap<ConnectionId, Connection>,
}

struct Logged {
    number: u64,
    channel: Uri,
    frame: Frame,
    /// The client that this was for, if not for everyone.
    only_for: Option<Arc<str>>,
}

struct Channel {
    /// The log has all actions of this channel after this one.
    since: u64,
    subscribers: HashSet<ConnectionId>,
    left_alone: Option<Instant>,
}

struct Connection {
    client: Arc<str>,
    outbox: Outbox,
    channels: HashMap<Uri, Subscription>,
}

#[derive(Default)]
struct Subscription {
    /// How many states are on their way to the client.
    waiting: usize,
    /// What happens after the first of them. It has to arrive after the last one.
    held: Vec<(u64, Frame)>,
    /// The oldest turn that the client has.
    oldest: Option<String>,
}

/// The messages for one client.
#[derive(Clone)]
pub struct Outbox {
    queue: UnboundedSender<Frame>,
    size: Arc<AtomicUsize>,
    /// Ends the connection.
    pub end: CancellationToken,
}

pub struct Outgoing {
    queue: UnboundedReceiver<Frame>,
    size: Arc<AtomicUsize>,
}

pub fn outbox(end: CancellationToken) -> (Outbox, Outgoing) {
    let (sender, queue) = unbounded_channel();
    let size = Arc::new(AtomicUsize::new(0));
    let outbox = Outbox {
        queue: sender,
        size: size.clone(),
        end,
    };
    (outbox, Outgoing { queue, size })
}

impl Outbox {
    pub fn send(&self, frame: Frame) {
        let size = self.size.fetch_add(frame.len(), Ordering::Relaxed);
        if size > LARGEST_QUEUE && !self.end.is_cancelled() {
            tracing::warn!("dropped a client that doesn't read what it gets");
            self.end.cancel();
        }
        let _ = self.queue.send(frame);
    }
}

impl Outgoing {
    pub async fn next(&mut self) -> Option<Frame> {
        let frame = self.queue.recv().await?;
        self.size.fetch_sub(frame.len(), Ordering::Relaxed);
        Some(frame)
    }

    /// What's already there.
    pub fn try_next(&mut self) -> Option<Frame> {
        let frame = self.queue.try_recv().ok()?;
        self.size.fetch_sub(frame.len(), Ordering::Relaxed);
        Some(frame)
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

/// What has happened while a client was away.
pub struct Missed {
    pub actions: Vec<Frame>,
    /// These channels don't exist any more.
    pub gone: Vec<Uri>,
}

impl Hub {
    /// `first` has to be higher than all numbers of earlier hosts, so that clients of those are
    /// recognised.
    pub fn new(first: u64) -> Self {
        Self {
            inner: Mutex::new(Inner {
                last: first,
                log: VecDeque::new(),
                log_size: 0,
                forgotten: first,
                channels: HashMap::new(),
                closed: HashSet::new(),
                connections: HashMap::new(),
            }),
            connections: AtomicU64::new(1),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn last_number(&self) -> u64 {
        self.lock().last
    }

    pub fn connect(&self, outbox: Outbox) -> ConnectionId {
        let id = self.connections.fetch_add(1, Ordering::Relaxed);
        let connection = Connection {
            client: "".into(),
            outbox,
            channels: HashMap::new(),
        };
        self.lock().connections.insert(id, connection);
        id
    }

    /// The client has said who it is.
    pub fn introduce(&self, id: ConnectionId, client: &str) {
        if let Some(connection) = self.lock().connections.get_mut(&id) {
            connection.client = client.into();
        }
    }

    pub fn disconnect(&self, id: ConnectionId) {
        let mut inner = self.lock();
        if let Some(connection) = inner.connections.remove(&id) {
            for channel in connection.channels.into_keys() {
                inner.leave(id, &channel);
            }
        }
    }

    /// Sends something only to this client, for example an answer.
    pub fn send(&self, id: ConnectionId, frame: Frame) {
        if let Some(connection) = self.lock().connections.get(&id) {
            connection.outbox.send(frame);
        }
    }

    /// From now on, the connection gets what happens in this channel. But everything is held back
    /// until [`Hub::deliver`] has sent the state, which is the one after the action with the
    /// returned number. `None` if the connection is gone.
    ///
    /// Only for the owner of the channel.
    pub fn attach(&self, id: ConnectionId, channel: &str) -> Option<u64> {
        let mut inner = self.lock();
        let last = inner.last;
        let connection = inner.connections.get_mut(&id)?;
        let subscription = connection.channels.entry(channel.to_owned()).or_default();
        subscription.waiting += 1;
        inner.join(id, channel);
        Some(last)
    }

    /// Sends the states of these channels, all in one message, and then what was held back.
    pub fn deliver<'a>(
        &self,
        id: ConnectionId,
        states: Frame,
        channels: impl IntoIterator<Item = &'a str>,
    ) {
        let mut inner = self.lock();
        let Some(connection) = inner.connections.get_mut(&id) else {
            return;
        };
        connection.outbox.send(states);
        let mut held = Vec::new();
        for channel in channels {
            if let Some(subscription) = connection.channels.get_mut(channel) {
                subscription.waiting = subscription.waiting.saturating_sub(1);
                if subscription.waiting == 0 {
                    held.append(&mut subscription.held);
                }
            }
        }
        held.sort_by_key(|(number, _)| *number);
        for (_, frame) in held {
            connection.outbox.send(frame);
        }
    }

    /// Remembers how far back the client can look in a chat.
    pub fn set_oldest_turn(&self, id: ConnectionId, channel: &str, turn: Option<String>) {
        let mut inner = self.lock();
        let connection = inner.connections.get_mut(&id);
        let subscription = connection.and_then(|it| it.channels.get_mut(channel));
        if let Some(subscription) = subscription {
            subscription.oldest = turn;
        }
    }

    pub fn oldest_turn(&self, id: ConnectionId, channel: &str) -> Option<String> {
        let inner = self.lock();
        let subscription = inner.connections.get(&id)?.channels.get(channel)?;
        subscription.oldest.clone()
    }

    pub fn detach(&self, id: ConnectionId, channel: &str) {
        let mut inner = self.lock();
        let connection = inner.connections.get_mut(&id);
        if connection.is_some_and(|it| it.channels.remove(channel).is_some()) {
            inner.leave(id, channel);
        }
    }

    /// The channel doesn't exist any more.
    pub fn close(&self, uri: &str) {
        let mut inner = self.lock();
        let channel = inner.channels.remove(uri);
        for id in channel.into_iter().flat_map(|it| it.subscribers) {
            if let Some(connection) = inner.connections.get_mut(&id) {
                connection.channels.remove(uri);
            }
        }
        // Whoever comes back after this many simply gets whole states.
        if inner.closed.len() >= LONGEST_LOG {
            inner.closed.clear();
        }
        inner.closed.insert(uri.to_owned());
    }

    pub fn is_watched(&self, channel: &str) -> bool {
        let inner = self.lock();
        let channel = inner.channels.get(channel);
        channel.is_some_and(|channel| !channel.subscribers.is_empty())
    }

    /// Tells everyone who has subscribed to the channel. Only for its owner.
    pub fn publish(&self, channel: &str, action: &StateAction, origin: Option<&ActionOrigin>) {
        if !self.lock().is_remembered(channel) {
            return;
        }
        let action = rpc::json_of(action);
        let mut inner = self.lock();
        inner.last += 1;
        let number = inner.last;
        let frame = rpc::action(channel, &action, number, origin, None);
        inner.send_to_all(channel, number, &frame);
        inner.log(channel, frame, None);
    }

    /// Tells only this client about an action. It gets it again if it has to reconnect.
    pub fn publish_to(&self, id: ConnectionId, channel: &str, action: &StateAction) {
        self.tell(id, channel, action, None, None);
    }

    /// Tells a client that its action hasn't changed anything, and why.
    pub fn reject(
        &self,
        id: ConnectionId,
        channel: &str,
        action: &StateAction,
        origin: &ActionOrigin,
        reason: &str,
    ) {
        self.tell(id, channel, action, Some(origin), Some(reason));
    }

    fn tell(
        &self,
        id: ConnectionId,
        channel: &str,
        action: &StateAction,
        origin: Option<&ActionOrigin>,
        reason: Option<&str>,
    ) {
        let action = rpc::json_of(action);
        let mut inner = self.lock();
        let Some(connection) = inner.connections.get(&id) else {
            return;
        };
        let (client, outbox) = (connection.client.clone(), connection.outbox.clone());
        inner.last += 1;
        let frame = rpc::action(channel, &action, inner.last, origin, reason);
        outbox.send(frame.clone());
        inner.log(channel, frame, Some(client));
    }

    /// Sends a notification to everyone who has subscribed to the channel. Those who are away
    /// don't get it later.
    pub fn notify(&self, channel: &str, method: &str, params: &impl Serialize) {
        let frame = rpc::notification(method, params);
        let mut inner = self.lock();
        let number = inner.last;
        inner.send_to_all(channel, number, &frame);
    }

    /// Subscribes a client that was away, if the log says everything it has missed in these
    /// channels since that action. Until [`Hub::deliver`] has sent that, everything newer is held
    /// back. `None` if it was away for too long, or if it knows another host.
    pub fn resume(&self, id: ConnectionId, channels: &[Uri], seen: u64) -> Option<Missed> {
        let mut inner = self.lock();
        let (gone, live): (Vec<Uri>, Vec<Uri>) = channels
            .iter()
            .cloned()
            .partition(|channel| inner.closed.contains(channel));
        let is_complete = (inner.forgotten..=inner.last).contains(&seen)
            && live.iter().all(|channel| {
                let channel = inner.channels.get(channel);
                channel.is_some_and(|channel| channel.since <= seen)
            });
        let connection = inner.connections.get(&id).filter(|_| is_complete)?;
        let is_missing = |logged: &&Logged| {
            logged.number > seen
                && live.contains(&logged.channel)
                && logged
                    .only_for
                    .as_ref()
                    .is_none_or(|client| *client == connection.client)
        };
        let actions = inner.log.iter().filter(is_missing);
        let actions = actions.map(|logged| logged.frame.clone()).collect();
        for channel in live {
            inner.join(id, &channel);
            if let Some(connection) = inner.connections.get_mut(&id) {
                connection.channels.entry(channel).or_default().waiting += 1;
            }
        }
        Some(Missed { actions, gone })
    }

    /// The owner has lost track of the channel. Everyone who has subscribed gets disconnected,
    /// and a fresh state after coming back.
    pub fn reset(&self, channel: &str) {
        let mut inner = self.lock();
        let Some(channel) = inner.channels.remove(channel) else {
            return;
        };
        for id in channel.subscribers {
            if let Some(connection) = inner.connections.get(&id) {
                connection.outbox.end.cancel();
            }
        }
    }
}

impl Inner {
    fn join(&mut self, id: ConnectionId, channel: &str) {
        let last = self.last;
        self.closed.remove(channel);
        let channel = self
            .channels
            .entry(channel.to_owned())
            .or_insert_with(|| Channel {
                since: last,
                subscribers: HashSet::new(),
                left_alone: None,
            });
        channel.subscribers.insert(id);
        channel.left_alone = None;
    }

    fn leave(&mut self, id: ConnectionId, channel: &str) {
        if let Some(channel) = self.channels.get_mut(channel) {
            channel.subscribers.remove(&id);
            if channel.subscribers.is_empty() {
                channel.left_alone = Some(Instant::now());
            }
        }
    }

    /// `number` says where a message that has to be held back belongs.
    fn send_to_all(&mut self, channel: &str, number: u64, frame: &Frame) {
        let subscribers = self.channels.get(channel).map(|it| &it.subscribers);
        for id in subscribers.into_iter().flatten() {
            let Some(connection) = self.connections.get_mut(id) else {
                continue;
            };
            match connection.channels.get_mut(channel) {
                Some(subscription) if subscription.waiting > 0 => {
                    subscription.held.push((number, frame.clone()));
                }
                _ => connection.outbox.send(frame.clone()),
            }
        }
    }

    /// Whether somebody has subscribed or may come back.
    fn is_remembered(&mut self, channel: &str) -> bool {
        let Some(state) = self.channels.get(channel) else {
            return false;
        };
        let is_over = |left: Instant| left.elapsed() > FORGET_CHANNEL;
        if state.left_alone.is_some_and(is_over) {
            self.channels.remove(channel);
            return false;
        }
        true
    }

    fn log(&mut self, channel: &str, frame: Frame, only_for: Option<Arc<str>>) {
        self.log_size += frame.len();
        self.log.push_back(Logged {
            number: self.last,
            channel: channel.to_owned(),
            frame,
            only_for,
        });
        while (self.log.len() > LONGEST_LOG || self.log_size > LARGEST_LOG)
            && let Some(oldest) = self.log.pop_front()
        {
            self.log_size -= oldest.frame.len();
            self.forgotten = oldest.number;
        }
    }
}

/// The place for the answer to a request. If it's dropped without one, for example because of a
/// panic, the client learns that too.
pub struct Reply {
    hub: Arc<Hub>,
    connection: ConnectionId,
    id: Option<RequestId>,
}

impl Reply {
    pub fn new(hub: Arc<Hub>, connection: ConnectionId, id: RequestId) -> Self {
        Self {
            hub,
            connection,
            id: Some(id),
        }
    }

    pub fn send(self, result: Result<impl Serialize, Fault>) {
        let hub = self.hub.clone();
        let connection = self.connection;
        let frame = self.into_frame(result);
        hub.send(connection, frame);
    }

    /// The answer as a message, for someone who sends it.
    pub fn into_frame(mut self, result: Result<impl Serialize, Fault>) -> Frame {
        let id = self.id.take().expect("only taken here");
        match result {
            Ok(result) => rpc::answer(&id, &result),
            Err(fault) => rpc::refusal(&id, &fault),
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let fault = Fault::internal("The host couldn't do this. Its log says more.");
            self.hub.send(self.connection, rpc::refusal(&id, &fault));
        }
    }
}

#[cfg(test)]
mod tests {
    use ahp_types::actions::{RootActiveSessionsChangedAction, StateAction};
    use serde_json::Value;

    use super::*;

    fn action(count: i64) -> StateAction {
        StateAction::RootActiveSessionsChanged(RootActiveSessionsChangedAction {
            active_sessions: count,
        })
    }

    fn connect(hub: &Hub, client: &str) -> (ConnectionId, Outgoing) {
        let (outbox, outgoing) = outbox(CancellationToken::new());
        let id = hub.connect(outbox);
        hub.introduce(id, client);
        (id, outgoing)
    }

    /// The numbers of the actions that have arrived, and zero for everything else.
    fn arrived(outgoing: &mut Outgoing) -> Vec<u64> {
        let mut numbers = Vec::new();
        while let Ok(frame) = outgoing.queue.try_recv() {
            let message: Value = serde_json::from_str(&frame).unwrap();
            numbers.push(message["params"]["serverSeq"].as_u64().unwrap_or_default());
        }
        numbers
    }

    fn numbers_in(frames: &[Frame]) -> Vec<u64> {
        let number = |frame: &Frame| {
            let envelope: Value = serde_json::from_str(rpc::envelope_in(frame)).unwrap();
            envelope["serverSeq"].as_u64().unwrap()
        };
        frames.iter().map(number).collect()
    }

    #[test]
    fn a_state_arrives_before_everything_that_came_after_it() {
        let hub = Hub::new(100);
        let (id, mut outgoing) = connect(&hub, "a");

        assert_eq!(hub.attach(id, "x"), Some(100));
        hub.publish("x", &action(1), None);
        assert_eq!(hub.attach(id, "y"), Some(101));
        hub.publish("y", &action(1), None);
        hub.publish("x", &action(2), None);
        assert!(arrived(&mut outgoing).is_empty());
        hub.deliver(id, "{}".into(), ["x", "y"]);
        hub.publish("y", &action(2), None);

        assert_eq!(arrived(&mut outgoing), [0, 101, 102, 103, 104]);
    }

    #[test]
    fn two_states_on_their_way_dont_lose_what_happens_between_them() {
        let hub = Hub::new(0);
        let (id, mut outgoing) = connect(&hub, "a");
        hub.attach(id, "x");
        hub.attach(id, "x");
        hub.publish("x", &action(1), None);

        hub.deliver(id, "{}".into(), ["x"]);
        assert_eq!(arrived(&mut outgoing), [0]);
        hub.deliver(id, "{}".into(), ["x"]);
        assert_eq!(arrived(&mut outgoing), [0, 1]);
    }

    #[test]
    fn a_client_that_comes_back_gets_exactly_what_it_missed() {
        let hub = Hub::new(100);
        let (id, _outgoing) = connect(&hub, "a");
        let (other, _other_outgoing) = connect(&hub, "b");
        hub.attach(id, "x");
        hub.attach(other, "x");
        hub.publish("x", &action(1), None);
        hub.disconnect(id);
        hub.publish("x", &action(2), None);
        hub.publish_to(other, "x", &action(3));
        hub.publish("y", &action(4), None);
        hub.publish("x", &action(5), None);

        let (id, mut outgoing) = connect(&hub, "a");
        let channels = ["x".to_owned()];
        let missed = hub.resume(id, &channels, 101).unwrap();
        hub.publish("x", &action(6), None);
        hub.deliver(id, "{}".into(), ["x"]);

        // Nobody has subscribed to `y`, so that action has no number.
        assert_eq!(numbers_in(&missed.actions), [102, 104]);
        assert_eq!(arrived(&mut outgoing), [0, 105]);
        assert_eq!(missed.gone, [""; 0]);
    }

    #[test]
    fn a_client_that_comes_back_learns_what_is_gone() {
        let hub = Hub::new(100);
        let (id, _outgoing) = connect(&hub, "a");
        hub.attach(id, "x");
        hub.attach(id, "y");
        hub.disconnect(id);
        hub.publish("x", &action(1), None);
        hub.publish("y", &action(1), None);
        hub.close("x");

        let (id, _outgoing) = connect(&hub, "a");
        let channels = ["x".to_owned(), "y".to_owned()];
        let missed = hub.resume(id, &channels, 100).unwrap();

        assert_eq!(numbers_in(&missed.actions), [102]);
        assert_eq!(missed.gone, ["x"]);
    }

    #[test]
    fn a_client_that_knows_too_little_isnt_resumed() {
        let hub = Hub::new(100);
        let (id, _outgoing) = connect(&hub, "a");
        hub.attach(id, "x");
        let resume = |channel: &str, seen| {
            let (id, _outgoing) = connect(&hub, "b");
            hub.resume(id, &[channel.to_owned()], seen).is_some()
        };

        assert!(!resume("x", 99), "from an earlier host");
        assert!(!resume("x", 101), "from the future");
        assert!(!resume("y", 100), "nobody has logged this channel");
        assert!(resume("x", 100));
        for count in 0..=LONGEST_LOG as i64 {
            hub.publish("x", &action(count), None);
        }
        assert!(!resume("x", 100), "the log doesn't go back that far");
        assert!(resume("x", 101));

        hub.reset("x");
        assert!(!resume("x", 10_000), "the owner has lost track");
    }
}
