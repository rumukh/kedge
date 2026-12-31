//! Who gets which message.
//!
//! Every channel has one owner, for example the thread of a session. Only the owner publishes
//! its actions and attaches new subscribers. So a subscriber gets a state and then every later
//! action, without a gap and without a repetition.
//!
//! A client gets everything in the order in which it happened, across all channels: when it
//! comes back after a lost connection, the number of the last action is all it says about what
//! it knows. But writing down a state takes a while. So the state keeps a [`Place`] in the queue
//! of the client, and whatever happens in the meantime waits behind it.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt::Display,
    panic::Location,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use ahp_types::{
    actions::{ActionOrigin, StateAction},
    common::Uri,
};
use sepulkit_contain::be_silent_if_ending;
use sepulkit_link::{devices::Rights, often::Often, remote::key::DeviceId};
use serde::Serialize;
use serde_json::value::{RawValue, to_raw_value};
use tokio::sync::{
    OwnedSemaphorePermit,
    mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
};
use tokio_util::sync::CancellationToken;

use crate::{
    once::{Key, Once, Outcome},
    rpc::{self, Fault, Frame, RequestId},
};

/// The log is for clients that reconnect. Those that come later get whole states instead.
const LONGEST_LOG: usize = 10_000;
const LARGEST_LOG: usize = 16 * 1024 * 1024;

/// After this long without subscribers, nobody comes back for the actions of a channel.
const FORGET_CHANNEL: Duration = Duration::from_secs(600);

/// How often to look for those. It takes longer the more there are, and everybody waits for it.
const FORGET_EVERY: Duration = Duration::from_secs(60);

/// If a client asks again after this many crashes in a row, it won't get better.
const MOST_CRASHES: u32 = 5;
const FORGET_CRASHES: Duration = Duration::from_secs(600);

/// Every use of the command line is another client.
const MOST_CLIENTS: usize = 1000;

/// A client that lets this many bytes pile up is stuck. With another device, that's for all of its
/// connections together, because it may be in the wrong hands.
const LARGEST_QUEUE: usize = 512 * 1024 * 1024;
const LARGEST_QUEUE_OF_DEVICE: usize = 256 * 1024 * 1024;

pub type ConnectionId = u64;

/// For the log, whenever the host ends a connection by itself. Clients come back at once, so without
/// this, nobody would find out why they do. `about` is what else could help with that, or empty.
///
/// The same reason only gets a line now and then.
pub fn tell_end(connection: Option<ConnectionId>, reason: &'static str, about: impl Display) {
    static ENDS: Often<&str> = Often::new();
    if let Some(times) = ENDS.note(reason) {
        let about = Some(about.to_string()).filter(|about| !about.is_empty());
        tracing::info!(
            connection,
            about,
            times,
            "ended a connection, because {reason}"
        );
    }
}

pub struct Hub {
    inner: Mutex<Inner>,
    /// For connections and places.
    ids: AtomicU64,
    /// Fires when the host is about to end.
    stop: CancellationToken,
}

struct Inner {
    /// The number of the last action. It goes up over all channels.
    last: u64,
    log: VecDeque<Logged>,
    log_size: usize,
    /// Actions up to this one aren't in the log any more.
    forgotten: u64,
    channels: HashMap<Uri, Channel>,
    /// When to look for old ones.
    next_cleanup: Instant,
    /// Channels that existed once, but don't any more.
    closed: HashSet<Uri>,
    connections: HashMap<ConnectionId, Connection>,
    /// How often something has crashed that a client was waiting for, and when it did last.
    crashes: HashMap<Arc<str>, (u32, Instant)>,
}

struct Logged {
    number: u64,
    channel: Uri,
    /// What it says everything about, see [`Hub::publish_all_about`].
    about: Option<Uri>,
    frame: Frame,
    /// What those get who only watch, if that's something else.
    for_viewers: Option<Frame>,
    /// The client that this was for, if not for everyone.
    only_for: Option<Arc<str>>,
}

struct Channel {
    /// The log has all actions of this channel after this one.
    since: u64,
    subscribers: HashSet<ConnectionId>,
    left_alone: Option<Instant>,
    /// Clients stay in here while they're away.
    oldest: HashMap<Arc<str>, Oldest>,
}

/// How far back a client can look in a chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Oldest {
    /// The place of the last state that the client has got, or is about to get.
    state: u64,
    /// `None` while that state is being written.
    pub turn: Option<OldestTurn>,
}

/// `None` if the chat has no turns yet.
pub type OldestTurn = Option<String>;

struct Connection {
    /// Its device and what it calls itself.
    client: Arc<str>,
    rights: Rights,
    outbox: Outbox,
    channels: HashSet<Uri>,
    /// Starts with a place, or is empty. Then everything goes out at once.
    queue: VecDeque<Queued>,
}

enum Queued {
    Place(u64),
    Message(Frame),
}

/// Kept for a message that's being written. Everything newer stays behind it. Dropping it gives
/// the place up.
pub struct Place {
    hub: Arc<Hub>,
    connection: ConnectionId,
    id: u64,
    /// The last action before this place.
    pub number: u64,
}

impl Place {
    pub fn fill(self, frame: Frame) {
        self.hub.lock().fill(&self, Some(frame));
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.hub.lock().fill(self, None);
    }
}

/// The messages for one client.
#[derive(Clone)]
pub struct Outbox {
    queue: UnboundedSender<Frame>,
    waiting: Arc<Waiting>,
    /// Ends the connection.
    pub end: CancellationToken,
}

pub struct Outgoing {
    queue: UnboundedReceiver<Frame>,
    waiting: Arc<Waiting>,
}

/// How many bytes a client hasn't taken yet.
struct Waiting {
    size: AtomicUsize,
    /// The same for all connections of its device, if it's another one.
    of_device: Option<Arc<AtomicUsize>>,
}

impl Waiting {
    /// Returns false if that's too much.
    fn add(&self, count: usize) -> bool {
        let add = |size: &AtomicUsize| size.fetch_add(count, Ordering::Relaxed);
        let size = add(&self.size);
        let of_device = self.of_device.as_deref().map_or(0, add);
        size <= LARGEST_QUEUE && of_device <= LARGEST_QUEUE_OF_DEVICE
    }

    fn remove(&self, count: usize) {
        for size in [&self.size].into_iter().chain(self.of_device.as_deref()) {
            size.fetch_sub(count, Ordering::Relaxed);
        }
    }
}

impl Drop for Waiting {
    /// Nobody takes the rest any more.
    fn drop(&mut self) {
        self.remove(self.size.load(Ordering::Relaxed));
    }
}

pub fn outbox(end: CancellationToken, of_device: Option<Arc<AtomicUsize>>) -> (Outbox, Outgoing) {
    let (sender, queue) = unbounded_channel();
    let waiting = Arc::new(Waiting {
        size: AtomicUsize::new(0),
        of_device,
    });
    let outbox = Outbox {
        queue: sender,
        waiting: waiting.clone(),
        end,
    };
    (outbox, Outgoing { queue, waiting })
}

impl Outbox {
    pub fn send(&self, frame: Frame) {
        self.count(&frame);
        self.pass_on(frame);
    }

    /// For everything that will be sent, also if it still has to wait.
    fn count(&self, frame: &Frame) {
        if !self.waiting.add(frame.len()) && !self.end.is_cancelled() {
            let size = self.waiting.size.load(Ordering::Relaxed);
            tell_end(
                None,
                "too much was waiting for it",
                format_args!("{size} bytes"),
            );
            self.end.cancel();
        }
    }

    fn pass_on(&self, frame: Frame) {
        let _ = self.queue.send(frame);
    }
}

impl Outgoing {
    pub async fn next(&mut self) -> Option<Frame> {
        let frame = self.queue.recv().await?;
        self.waiting.remove(frame.len());
        Some(frame)
    }

    /// What's already there.
    #[cfg(test)]
    pub fn try_next(&mut self) -> Option<Frame> {
        let frame = self.queue.try_recv().ok()?;
        self.waiting.remove(frame.len());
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
    pub place: Place,
}

impl Hub {
    /// `first` has to be higher than all numbers of earlier hosts, so that clients of those are
    /// recognised.
    pub fn new(first: u64, stop: CancellationToken) -> Self {
        Self {
            inner: Mutex::new(Inner {
                last: first,
                log: VecDeque::new(),
                log_size: 0,
                forgotten: first,
                channels: HashMap::new(),
                next_cleanup: Instant::now() + FORGET_EVERY,
                closed: HashSet::new(),
                connections: HashMap::new(),
                crashes: HashMap::new(),
            }),
            ids: AtomicU64::new(1),
            stop,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn new_id(&self) -> u64 {
        self.ids.fetch_add(1, Ordering::Relaxed)
    }

    pub fn last_number(&self) -> u64 {
        self.lock().last
    }

    pub fn connect(&self, outbox: Outbox, rights: Rights) -> ConnectionId {
        let id = self.new_id();
        let connection = Connection {
            client: "".into(),
            rights,
            outbox,
            channels: HashSet::new(),
            queue: VecDeque::new(),
        };
        self.lock().connections.insert(id, connection);
        id
    }

    /// The client has said who it is. On another device, somebody else can have the same name.
    pub fn introduce(&self, id: ConnectionId, device: Option<&DeviceId>, client: &str) {
        if let Some(connection) = self.lock().connections.get_mut(&id) {
            // The ID of a device has no slash.
            let device = device.map_or("", DeviceId::as_str);
            connection.client = format!("{device}/{client}").into();
        }
    }

    pub fn disconnect(&self, id: ConnectionId) {
        self.lock().disconnect(id);
    }

    /// Sends something only to this client, for example an answer.
    pub fn send(&self, id: ConnectionId, frame: Frame) {
        if let Some(connection) = self.lock().connections.get_mut(&id) {
            connection.send(frame);
        }
    }

    /// The same for something that has nothing to do with any state, so it doesn't have to wait
    /// for one.
    pub fn send_ahead(&self, id: ConnectionId, frame: Frame) {
        if let Some(connection) = self.lock().connections.get(&id) {
            connection.outbox.send(frame);
        }
    }

    /// From now on, the connection gets what happens in this channel, after the state for which
    /// this keeps a place. `None` if the connection is gone. Only for the owner of the channel.
    pub fn attach(self: &Arc<Self>, id: ConnectionId, channel: &str) -> Option<Place> {
        let mut inner = self.lock();
        let place = self.place(&mut inner, id)?;
        inner.join(id, channel);
        inner.expect_state(&place, channel);
        Some(place)
    }

    /// For an answer that has to fit what the client gets before and after it. `None` if the
    /// connection is gone.
    pub fn keep_place(self: &Arc<Self>, id: ConnectionId) -> Option<Place> {
        self.place(&mut self.lock(), id)
    }

    fn place(self: &Arc<Self>, inner: &mut Inner, connection: ConnectionId) -> Option<Place> {
        let id = self.new_id();
        let queue = &mut inner.connections.get_mut(&connection)?.queue;
        queue.push_back(Queued::Place(id));
        Some(Place {
            hub: self.clone(),
            connection,
            id,
            number: inner.last,
        })
    }

    /// Sends one message for several places, so that everything that happened after any of them
    /// comes later.
    pub fn send_for_all(&self, id: ConnectionId, mut places: Vec<Place>, frame: Frame) {
        places.sort_by_key(|place| place.id);
        let mut places = places.into_iter();
        match places.next() {
            Some(first) => first.fill(frame),
            None => self.send(id, frame),
        }
    }

    /// Says how far back the state goes that this place is for.
    pub fn set_oldest_turn(&self, place: &Place, channel: &str, turn: OldestTurn) {
        let inner = &mut *self.lock();
        if let Some(oldest) = inner.oldest_turn(place.connection, channel)
            && oldest.state == place.id
        {
            oldest.turn = Some(turn);
        }
    }

    /// Gives everyone the same turns, whatever they had before. These actions do that, and `turn` is
    /// the first one of the turns. Only for the owner of the channel.
    pub fn replace_turns(&self, channel: &str, actions: &[StateAction], turn: &OldestTurn) {
        if !self.lock().is_remembered(channel) {
            return;
        }
        let actions: Vec<_> = actions.iter().map(rpc::json_of).collect();
        // So that a state that's still being written doesn't change this.
        let state = self.new_id();
        // All at once. Otherwise, somebody could get older turns in between.
        let inner = &mut *self.lock();
        for action in &actions {
            inner.publish(channel, action, None);
        }
        if let Some(channel) = inner.channels.get_mut(channel) {
            for oldest in channel.oldest.values_mut() {
                let turn = Some(turn.clone());
                *oldest = Oldest { state, turn };
            }
        }
    }

    /// `None` if nobody knows it.
    pub fn oldest_turn(&self, id: ConnectionId, channel: &str) -> Option<Oldest> {
        self.lock().oldest_turn(id, channel).cloned()
    }

    /// Gives a client older turns, up to this one. `known` is how far back it could look when it
    /// asked. Returns false if that has changed since then: there would be a hole.
    pub fn add_older_turns(
        &self,
        id: ConnectionId,
        channel: &str,
        known: Option<&Oldest>,
        turn: String,
        action: &StateAction,
    ) -> bool {
        let action = rpc::json_of(action);
        let inner = &mut *self.lock();
        let mut oldest = inner.oldest_turn(id, channel);
        if oldest.as_deref() != known {
            return false;
        }
        if let Some(oldest) = &mut oldest {
            oldest.turn = Some(Some(turn));
        }
        inner.tell(id, channel, &action, None, None);
        true
    }

    /// The client doesn't want to follow the channel any more. Only for its owner.
    pub fn detach(&self, id: ConnectionId, channel: &str) {
        let mut inner = self.lock();
        let connection = inner.connections.get_mut(&id);
        if connection.is_some_and(|it| it.channels.remove(channel)) {
            inner.leave(id, channel);
        }
    }

    /// The channel that this client wants doesn't exist. So nobody comes back for it, and it leaves
    /// nothing behind.
    pub fn withdraw(&self, id: ConnectionId, channel: &str) {
        self.detach(id, channel);
        let mut inner = self.lock();
        let channels = inner.channels.get(channel);
        if channels.is_some_and(|channel| channel.subscribers.is_empty()) {
            inner.forget(channel);
        }
    }

    pub fn is_following(&self, id: ConnectionId, channel: &str) -> bool {
        let inner = self.lock();
        let connection = inner.connections.get(&id);
        connection.is_some_and(|connection| connection.channels.contains(channel))
    }

    /// The channel doesn't exist any more.
    pub fn close(&self, uri: &str) {
        let mut inner = self.lock();
        let channel = inner.forget(uri);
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

    /// The channels that somebody has subscribed to, or may come back to, and whose names start like
    /// this.
    pub fn channels_below(&self, start: &str) -> Vec<Uri> {
        let inner = self.lock();
        let channels = inner.channels.keys();
        let below = channels.filter(|channel| channel.starts_with(start));
        below.cloned().collect()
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
        self.lock().publish(channel, &action, origin);
    }

    /// The same if those who only watch get to see something else.
    pub fn publish_for(&self, channel: &str, action: &StateAction, for_viewers: &StateAction) {
        if !self.lock().is_remembered(channel) {
            return;
        }
        let [action, for_viewers] = [action, for_viewers].map(rpc::json_of);
        let mut inner = self.lock();
        inner.last += 1;
        let frame = |action| rpc::action(channel, action, inner.last, None, None);
        let (frame, for_viewers) = (frame(&action), frame(&for_viewers));
        inner.send_to_all(channel, &frame, Some(&for_viewers));
        inner.log(channel, frame, Some(for_viewers), None);
    }

    /// The same for an action that says everything about one thing in the channel, for example about an
    /// automation. Nobody needs it once there's a later one, so only that stays in the log. Otherwise,
    /// whoever comes back after a night would have to wait for hundreds of them.
    pub fn publish_all_about(&self, thing: &str, channel: &str, action: &StateAction) {
        if !self.lock().is_remembered(channel) {
            return;
        }
        let action = rpc::json_of(action);
        let mut inner = self.lock();
        inner.forget_about(thing, channel);
        inner.publish(channel, &action, None);
        if let Some(last) = inner.log.back_mut() {
            last.about = Some(thing.to_owned());
        }
    }

    /// The same for an action with the whole new state. Nobody needs it once there's another one, so
    /// it isn't logged. Whoever comes back has to get the state with [`Hub::catch_up`].
    pub fn publish_state(&self, channel: &str, action: &StateAction) {
        if !self.is_watched(channel) {
            return;
        }
        let action = rpc::json_of(action);
        let inner = &mut *self.lock();
        inner.last += 1;
        let frame = rpc::action(channel, &action, inner.last, None, None);
        inner.send_to_all(channel, &frame, None);
    }

    /// For a client that was away and still knows an older state of this channel. This action has
    /// the current one, and everything that happens from now on comes after it. Returns false if the
    /// connection is gone. Only for the owner of the channel.
    pub fn catch_up(&self, id: ConnectionId, channel: &str, action: &StateAction) -> bool {
        let action = rpc::json_of(action);
        let inner = &mut *self.lock();
        if !inner.connections.contains_key(&id) {
            return false;
        }
        inner.join(id, channel);
        inner.last += 1;
        let frame = rpc::action(channel, &action, inner.last, None, None);
        if let Some(connection) = inner.connections.get_mut(&id) {
            connection.send(frame);
        }
        true
    }

    /// Tells a client that its action hasn't changed anything, and why. It gets this again if it
    /// has to reconnect.
    pub fn reject(
        &self,
        id: ConnectionId,
        channel: &str,
        action: &StateAction,
        origin: &ActionOrigin,
        reason: &str,
    ) {
        let action = rpc::json_of(action);
        let mut inner = self.lock();
        inner.tell(id, channel, &action, Some(origin), Some(reason));
    }

    /// Sends a notification to everyone who has subscribed to the channel. Those who are away
    /// don't get it later.
    pub fn notify(&self, channel: &str, method: &str, params: &impl Serialize) {
        let frame = rpc::notification(method, params);
        self.lock().send_to_all(channel, &frame, None);
    }

    /// Subscribes a client that was away, if the log says everything it has missed in these
    /// channels since that action. `None` if it was away for too long, or if it knows another
    /// host.
    pub fn resume(
        self: &Arc<Self>,
        id: ConnectionId,
        channels: &[Uri],
        seen: u64,
    ) -> Option<Missed> {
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
        let wanted: HashSet<&Uri> = live.iter().collect();
        let is_missing = |logged: &&Logged| {
            logged.number > seen
                && wanted.contains(&logged.channel)
                && logged
                    .only_for
                    .as_ref()
                    .is_none_or(|client| *client == connection.client)
        };
        let actions = inner.log.iter().filter(is_missing);
        let actions = actions.map(|logged| {
            let for_viewers = logged.for_viewers.as_ref();
            let frame = for_viewers.filter(|_| connection.rights == Rights::ViewOnly);
            frame.unwrap_or(&logged.frame).clone()
        });
        let actions = actions.collect();
        let place = self.place(&mut inner, id)?;
        for channel in live {
            inner.join(id, &channel);
        }
        Some(Missed {
            actions,
            gone,
            place,
        })
    }

    /// Something has crashed that this client was waiting for. Nobody knows what was done, so the
    /// client has to come back and ask again. Returns false if that makes no sense any more.
    fn hang_up(&self, id: ConnectionId) -> bool {
        let mut inner = self.lock();
        // It may already have to come back, because of something else from the same crash.
        let Some(connection) = inner.connections.get(&id) else {
            return true;
        };
        let client = connection.client.clone();
        let is_recent = |last: &Instant| last.elapsed() <= FORGET_CRASHES;
        inner.crashes.retain(|_, (_, last)| is_recent(last));
        let (count, last) = inner.crashes.entry(client).or_insert((0, Instant::now()));
        *count += 1;
        *last = Instant::now();
        if *count > MOST_CRASHES {
            return false;
        }
        tell_end(
            Some(id),
            "something has crashed that it was waiting for",
            "",
        );
        inner.hang_up(id);
        true
    }

    /// Nobody knows any more what subscribers were told. So they get disconnected, and a fresh
    /// state when they come back.
    #[track_caller]
    pub fn reset(&self, channel: &str) {
        let mut inner = self.lock();
        let Some(Channel { subscribers, .. }) = inner.forget(channel) else {
            return;
        };
        let caller = Location::caller();
        for id in subscribers {
            let reason = "it needs a fresh state";
            tell_end(Some(id), reason, format_args!("{channel}, {caller}"));
            inner.hang_up(id);
        }
    }
}

impl Connection {
    fn send(&mut self, frame: Frame) {
        if self.queue.is_empty() {
            self.outbox.send(frame);
        } else {
            self.outbox.count(&frame);
            self.queue.push_back(Queued::Message(frame));
        }
    }
}

impl Inner {
    fn hang_up(&mut self, id: ConnectionId) {
        if let Some(connection) = self.connections.get(&id) {
            connection.outbox.end.cancel();
        }
        // At once, so that it gets nothing newer before it comes back.
        self.disconnect(id);
    }

    fn disconnect(&mut self, id: ConnectionId) {
        if let Some(connection) = self.connections.remove(&id) {
            for channel in connection.channels {
                self.leave(id, &channel);
            }
        }
    }

    fn fill(&mut self, place: &Place, frame: Option<Frame>) {
        let Some(connection) = self.connections.get_mut(&place.connection) else {
            return;
        };
        let queue = &mut connection.queue;
        let is_it = |queued: &Queued| matches!(queued, Queued::Place(id) if *id == place.id);
        let Some(index) = queue.iter().position(is_it) else {
            return;
        };
        match frame {
            Some(frame) => {
                connection.outbox.count(&frame);
                queue[index] = Queued::Message(frame);
            }
            None => drop(queue.remove(index)),
        }
        while let Some(Queued::Message(frame)) =
            queue.pop_front_if(|first| matches!(first, Queued::Message(_)))
        {
            connection.outbox.pass_on(frame);
        }
    }

    fn publish(&mut self, channel: &str, action: &RawValue, origin: Option<&ActionOrigin>) {
        self.last += 1;
        let frame = rpc::action(channel, action, self.last, origin, None);
        self.send_to_all(channel, &frame, None);
        self.log(channel, frame, None, None);
    }

    fn tell(
        &mut self,
        id: ConnectionId,
        channel: &str,
        action: &RawValue,
        origin: Option<&ActionOrigin>,
        reason: Option<&str>,
    ) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        self.last += 1;
        let frame = rpc::action(channel, action, self.last, origin, reason);
        connection.send(frame.clone());
        let client = connection.client.clone();
        self.log(channel, frame, None, Some(client));
    }

    fn oldest_turn(&mut self, id: ConnectionId, channel: &str) -> Option<&mut Oldest> {
        let client = &self.connections.get(&id)?.client;
        self.channels.get_mut(channel)?.oldest.get_mut(client)
    }

    /// From now on, what the client knows about the channel is out of date.
    fn expect_state(&mut self, place: &Place, channel: &str) {
        let connection = self.connections.get(&place.connection);
        let (Some(connection), Some(channel)) = (connection, self.channels.get_mut(channel)) else {
            return;
        };
        if channel.oldest.len() >= MOST_CLIENTS {
            channel.oldest.clear();
        }
        let oldest = Oldest {
            state: place.id,
            turn: None,
        };
        channel.oldest.insert(connection.client.clone(), oldest);
    }

    /// The channel's actions aren't logged any more. If it comes back, the next number is a new
    /// one, so that nobody who comes back takes the gap for silence.
    fn forget(&mut self, channel: &str) -> Option<Channel> {
        let channel = self.channels.remove(channel)?;
        self.last += 1;
        Some(channel)
    }

    /// Those that nobody comes back for.
    fn forget_old_channels(&mut self) {
        if self.next_cleanup > Instant::now() {
            return;
        }
        self.next_cleanup = Instant::now() + FORGET_EVERY;
        let is_over = |left: Instant| left.elapsed() > FORGET_CHANNEL;
        let channels = self.channels.iter();
        let old = channels.filter(|(_, channel)| channel.left_alone.is_some_and(is_over));
        let old: Vec<Uri> = old.map(|(uri, _)| uri.clone()).collect();
        for channel in old {
            self.forget(&channel);
        }
    }

    fn join(&mut self, id: ConnectionId, channel: &str) {
        if !self.channels.contains_key(channel) {
            self.forget_old_channels();
        }
        let last = self.last;
        self.closed.remove(channel);
        if let Some(connection) = self.connections.get_mut(&id) {
            connection.channels.insert(channel.to_owned());
        }
        let channel = self
            .channels
            .entry(channel.to_owned())
            .or_insert_with(|| Channel {
                since: last,
                subscribers: HashSet::new(),
                left_alone: None,
                oldest: HashMap::new(),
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

    fn send_to_all(&mut self, channel: &str, frame: &Frame, for_viewers: Option<&Frame>) {
        let subscribers = self.channels.get(channel).map(|it| &it.subscribers);
        for id in subscribers.into_iter().flatten() {
            if let Some(connection) = self.connections.get_mut(id) {
                let for_viewers = for_viewers.filter(|_| connection.rights == Rights::ViewOnly);
                connection.send(for_viewers.unwrap_or(frame).clone());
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
            self.forget(channel);
            return false;
        }
        true
    }

    /// There's at most one, because each one takes the place of the one before.
    fn forget_about(&mut self, thing: &str, channel: &str) {
        let is_it = |it: &Logged| it.about.as_deref() == Some(thing) && it.channel == channel;
        let place = self.log.iter().rposition(is_it);
        if let Some(old) = place.and_then(|place| self.log.remove(place)) {
            self.log_size -= old.frame.len();
        }
    }

    fn log(
        &mut self,
        channel: &str,
        frame: Frame,
        for_viewers: Option<Frame>,
        only_for: Option<Arc<str>>,
    ) {
        self.log_size += frame.len();
        self.log.push_back(Logged {
            number: self.last,
            channel: channel.to_owned(),
            about: None,
            frame,
            for_viewers,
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

/// The place for the answer to a request. Even if it's dropped without one, the client learns
/// something.
pub struct Reply {
    hub: Arc<Hub>,
    connection: ConnectionId,
    id: Option<RequestId>,
    /// Who else wants to know the answer.
    once: Option<(Arc<Once>, Key)>,
    /// One of the requests that a device can have under way.
    permit: Option<OwnedSemaphorePermit>,
}

impl Reply {
    pub fn new(hub: Arc<Hub>, connection: ConnectionId, id: RequestId) -> Self {
        Self {
            hub,
            connection,
            id: Some(id),
            once: None,
            permit: None,
        }
    }

    /// The answer also counts if the same request comes again.
    pub fn once(mut self, once: Arc<Once>, key: Key) -> Self {
        self.once = Some((once, key));
        self
    }

    pub fn connection(&self) -> ConnectionId {
        self.connection
    }

    /// Somebody else answers this one, or nobody has to.
    pub fn forget(mut self) {
        self.id = None;
    }

    /// Held until there's an answer.
    pub fn with_permit(mut self, permit: Option<OwnedSemaphorePermit>) -> Self {
        self.permit = permit;
        self
    }

    pub fn send(self, result: Result<impl Serialize, Fault>) {
        let hub = self.hub.clone();
        let connection = self.connection;
        if let Some(frame) = self.into_frame(result) {
            hub.send(connection, frame);
        }
    }

    /// The answer as a message, for someone who sends it.
    ///
    /// `None` if there's no answer: a host that's about to end can't do everything any more that
    /// the next one can. So it doesn't refuse anything then, and the client asks the next one.
    pub fn into_frame(mut self, result: Result<impl Serialize, Fault>) -> Option<Frame> {
        let id = self.id.take()?;
        if result.is_err() {
            be_silent_if_ending();
        }
        let is_final = result.is_ok() || !self.hub.stop.is_cancelled();
        let Some((once, key)) = self.once.take() else {
            return match result {
                Ok(result) => Some(rpc::answer(&id, &result)),
                Err(_) if !is_final => None,
                Err(fault) => Some(rpc::refusal(&id, &fault)),
            };
        };
        let outcome: Outcome = result.map(|result| {
            let written = to_raw_value(&result);
            Arc::from(written.unwrap_or_else(|_| RawValue::NULL.to_owned()))
        });
        let answer = match &outcome {
            Ok(result) => Some(rpc::answer(&id, &&**result)),
            Err(_) if !is_final => None,
            Err(fault) => Some(rpc::refusal(&id, fault)),
        };
        once.end(&key, is_final.then_some(outcome));
        answer
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some((once, key)) = self.once.take() {
            once.end(&key, None);
        }
        let Some(id) = self.id.take().filter(|_| !self.hub.stop.is_cancelled()) else {
            return;
        };
        let problem = match thread::panicking() {
            true if self.hub.hang_up(self.connection) => return,
            true => {
                "The host crashes over this again and again. Maybe it's done all the same, so look \
                 before you try once more. The host's log says why."
            }
            false => "The host couldn't do this. Its log says more.",
        };
        be_silent_if_ending();
        let fault = Fault::internal(problem);
        self.hub.send(self.connection, rpc::refusal(&id, &fault));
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

    fn new_hub(first: u64) -> Arc<Hub> {
        Arc::new(Hub::new(first, CancellationToken::new()))
    }

    fn connect(hub: &Hub, client: &str) -> (ConnectionId, Outgoing) {
        connect_from(hub, None, client)
    }

    fn connect_from(hub: &Hub, device: Option<&str>, client: &str) -> (ConnectionId, Outgoing) {
        let (outbox, outgoing) = outbox(CancellationToken::new(), None);
        let id = hub.connect(outbox, Rights::Full);
        let device = device.map(|device| serde_json::from_value(device.into()).unwrap());
        hub.introduce(id, device.as_ref(), client);
        (id, outgoing)
    }

    /// A message that isn't an action, but looks like one with this number.
    fn state(number: u64) -> Frame {
        format!(r#"{{"params":{{"serverSeq":{number}}}}}"#).into()
    }

    /// The numbers of the messages that have arrived.
    fn arrived(outgoing: &mut Outgoing) -> Vec<u64> {
        let mut numbers = Vec::new();
        while let Some(frame) = outgoing.try_next() {
            let message: Value = serde_json::from_str(&frame).unwrap();
            numbers.push(message["params"]["serverSeq"].as_u64().unwrap());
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
    fn everything_arrives_in_the_order_in_which_it_happened() {
        let hub = new_hub(100);
        let (id, mut outgoing) = connect(&hub, "a");

        let x = hub.attach(id, "x").unwrap();
        hub.publish("x", &action(1), None);
        let y = hub.attach(id, "y").unwrap();
        assert_eq!((x.number, y.number), (100, 101));
        hub.publish("y", &action(1), None);
        hub.publish("x", &action(2), None);
        hub.send(id, state(1));
        assert!(arrived(&mut outgoing).is_empty());
        // Whichever is ready first.
        y.fill(state(2));
        assert!(arrived(&mut outgoing).is_empty());
        x.fill(state(3));
        hub.publish("y", &action(2), None);

        assert_eq!(arrived(&mut outgoing), [3, 101, 2, 102, 103, 1, 104]);
    }

    #[test]
    fn one_answer_can_be_for_several_states() {
        let hub = new_hub(100);
        let (id, mut outgoing) = connect(&hub, "a");
        let x = hub.attach(id, "x").unwrap();
        hub.publish("x", &action(1), None);
        let y = hub.attach(id, "y").unwrap();
        hub.publish("y", &action(1), None);

        hub.send_for_all(id, vec![y, x], state(1));

        assert_eq!(arrived(&mut outgoing), [1, 101, 102]);
    }

    #[test]
    fn a_state_that_never_comes_holds_nothing_up() {
        let hub = new_hub(100);
        let (id, mut outgoing) = connect(&hub, "a");
        let place = hub.attach(id, "x").unwrap();
        hub.publish("x", &action(1), None);

        drop(place);

        assert_eq!(arrived(&mut outgoing), [101]);
        hub.publish("x", &action(2), None);
        assert_eq!(arrived(&mut outgoing), [102]);
    }

    #[test]
    fn a_client_that_comes_back_gets_exactly_what_it_missed() {
        let hub = new_hub(100);
        let (id, _outgoing) = connect(&hub, "a");
        let (other, _other_outgoing) = connect(&hub, "b");
        hub.attach(id, "x");
        hub.attach(other, "x");
        hub.publish("x", &action(1), None);
        hub.disconnect(id);
        hub.publish("x", &action(2), None);
        let origin = ActionOrigin {
            client_id: "b".into(),
            client_seq: 1,
        };
        hub.reject(other, "x", &action(3), &origin, "no");
        hub.publish("y", &action(4), None);
        hub.publish("x", &action(5), None);

        let (id, mut outgoing) = connect(&hub, "a");
        let channels = ["x".to_owned()];
        let missed = hub.resume(id, &channels, 101).unwrap();
        hub.publish("x", &action(6), None);
        missed.place.fill(state(1));

        // Nobody has subscribed to `y`, so that action has no number.
        assert_eq!(numbers_in(&missed.actions), [102, 104]);
        assert_eq!(arrived(&mut outgoing), [1, 105]);
        assert_eq!(missed.gone, [""; 0]);
    }

    /// Every client can call itself what it wants.
    #[test]
    fn whoever_comes_back_only_gets_the_last_word_about_each_thing() {
        let hub = new_hub(100);
        let (id, _outgoing) = connect(&hub, "a");
        let channels = ["x".to_owned(), "y".to_owned()];
        for channel in &channels {
            hub.attach(id, channel).unwrap().fill(state(0));
        }
        hub.disconnect(id);
        hub.publish_all_about("1", "x", &action(1));
        hub.publish_all_about("2", "x", &action(1));
        hub.publish_all_about("1", "y", &action(1));
        hub.publish("x", &action(2), None);
        hub.publish_all_about("1", "x", &action(2));
        hub.publish_all_about("1", "x", &action(3));

        let (id, _outgoing) = connect(&hub, "a");
        let missed = hub.resume(id, &channels, 100).unwrap();
        assert_eq!(numbers_in(&missed.actions), [102, 103, 104, 106]);
        let inner = hub.lock();
        let sizes = inner.log.iter().map(|it| it.frame.len());
        assert_eq!(inner.log_size, sizes.sum::<usize>());
    }

    #[test]
    fn a_client_gets_nothing_that_was_for_another_device() {
        let hub = new_hub(100);
        let (id, _outgoing) = connect(&hub, "a");
        let (phone, _phone_outgoing) = connect_from(&hub, Some("phone"), "a");
        let place = hub.attach(id, "x").unwrap();
        hub.attach(phone, "x");
        hub.set_oldest_turn(&place, "x", Some("t".into()));
        assert_eq!(hub.oldest_turn(phone, "x").unwrap().turn, None);
        let origin = ActionOrigin {
            client_id: "a".into(),
            client_seq: 1,
        };
        hub.reject(id, "x", &action(1), &origin, "no");
        hub.disconnect(phone);
        let channels = ["x".to_owned()];
        let missed = |device| {
            let (id, _outgoing) = connect_from(&hub, device, "a");
            numbers_in(&hub.resume(id, &channels, 100).unwrap().actions)
        };
        assert_eq!(missed(Some("phone")), [0; 0]);
        assert_eq!(missed(None), [101]);
    }

    #[test]
    fn older_turns_have_to_fit_what_the_client_has() {
        let hub = new_hub(100);
        let (id, mut outgoing) = connect(&hub, "a");
        let oldest = |id| hub.oldest_turn(id, "x").and_then(|it| it.turn);
        let more = |id, known: &Oldest| {
            hub.add_older_turns(id, "x", Some(known), "older".into(), &action(1))
        };
        assert_eq!(hub.oldest_turn(id, "x"), None);
        let first = hub.attach(id, "x").unwrap();
        assert_eq!(oldest(id), None);
        hub.set_oldest_turn(&first, "x", Some("t".into()));
        first.fill(state(1));
        let known = hub.oldest_turn(id, "x").unwrap();
        assert!(more(id, &known));
        assert_eq!(oldest(id), Some(Some("older".into())));
        assert!(!more(id, &known), "it has got them already");

        // It subscribes twice, and the first state is ready last.
        let known = hub.oldest_turn(id, "x").unwrap();
        let second = hub.attach(id, "x").unwrap();
        assert!(!more(id, &known), "they don't fit the new state");
        let third = hub.attach(id, "x").unwrap();
        hub.set_oldest_turn(&third, "x", None);
        hub.set_oldest_turn(&second, "x", Some("t".into()));
        assert_eq!(oldest(id), Some(None));
        third.fill(state(3));
        second.fill(state(2));
        assert_eq!(arrived(&mut outgoing), [1, 101, 2, 3]);

        // It's still known after a lost connection.
        hub.disconnect(id);
        let (id, _outgoing) = connect(&hub, "a");
        hub.resume(id, &["x".to_owned()], 101).unwrap();
        assert_eq!(oldest(id), Some(None));
    }

    #[test]
    fn older_turns_never_come_between_replaced_ones() {
        let hub = new_hub(100);
        let (id, mut outgoing) = connect(&hub, "a");
        let (late, _late_outgoing) = connect(&hub, "b");
        let place = hub.attach(id, "x").unwrap();
        hub.set_oldest_turn(&place, "x", Some("t".into()));
        place.fill(state(1));
        let known = hub.oldest_turn(id, "x").unwrap();
        let place = hub.attach(late, "x").unwrap();

        hub.replace_turns("x", &[action(1), action(2)], &Some("new".into()));
        // Somebody was just reading these.
        assert!(!hub.add_older_turns(id, "x", Some(&known), "older".into(), &action(3)));
        // And this state is from before.
        hub.set_oldest_turn(&place, "x", Some("t".into()));

        assert_eq!(arrived(&mut outgoing), [1, 101, 102]);
        let oldest = [id, late].map(|id| hub.oldest_turn(id, "x").unwrap().turn);
        assert_eq!(
            oldest,
            [Some(Some("new".to_owned())), Some(Some("new".to_owned()))]
        );
    }

    #[test]
    fn a_client_that_comes_back_learns_what_is_gone() {
        let hub = new_hub(100);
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
        let hub = new_hub(100);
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

        let last = hub.last_number();
        hub.reset("x");
        hub.publish("x", &action(0), None);
        hub.attach(connect(&hub, "c").0, "x");
        assert!(!resume("x", last), "nobody has logged what happened since");
        assert!(resume("x", hub.last_number()));
    }

    #[test]
    fn what_waits_for_a_state_counts_too() {
        let hub = new_hub(0);
        let of_device = Arc::<AtomicUsize>::default();
        let new = || outbox(CancellationToken::new(), Some(of_device.clone()));
        let [(first, mut outgoing), never_read] = [new(), new()];
        let size = first.waiting.clone();
        let id = hub.connect(first, Rights::Full);
        let frame = state(1);
        hub.send(id, frame.clone());
        let place = hub.attach(id, "x").unwrap();
        hub.send(id, frame.clone());
        place.fill(frame.clone());
        never_read.0.send(frame.clone());
        let sizes = || [&size.size, &*of_device].map(|it| it.load(Ordering::Relaxed) / frame.len());
        assert_eq!(sizes(), [3, 4]);
        assert_eq!(arrived(&mut outgoing), [1, 1, 1]);
        assert_eq!(sizes(), [0, 1]);
        // What was never sent doesn't count for the next connections of the device.
        drop(never_read);
        assert_eq!(sizes(), [0, 0]);
    }

    #[test]
    fn a_device_cant_fill_the_memory_with_many_connections() {
        let of_device = Arc::<AtomicUsize>::default();
        let new = || outbox(CancellationToken::new(), Some(of_device.clone()));
        let large: Frame = "x".repeat(LARGEST_QUEUE_OF_DEVICE / 8).into();
        let connections: Vec<_> = (0..12).map(|_| new()).collect();
        for (outbox, _) in &connections {
            outbox.send(large.clone());
        }
        let ended = connections.iter().filter(|(it, _)| it.end.is_cancelled());
        assert_eq!(ended.count(), 3, "those beyond the limit");
        assert!(!outbox(CancellationToken::new(), None).0.end.is_cancelled());
    }

    #[test]
    fn a_channel_that_doesnt_exist_leaves_nothing_behind() {
        let hub = new_hub(100);
        let (id, _outgoing) = connect(&hub, "a");
        let (other, _other_outgoing) = connect(&hub, "b");
        hub.attach(id, "x");
        hub.withdraw(id, "x");
        assert!(!hub.is_following(id, "x"));
        assert!(hub.lock().channels.is_empty());
        // Unless somebody else has seen it.
        hub.attach(other, "x");
        hub.attach(id, "x");
        hub.withdraw(id, "x");
        assert!(hub.is_watched("x"));
    }

    #[test]
    fn whoever_is_hit_by_a_crash_asks_again_but_not_for_ever() {
        let hub = new_hub(0);
        let crash = |client| {
            let (id, mut outgoing) = connect(&hub, client);
            let replies: Vec<Reply> = ["1", "2"]
                .map(|number| RawValue::from_string(number.into()).unwrap())
                .map(|number| Reply::new(hub.clone(), id, number))
                .into();
            let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _replies = replies;
                panic!("the test wants a crash");
            }));
            assert!(crashed.is_err());
            let is_connected = hub.lock().connections.contains_key(&id);
            (is_connected, outgoing.try_next().is_some())
        };
        for _ in 0..MOST_CRASHES {
            assert_eq!(crash("a"), (false, false), "it has to come back");
        }
        assert_eq!(crash("a"), (true, true), "it gets an answer at last");
        assert_eq!(
            crash("b"),
            (false, false),
            "others have nothing to do with it"
        );
    }

    #[test]
    fn nobody_is_refused_by_a_host_that_is_about_to_end() {
        let hub = new_hub(0);
        let (id, mut outgoing) = connect(&hub, "a");
        let refuse = || {
            let number = RawValue::from_string("7".into()).unwrap();
            let reply = Reply::new(hub.clone(), id, number);
            reply.send(Err::<(), _>(Fault::no_session()));
        };

        refuse();
        assert!(outgoing.try_next().is_some());
        hub.stop.cancel();
        refuse();
        assert!(outgoing.try_next().is_none());
    }
}
