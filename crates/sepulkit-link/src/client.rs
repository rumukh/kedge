//! What every client of a host needs.
//!
//! [`Client`] sends requests, and a stream of [`Event`]s says what happens. One task owns the
//! connection and handles everything in the order in which the host sent it. So the state from a
//! [`Mirror`](crate::mirror::Mirror) is always exact.
//!
//! If the connection breaks, the task gets it back by itself. On this computer, it starts a host if
//! there's none. Another device is looked for at all of its addresses. Requests that have no answer
//! yet are sent again. That's safe, because the host accepts everything with an ID once.
//!
//! A network doesn't say that it's gone, and neither does a computer that falls asleep. So the task
//! notices silence. If the host is on another device, it then begins a [`Rescue`] at once, but it
//! goes on with the first connection until a second one works: maybe the line is only slow.
//!
//! A phone in a pocket can't do any of that without using up its battery. There, the client
//! [pauses](Client::pause), and a [`Watcher`] hears when somebody is needed.

mod brake;
mod here;
mod rescue;
mod upload;
mod watcher;

use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    future::{pending, ready},
    io,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use ahp_types::{
    actions::{ActionEnvelope, StateAction},
    commands::{
        Implementation, InitializeParams, ReconnectParams, SubscribeParams, SubscribeResult,
        SubscribeView,
    },
    common::{ROOT_RESOURCE_URI, Uri},
    errors::ahp_error_codes::{
        NOT_FOUND, PERMISSION_DENIED, SESSION_NOT_FOUND, UNSUPPORTED_PROTOCOL_VERSION,
    },
    messages::JsonRpcError,
    notifications::{
        PartialSessionSummary, SessionAddedParams, SessionRemovedParams,
        SessionSummaryChangedParams,
    },
    state::{SessionSummary, Snapshot},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json, value::RawValue};
use tokio::{
    io::{AsyncWriteExt, ReadHalf, WriteHalf},
    sync::{
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        oneshot, watch,
    },
    task::{JoinHandle, spawn_blocking},
    time::{sleep, sleep_until, timeout},
};
use uuid::Uuid;

use self::rescue::Rescue;
pub use self::{
    here::{HostProgram, start_host},
    watcher::{Watched, Watcher, WatcherState},
};
use crate::{
    devices::{CHANGE_DEVICE, Rights},
    extension::{
        self, AddressesChanged, Dispatched, Identity, Introduction, LISTENING, Resume, Welcome,
        ZONE_CHANGED, ZoneChanged,
    },
    extensions::ONLY_ONCE,
    pipe::{self, LONGEST_REQUEST, Lines, Stream, Traffic},
    place::Place,
    remote::{
        known::Known,
        reach::Way,
        tls::{self, Trouble},
    },
    when::own_zone,
};

/// The versions of AHP that this client speaks.
const VERSIONS: [&str; 2] = ["1.1.0", "1.0.0"];

/// The exit code of a host that ended because another one is already using the folder.
pub const IN_USE: i32 = 3;

/// A host that can't start leaves the reason here, inside the folder for logs.
pub const START_PROBLEM: &str = "start-problem.txt";

/// A host that doesn't answer the first message for this long is as good as gone. The same goes
/// for one that doesn't take a message.
const LONGEST_HELLO: Duration = Duration::from_secs(60);

/// The same for another device. The connection has just worked, but that can change at any moment.
/// It doubles each time, in case the host is only slow.
const FIRST_HELLO: Duration = Duration::from_secs(3);

/// How long it's worth trying again if nobody knows what's wrong.
const LONGEST_TROUBLE: Duration = Duration::from_secs(5);

/// The same for a host that takes the connection and then drops it, because that one is about to
/// end, and on a busy computer the next one needs some time.
const LONGEST_CHANGE: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

/// After this long, the user should know why another device isn't there. The search goes on.
const LONGEST_SEARCH: Duration = Duration::from_secs(3);

/// How often the reason may change while nothing else happens.
const LOOK_AT_REASON: Duration = Duration::from_secs(1);

/// If another device doesn't answer and there's no second connection after this time, the user
/// should know that, too.
const LONGEST_DOUBT: Duration = Duration::from_secs(2);

/// Another device gives up if it hears nothing for 90 seconds. While a long message arrives, this one
/// would have nothing to say, so it says that it's listening.
const LONGEST_SILENCE: Duration = Duration::from_secs(20);

/// A slow line gets more time to say that it's still there, but not more than this.
const LONGEST_ANSWER: Duration = Duration::from_secs(10);

/// So many of the last answers say how slow a line is.
const ROUND_TRIPS: usize = 5;

/// A message of this many bytes keeps a slow line busy for a while, and everything else waits behind
/// it. A second connection would only make that worse, so it gets at least this much time.
const LONG_MESSAGE: usize = 16 * 1024;
const LONG_MESSAGE_ANSWER: Duration = Duration::from_secs(4);

/// Systems report the same change of the network several times. If the client began anew each time, it
/// would never get anywhere.
const SHORTEST_LOOK: Duration = Duration::from_secs(1);

/// If an alarm goes off this late, the computer has slept.
const NAP: Duration = Duration::from_secs(3);

/// How long the last messages may take when nobody needs the connection any more.
const LONGEST_GOODBYE: Duration = Duration::from_secs(2);

/// How long to wait before asking again for a channel that the host couldn't show, or before
/// trying again when the host has said no. It doubles each time.
const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// The first one if looking again costs nothing.
const SHORTEST_PAUSE: Duration = Duration::from_millis(50);

/// Snapshots of long chats can be huge.
const LONGEST_MESSAGE: usize = 2 * 1024 * 1024 * 1024 - 2;

/// The same for another device, which may have been taken over by somebody. It shouldn't be able to
/// fill up the memory here, where a message can need many times as much. Hosts take care that what
/// they send to other devices is shorter.
const LONGEST_FROM_THERE: usize = 128 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Options {
    pub to: Target,
    /// The name and version of the client, for information only.
    pub name: String,
    pub version: String,
    pub patience: Patience,
}

/// Which host a client wants.
#[derive(Clone, Debug)]
pub enum Target {
    /// The one on this computer.
    Here {
        place: Place,
        /// How to start a host if there's none. `None` waits until someone else does.
        host: Option<HostProgram>,
    },
    /// One on another device that's paired with this one.
    There(Way),
}

/// How long a client waits for a sign of life.
#[derive(Clone, Copy, Debug)]
pub struct Patience {
    /// After this long without a word from the host, the client asks whether it's still there.
    pub silence: Duration,
    /// If there's no answer after this time, the client connects again.
    pub answer: Duration,
}

impl Patience {
    /// Good for a host on the same computer, which may be very busy.
    pub const HERE: Self = Self {
        silence: Duration::from_secs(15),
        answer: Duration::from_secs(30),
    };
    /// Good for another device. If something is wrong, it's mostly the network, and then somebody
    /// is waiting. A connection too many costs next to nothing.
    pub const THERE: Self = Self {
        silence: Duration::from_secs(2),
        answer: Duration::from_secs(1),
    };
}

#[derive(Clone, Debug)]
pub enum Event {
    /// Connected, for the first time or again. If the host was `restarted`, a reply that it was
    /// just writing is gone, and the states that follow say what's left.
    ///
    /// This also comes without [`Event::Lost`] before it, if there was a second connection in time.
    Connected {
        host: Box<Welcome>,
        restarted: bool,
    },
    /// The connection is gone. The client gets it back by itself.
    Lost {
        /// When something has arrived for the last time.
        since: SystemTime,
    },
    /// No host can be reached, for this reason. The client goes on trying.
    NoHost(String),
    /// The whole state of a channel. It replaces everything that was known about it.
    State(Snapshot),
    Changed(Box<ActionEnvelope>),
    /// This channel no longer exists.
    Gone(Uri),
    /// After a reconnect, the host can't show this channel, for this reason. What's known about it
    /// is out of date. The client goes on asking.
    Unavailable {
        channel: Uri,
        problem: String,
    },
    SessionAdded(SessionSummary),
    SessionRemoved(Uri),
    SessionChanged {
        session: Uri,
        changes: PartialSessionSummary,
    },
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum Failure {
    #[error("{}", .0.message)]
    Refused(JsonRpcError),
    #[error("The host sent something this client doesn't understand: {0}")]
    Strange(String),
    #[error("This is too large. The limit is {} MB.", LONGEST_REQUEST / (1024 * 1024))]
    TooLarge,
    #[error("The connection to the host was closed.")]
    Closed,
    /// Only for requests that must happen [only once](ONLY_ONCE).
    #[error(
        "The host was restarted in the meantime, so nobody knows whether this was done. Look before \
         you try it again."
    )]
    Unclear,
    /// Only for what [counts now](Client::request_now).
    #[error("There's no connection at the moment, so nothing has changed.")]
    Away,
    /// The same if the connection was lost before the answer came.
    #[error(
        "The connection was lost before there was an answer. It may have been done anyway, so look \
         before you try it again."
    )]
    Lost,
}

impl Failure {
    /// AHP's or JSON-RPC's code, if the host has refused.
    pub fn code(&self) -> Option<i32> {
        match self {
            Self::Refused(error) => Some(error.code),
            _ => None,
        }
    }
}

/// Cheap to clone. The connection closes when the last one is gone.
#[derive(Clone)]
pub struct Client {
    orders: UnboundedSender<Order>,
    /// How often somebody wanted the driver to [look again](Self::look_again).
    looks: Arc<watch::Sender<u64>>,
    /// Whether nobody needs a connection [at the moment](Self::pause).
    pauses: Arc<watch::Sender<bool>>,
    /// The number of the connection that's there, or 0.
    there: Arc<AtomicUsize>,
    /// Tells the driver that somebody still needs it.
    _interest: watch::Receiver<()>,
}

enum Order {
    Request {
        method: String,
        params: Value,
        answer: Answer,
        /// The only [connection](Client::there) that this may go over, if it only counts now.
        only: Option<usize>,
    },
    Subscribe {
        channel: Uri,
        turns: Option<u32>,
        answer: Answer,
    },
    Unsubscribe {
        channel: Uri,
    },
}

type Answer = oneshot::Sender<Result<Box<RawValue>, Failure>>;

impl Client {
    /// Connects and subscribes to AHP's root channel and to [the host's](extension::HOST). The
    /// error is for the user.
    pub async fn connect(options: Options) -> Result<(Client, UnboundedReceiver<Event>), String> {
        let (client, received, mut driver) = Self::new(options);
        let connection = driver.connect().await;
        let connection = connection.map_err(|problem| problem.text)?;
        tokio::spawn(driver.run(Some(connection)));
        Ok((client, received))
    }

    /// The same, but returns at once. [`Event::Connected`] says when there's a connection, and
    /// [`Event::NoHost`] why there's none yet. Whatever the client is asked for in the meantime
    /// waits, and is then done once.
    pub fn start(options: Options) -> (Client, UnboundedReceiver<Event>) {
        let (client, received, work) = Self::prepare(options);
        tokio::spawn(work);
        (client, received)
    }

    /// The same, but nothing happens until the caller runs the last part of it. If that's dropped,
    /// the connection ends, even if somebody still has the client.
    pub fn prepare(
        options: Options,
    ) -> (
        Client,
        UnboundedReceiver<Event>,
        impl Future<Output = ()> + Send + use<>,
    ) {
        let (client, received, driver) = Self::new(options);
        (client, received, driver.run(None))
    }

    fn new(options: Options) -> (Self, UnboundedReceiver<Event>, Driver) {
        let (orders, queue) = unbounded_channel();
        let (events, received) = unbounded_channel();
        let (interest, _interest) = watch::channel(());
        let (looks, look) = watch::channel(0);
        let (pauses, pause) = watch::channel(false);
        let driver = Driver {
            options,
            look,
            pause,
            looked: None,
            id: Uuid::now_v7().to_string(),
            interest: Arc::new(interest),
            queue,
            events,
            host: None,
            seen: 0,
            channels: BTreeMap::from([
                (ROOT_RESOURCE_URI.to_owned(), Channel::default()),
                (extension::HOST.to_owned(), Channel::default()),
            ]),
            missing: BTreeMap::new(),
            last_request: 0,
            open: BTreeMap::new(),
            last_dispatch: 0,
            last_word: (Instant::now(), SystemTime::now()),
            asked: None,
            round_trips: VecDeque::new(),
            long_message: None,
            has_answers: false,
            wasted: 0,
            is_lost: false,
            was_closed: false,
            told: None,
            rescue: None,
            brake: brake::Brake::new(),
            own_zone,
            zone: None,
            connections: 0,
            there: Arc::default(),
        };
        let client = Self {
            orders,
            looks: looks.into(),
            pauses: pauses.into(),
            there: driver.there.clone(),
            _interest,
        };
        (client, received, driver)
    }

    /// Sends a request until it has an answer, also across lost connections and restarts of the
    /// host. So it has to be one that can be repeated. Those that must happen [only
    /// once](ONLY_ONCE) fail with [`Failure::Unclear`] when the host was restarted. And if the host
    /// has to [end](extension::STOP_HOST), it's also an answer that it's gone.
    ///
    /// If this is dropped, it isn't sent any more. The host may have it by then, but only if there
    /// was a connection in the meantime, see [`Event`].
    pub async fn request<R: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> Result<R, Failure> {
        self.request_over(None, method, params).await
    }

    /// The same for something that must not happen later, because the user may have said something else by
    /// then. It only goes over the connection that's there, and only once. So it fails with
    /// [`Failure::Away`] if there's none, and with [`Failure::Lost`] as soon as that one is lost.
    pub async fn request_now<R: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> Result<R, Failure> {
        match self.there.load(Ordering::Relaxed) {
            0 => Err(Failure::Away),
            there => self.request_over(Some(there), method, params).await,
        }
    }

    async fn request_over<R: DeserializeOwned>(
        &self,
        only: Option<usize>,
        method: &str,
        params: impl Serialize,
    ) -> Result<R, Failure> {
        let params =
            serde_json::to_value(params).map_err(|error| Failure::Strange(error.to_string()))?;
        let (answer, answered) = oneshot::channel();
        let method = method.to_owned();
        self.order(Order::Request {
            method,
            params,
            answer,
            only,
        })?;
        understand(answered).await
    }

    /// Follows a channel. Its state arrives as an [`Event::State`] before this returns. For a
    /// chat, `turns` limits how many of its newest turns that includes.
    pub async fn subscribe(&self, channel: &str, turns: Option<u32>) -> Result<(), Failure> {
        let (answer, answered) = oneshot::channel();
        let channel = channel.to_owned();
        self.order(Order::Subscribe {
            channel,
            turns,
            answer,
        })?;
        understand::<Value>(answered).await.map(drop)
    }

    pub fn unsubscribe(&self, channel: &str) {
        let channel = channel.to_owned();
        let _ = self.order(Order::Unsubscribe { channel });
    }

    /// The network is another one now, or there's one again. So the client finds out at once whether
    /// another device still hears it, and looks for a new way there. Otherwise, it would only notice
    /// that after a while of silence.
    ///
    /// For a host on this computer, this does nothing.
    pub fn look_again(&self) {
        self.looks.send_modify(|count| *count += 1);
    }

    /// Does without a connection to another device for as long as nobody needs it, for example because
    /// the phone is in a pocket. If there's one, it closes as soon as everything is answered: whoever
    /// allows something and puts the phone away at once doesn't expect that to wait. If there's none,
    /// nobody looks for the host any more. What has no answer by then waits for the end of the pause.
    ///
    /// The events are the same as for a connection that gets lost and comes back.
    pub fn pause(&self, is_paused: bool) {
        self.pauses.send_replace(is_paused);
    }

    /// Does something to a channel, for example sends a prompt. Returns once the host has saved
    /// it, or an error if it has refused.
    pub async fn dispatch(
        &self,
        channel: &str,
        action: &StateAction,
    ) -> Result<Dispatched, Failure> {
        self.request(
            extension::DISPATCH,
            json!({ "channel": channel, "action": action }),
        )
        .await
    }

    fn order(&self, order: Order) -> Result<(), Failure> {
        self.orders.send(order).map_err(|_| Failure::Closed)
    }
}

async fn understand<R: DeserializeOwned>(
    answered: oneshot::Receiver<Result<Box<RawValue>, Failure>>,
) -> Result<R, Failure> {
    let answer = answered.await.map_err(|_| Failure::Closed)??;
    serde_json::from_str(answer.get()).map_err(|error| Failure::Strange(error.to_string()))
}

/// The task that owns the connection.
struct Driver {
    options: Options,
    /// Says when it should look again, see [`Client::look_again`].
    look: watch::Receiver<u64>,
    /// When it has done that for the last time.
    looked: Option<Instant>,
    /// Whether it should do without a connection, see [`Client::pause`].
    pause: watch::Receiver<bool>,
    id: String,
    /// Closed when nobody needs the client any more.
    interest: Arc<watch::Sender<()>>,
    queue: UnboundedReceiver<Order>,
    events: UnboundedSender<Event>,
    host: Option<Welcome>,
    /// The number of the last action we've seen, for reconnecting.
    seen: u64,
    channels: BTreeMap<Uri, Channel>,
    /// The ones that the host didn't show after a reconnect. Maybe they don't exist any more.
    missing: BTreeMap<Uri, Missing>,
    last_request: u64,
    /// Requests without an answer, in the order in which they were sent.
    open: BTreeMap<u64, Open>,
    last_dispatch: i64,
    /// When something has arrived for the last time, on both clocks.
    last_word: (Instant, SystemTime),
    /// When we've asked whether the host is still there, if there's no answer yet.
    asked: Option<Instant>,
    /// How long that has taken the last times.
    round_trips: VecDeque<Duration>,
    /// The last request with a long message, if it may still be on its way. As everything arrives in
    /// order, an answer to a later request says that it's there.
    long_message: Option<u64>,
    /// Whether anything has been answered over this connection, besides the greeting.
    has_answers: bool,
    /// How many connections in a row were given up without that.
    wasted: u32,
    /// Whether the user knows that there's no connection, or that it doesn't answer.
    is_lost: bool,
    /// Whether the last connection was fine until the host has closed it.
    was_closed: bool,
    /// Why that's so, as far as the user knows.
    told: Option<String>,
    /// Looks for another device, also while there's a connection that may be dead.
    rescue: Option<Rescue>,
    brake: brake::Brake,
    /// Finds out in which time zone the user is now.
    own_zone: fn() -> Option<String>,
    /// The one that the host knows.
    zone: Option<String>,
    /// How many connections there have been.
    connections: usize,
    /// See [`Client::there`].
    there: Arc<AtomicUsize>,
}

#[derive(Default)]
struct Channel {
    turns: Option<u32>,
    /// Actions up to this number are already part of the state.
    from: u64,
}

struct Missing {
    turns: Option<u32>,
    /// When to ask again. `None` while the host is thinking.
    next: Option<Instant>,
    pause: Duration,
}

struct Open {
    method: String,
    params: Value,
    /// `None` if only this task wants to know.
    answer: Option<Answer>,
    subscribes: Option<(Uri, Option<u32>)>,
    /// See [`Client::request_now`].
    counts_only_now: bool,
}

struct Connection {
    lines: Lines<ReadHalf<Stream>>,
    traffic: Traffic,
    outgoing: Outgoing,
}

impl Connection {
    fn new(stream: Stream, longest_message: usize, is_here: bool) -> Self {
        let traffic = stream.traffic();
        let (read, write) = tokio::io::split(stream);
        Self {
            lines: Lines::new(read, longest_message),
            outgoing: Outgoing::new(write, traffic.clone(), is_here),
            traffic,
        }
    }

    /// When this side should say that it's still there. `before` is when it has done so.
    fn silent_until(&self, before: Instant) -> Instant {
        self.traffic.departures.last().max(before) + LONGEST_SILENCE
    }

    fn unsubscribe(&self, channel: &str) {
        let params = json!({ "channel": channel });
        let message = json!({ "jsonrpc": "2.0", "method": "unsubscribe", "params": params });
        self.outgoing.send(message.to_string());
    }

    fn say_listening(&self) {
        let message = json!({ "jsonrpc": "2.0", "method": LISTENING, "params": {} });
        self.outgoing.send(message.to_string());
    }

    fn say_zone(&self, time_zone: String) {
        let params = ZoneChanged { time_zone };
        let message = json!({ "jsonrpc": "2.0", "method": ZONE_CHANGED, "params": params });
        self.outgoing.send(message.to_string());
    }
}

/// Messages on their way to the host. A long one takes a while, and the client goes on listening in
/// the meantime.
struct Outgoing {
    /// `None` when there won't be any more.
    messages: Option<UnboundedSender<String>>,
    /// How many bytes are still here.
    waiting: Arc<AtomicUsize>,
    traffic: Traffic,
    /// If it ends before the messages do, something is wrong.
    writer: JoinHandle<io::Result<()>>,
}

impl Outgoing {
    fn new(mut to: WriteHalf<Stream>, traffic: Traffic, is_here: bool) -> Self {
        let (messages, mut queue) = unbounded_channel::<String>();
        let waiting = Arc::<AtomicUsize>::default();
        let writer = {
            let (waiting, traffic) = (waiting.clone(), traffic.clone());
            tokio::spawn(async move {
                let last = || match is_here {
                    true => traffic.departures.last(),
                    false => traffic.last(),
                };
                while let Some(message) = queue.recv().await {
                    let moved = |count| {
                        waiting.fetch_sub(count, Ordering::Relaxed);
                    };
                    let message = message.as_bytes();
                    let patience = LONGEST_HELLO;
                    pipe::write_all(&mut to, message, last, patience, moved).await?;
                    pipe::while_moving(to.flush(), last, patience).await?;
                }
                to.shutdown().await
            })
        };
        Self {
            messages: Some(messages),
            waiting,
            traffic,
            writer,
        }
    }

    /// If the connection breaks, a request is still open and gets sent again.
    fn send(&self, mut message: String) {
        message.push('\n');
        self.waiting.fetch_add(message.len(), Ordering::Relaxed);
        if let Some(messages) = &self.messages {
            let _ = messages.send(message);
        }
    }

    /// Whether a long message is on its way at the moment. An answer can't come before that's done.
    fn is_moving(&self, within: Duration) -> bool {
        let last = self.traffic.departures.last();
        self.waiting.load(Ordering::Relaxed) > 0 && last.elapsed() < within
    }

    async fn finish(&mut self) {
        self.messages = None;
        let _ = timeout(LONGEST_GOODBYE, &mut self.writer).await;
    }
}

impl Drop for Outgoing {
    /// Whatever is still waiting goes over the next connection.
    fn drop(&mut self) {
        self.writer.abort();
    }
}

/// How the time with a connection has ended.
enum Served {
    /// Nobody needs the client any more.
    Done,
    /// Nobody needs a connection at the moment.
    Paused,
    Lost,
    /// This one works, and the last one hasn't answered for a while.
    Better(Connection),
}

/// Any message from the host.
#[derive(Deserialize)]
struct Message<'a> {
    id: Option<u64>,
    method: Option<String>,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
    #[serde(borrow)]
    result: Option<&'a RawValue>,
    error: Option<JsonRpcError>,
}

#[derive(Deserialize)]
struct Hello {
    #[serde(rename = "_meta")]
    meta: Option<Map<String, Value>>,
    #[serde(default, rename = "serverSeq")]
    server_seq: u64,
    #[serde(default)]
    snapshots: Option<Vec<Snapshot>>,
    #[serde(default)]
    actions: Option<Vec<ActionEnvelope>>,
    #[serde(default)]
    missing: Vec<Uri>,
}

impl Driver {
    async fn run(mut self, mut connection: Option<Connection>) {
        loop {
            let mut current = match connection.take() {
                Some(connection) => connection,
                None => match self.get_connected().await {
                    Some(connection) => connection,
                    None => return,
                },
            };
            match self.serve(&mut current).await {
                Served::Done => {
                    self.note_seen();
                    return current.outgoing.finish().await;
                }
                Served::Paused => {
                    tracing::debug!("nobody needs the connection at the moment");
                    self.was_closed = false;
                    self.tell_lost();
                    current.outgoing.finish().await;
                }
                Served::Lost => {}
                Served::Better(better) => connection = Some(better),
            }
        }
    }

    /// Tries until it works, except during a [pause](Client::pause). `None` if nobody needs the client
    /// any more.
    async fn get_connected(&mut self) -> Option<Connection> {
        let interest = self.interest.clone();
        loop {
            let changes = self.pause_changes();
            let is_paused = self.is_paused();
            if is_paused {
                self.rescue = None;
            }
            tokio::select! {
                biased;
                () = interest.closed() => return None,
                // Whatever has happened to the network in the meantime, the search is new anyway.
                () = changes => self.look.mark_unchanged(),
                connection = self.keep_trying(), if !is_paused => return Some(connection),
            }
        }
    }

    fn is_paused(&self) -> bool {
        matches!(self.options.to, Target::There(_)) && *self.pause.borrow()
    }

    /// Whether nobody waits for an answer to something that the host has got.
    fn has_all_answers(&self) -> bool {
        let is_waited_for = |open: &Open| !open.is_ping() && !open.is_abandoned();
        !self.open.values().any(is_waited_for)
    }

    /// Is ready when a pause begins or ends after this.
    fn pause_changes(&mut self) -> impl Future<Output = ()> + Send + use<> {
        self.pause.mark_unchanged();
        let mut pause = self.pause.clone();
        async move {
            if pause.changed().await.is_err() {
                // There's no client any more, and others look after that.
                pending().await
            }
        }
    }

    async fn keep_trying(&mut self) -> Connection {
        let mut pause = FIRST_PAUSE;
        let mut short_pause = SHORTEST_PAUSE;
        loop {
            let wish = self.wish_to_look();
            let connected = tokio::select! {
                biased;
                () = wish => {
                    self.begin_to_look();
                    pause = FIRST_PAUSE;
                    continue;
                }
                connected = self.connect() => connected,
            };
            let problem = match connected {
                Ok(connection) => return connection,
                Err(problem) => problem,
            };
            let is_gone = self.was_closed && problem.text != NOT_WELCOME;
            self.tell_no_host(problem.text);
            if is_gone {
                self.answer_for_the_host();
            }
            match (&self.options.to, problem.kind) {
                // Somebody else starts it, and that can be at any moment.
                (Target::Here { host: None, .. }, _) => {
                    sleep(short_pause).await;
                    short_pause = (short_pause * 2).min(FIRST_PAUSE);
                }
                (Target::Here { .. }, _) => sleep(FIRST_PAUSE).await,
                // Another device that has said no will hardly change its mind.
                (Target::There(way), Kind::Clear) => {
                    tokio::select! {
                        () = wait_for_news(way, pause) => {}
                        () = self.wish_to_look() => {}
                    }
                    pause = (pause * 2).min(LONGEST_PAUSE);
                }
                // A search has its own pauses, and it's still going on.
                (Target::There(_), _) => {}
            }
        }
    }

    /// Is ready when somebody wants the driver to look again. Then call [`Self::begin_to_look`].
    fn wish_to_look(&self) -> impl Future<Output = ()> + Send + use<> {
        let is_far = matches!(self.options.to, Target::There(_));
        let mut look = self.look.clone();
        let soonest = self.looked.map(|looked| looked + SHORTEST_LOOK);
        async move {
            // Without a client, there's nobody who could want that.
            if !is_far || look.changed().await.is_err() {
                return pending().await;
            }
            if let Some(soonest) = soonest {
                sleep_until(soonest.into()).await;
            }
        }
    }

    /// A search that's going on forgets what it was waiting for.
    fn begin_to_look(&mut self) {
        tracing::info!("the network may be another one now");
        self.look.mark_unchanged();
        self.looked = Some(Instant::now());
        if let Some(rescue) = &mut self.rescue {
            rescue.look_anew();
        }
    }

    fn tell(&self, event: Event) {
        let _ = self.events.send(event);
    }

    /// Once is enough.
    fn tell_no_host(&mut self, problem: String) {
        if self.told.as_ref() != Some(&problem) {
            self.tell(Event::NoHost(problem.clone()));
            self.told = Some(problem);
        }
    }

    /// The host has closed the connection and is gone. If somebody wanted it to end, it has done
    /// that, and only its answer got lost.
    fn answer_for_the_host(&mut self) {
        let is_done = |_: &u64, open: &mut Open| open.method == extension::STOP_HOST;
        for (_, open) in self.open.extract_if(.., is_done) {
            if let Some(answer) = open.answer {
                let _ = answer.send(Ok(RawValue::NULL.to_owned()));
            }
        }
    }

    /// What [only counts now](Client::request_now) isn't sent once more over another connection.
    fn give_up(&mut self) {
        for (_, open) in self.open.extract_if(.., |_, open| open.counts_only_now) {
            if let Some(answer) = open.answer {
                let _ = answer.send(Err(Failure::Lost));
            }
        }
    }

    fn tell_connected(&mut self, restarted: bool) {
        (self.is_lost, self.told) = (false, None);
        self.connections += 1;
        self.there.store(self.connections, Ordering::Relaxed);
        if let Some(host) = &self.host {
            let host = Box::new(host.clone());
            self.tell(Event::Connected { host, restarted });
        }
    }

    /// Once is enough.
    fn tell_lost(&mut self) {
        if self.is_lost {
            return;
        }
        self.is_lost = true;
        self.there.store(0, Ordering::Relaxed);
        self.give_up();
        tracing::debug!("the connection is lost");
        self.tell(Event::Lost {
            since: self.last_word.1,
        });
        self.note_seen();
    }

    /// Later, the user may want to know when the other device was there for the last time.
    fn note_seen(&self) {
        if let Target::There(way) = &self.options.to {
            let (device, at) = (way.device.clone(), self.last_word.1);
            Known::new(&way.folder).later(move |known| known.note_seen(&device, at));
        }
    }

    /// How long the host may take to say that it's still there. It doubles with every connection
    /// that was given up before anything had got through. Otherwise, a long message on a very slow
    /// line could begin again and again, and never arrive.
    fn longest_answer(&self) -> Duration {
        let mut usual = longest_answer(self.options.patience.answer, &self.round_trips);
        if self.long_message.is_some() {
            usual = usual.max(LONG_MESSAGE_ANSWER);
        }
        let longest = LONGEST_HELLO.max(usual);
        (usual * 2_u32.pow(self.wasted.min(10))).min(longest)
    }

    async fn serve(&mut self, connection: &mut Connection) -> Served {
        self.asked = None;
        self.rescue = None;
        let start = Instant::now();
        let mut doubts_since = start;
        let mut listening = Instant::now();
        let mut look_at_reason = Instant::now();
        let was_closed = loop {
            let last_word = connection.traffic.arrivals.last();
            if last_word != self.last_word.0 {
                // Later, the computer may have slept, and not every clock counts that.
                let at = SystemTime::now().checked_sub(last_word.elapsed());
                self.last_word = (last_word, at.unwrap_or(SystemTime::UNIX_EPOCH));
            }
            let too_quiet = Alarm::at(match self.asked {
                None => last_word + self.options.patience.silence,
                // Half a message is a sign of life, too.
                Some(asked) => asked.max(last_word) + self.longest_answer(),
            });
            let next = self.missing.values().filter_map(|it| it.next).min();
            let look_again = async {
                match next {
                    Some(next) => sleep_until(next.into()).await,
                    None => pending().await,
                }
            };
            let is_lost = self.is_lost;
            let interest = self.interest.clone();
            let is_far = matches!(self.options.to, Target::There(_));
            let silent_until = connection.silent_until(listening);
            let wish = self.wish_to_look();
            let pause_changes = self.pause_changes();
            let can_pause = self.is_paused() && (is_lost || self.has_all_answers());
            let (is_searching, rescue) = (self.rescue.is_some(), &mut self.rescue);
            let another = async {
                match rescue {
                    Some(rescue) => rescue.found().await,
                    None => pending().await,
                }
            };
            tokio::select! {
                // What has already arrived shows that the host is still there.
                biased;
                // Whoever asks for something without a connection can still take it back. So nothing
                // goes into one that's probably dead.
                order = self.queue.recv(), if !is_lost => {
                    let Some(order) = order else {
                        return Served::Done;
                    };
                    self.obey(connection, order);
                }
                () = interest.closed(), if is_lost => return Served::Done,
                () = ready(()), if can_pause => return Served::Paused,
                () = pause_changes => {}
                () = look_again => self.ask_for_missing(connection),
                line = connection.lines.next() => match line {
                    Ok(Some(line)) => {
                        self.rescue = None;
                        if is_lost {
                            self.tell_connected(false);
                        }
                        let asked = self.asked.take();
                        if let Err(error) = self.hear(line, asked) {
                            tracing::warn!("ignored a message of the host: {error}");
                        }
                    }
                    Ok(None) => {
                        tracing::info!("the host has closed the connection");
                        break true;
                    }
                    Err(error) => {
                        tracing::warn!("the connection to the host broke: {error}");
                        // With other errors, this computer has cut it, for example because it has
                        // lost its network.
                        break matches!(
                            error.kind(),
                            io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
                        );
                    }
                },
                sent = &mut connection.outgoing.writer => {
                    if let Err(error) = sent.map_err(io::Error::other).flatten() {
                        tracing::warn!("couldn't send to the host: {error}");
                    }
                    break false;
                }
                another = another => match another {
                    _ if connection.traffic.arrivals.last() > doubts_since => {
                        tracing::info!("the host was only slow");
                        // Another connection would have to begin with everything again.
                        self.rescue = None;
                        self.asked = Some(Instant::now());
                    }
                    Ok(better) => {
                        tracing::info!("there's a better connection to the host");
                        self.wasted = match self.has_answers {
                            true => 0,
                            false => self.wasted + 1,
                        };
                        return Served::Better(self.go_on_with(better));
                    }
                    // It's the same host, so this connection is over as well.
                    Err(problem) if problem.kind == Kind::Clear => break false,
                    Err(problem) => {
                        tracing::info!(problem.text, "another connection doesn't work either");
                    }
                },
                () = wish => {
                    // As after a sleep: if this connection still works, its answer is faster than
                    // another connection. If not, no time is lost.
                    self.begin_to_look();
                    if let (None, Target::There(way)) = (&self.rescue, &self.options.to) {
                        self.rescue = Some(Rescue::new(way.clone(), self.greeting()));
                        doubts_since = Instant::now();
                    }
                    if self.asked.is_none() {
                        self.ask_for_life(connection);
                    }
                }
                () = sleep_until(too_quiet.at.into()), if !is_searching => {
                    let is_news = connection.traffic.arrivals.last() > last_word;
                    let is_busy = connection.outgoing.is_moving(self.longest_answer());
                    match (self.asked, &self.options.to) {
                        _ if is_news => {}
                        (Some(_), _) if is_busy => self.asked = Some(Instant::now()),
                        (Some(_), Target::Here { .. }) => {
                            tracing::warn!("the host doesn't answer any more");
                            break false;
                        }
                        (asked, Target::There(way)) if asked.is_some() || too_quiet.is_late() => {
                            tracing::info!(
                                silence = ?last_word.elapsed(),
                                asked = ?asked.map(|asked| asked.elapsed()),
                                waiting = connection.outgoing.waiting.load(Ordering::Relaxed),
                                "the host doesn't answer, so there may be a better connection"
                            );
                            self.rescue = Some(Rescue::new(way.clone(), self.greeting()));
                            doubts_since = Instant::now();
                            if asked.is_none() {
                                self.ask_for_life(connection);
                            }
                        }
                        _ => self.ask_for_life(connection),
                    }
                }
                () = sleep_until((doubts_since + LONGEST_DOUBT).into()),
                    if is_searching && !is_lost => {
                    if connection.traffic.arrivals.last() > doubts_since {
                        // A part of a long message is a sign of life, too.
                        self.rescue = None;
                        self.asked = Some(Instant::now());
                    } else {
                        self.tell_lost();
                    }
                }
                () = sleep_until(look_at_reason.into()), if is_searching && is_lost => {
                    look_at_reason = Instant::now() + LOOK_AT_REASON;
                    if connection.traffic.arrivals.last() > doubts_since {
                        // Only a part of a long message, and the rest can take minutes. But somebody
                        // is there again.
                        self.rescue = None;
                        self.asked = Some(Instant::now());
                        self.tell_connected(false);
                    } else if let Some(problem) = self.rescue.as_ref().and_then(Rescue::problem) {
                        self.tell_no_host(problem);
                    }
                }
                () = sleep_until(silent_until.into()), if is_far => {
                    listening = Instant::now();
                    connection.say_listening();
                }
            }
        };
        self.was_closed = was_closed && !self.is_lost;
        self.brake.note_end(start.elapsed());
        self.tell_lost();
        Served::Lost
    }

    fn ask_for_life(&mut self, connection: &Connection) {
        self.asked = Some(Instant::now());
        self.ask(connection, Open::ping());
    }

    fn obey(&mut self, connection: &Connection, order: Order) {
        let open = match order {
            Order::Request {
                method,
                mut params,
                answer,
                only,
            } => {
                if answer.is_closed() {
                    return;
                }
                let there = self.there.load(Ordering::Relaxed);
                if only.is_some_and(|only| only != there) {
                    let _ = answer.send(Err(Failure::Away));
                    return;
                }
                if method == extension::DISPATCH {
                    self.last_dispatch += 1;
                    params["clientSeq"] = self.last_dispatch.into();
                    // Whatever the user writes now goes by the clock that they see.
                    let zone = (self.own_zone)().filter(|zone| self.zone.as_ref() != Some(zone));
                    if let Some(zone) = zone {
                        connection.say_zone(zone.clone());
                        self.zone = Some(zone);
                    }
                }

                Open {
                    method,
                    params,
                    answer: Some(answer),
                    subscribes: None,
                    counts_only_now: only.is_some(),
                }
            }
            Order::Subscribe {
                channel,
                turns,
                answer,
            } => Open::subscribe(channel, turns, Some(answer)),
            Order::Unsubscribe { channel } => {
                self.channels.remove(&channel);
                self.missing.remove(&channel);
                let is_it = |_: &u64, open: &mut Open| {
                    let subscribes = open.subscribes.as_ref();
                    subscribes.is_some_and(|(it, _)| *it == channel)
                };
                // A state that comes too late would bring the channel back.
                for (_, open) in self.open.extract_if(.., is_it) {
                    if let Some(answer) = open.answer {
                        let _ = answer.send(Ok(RawValue::NULL.to_owned()));
                    }
                }
                return connection.unsubscribe(&channel);
            }
        };
        let is_last = open.method == extension::STOP_HOST;
        self.ask(connection, open);
        // Somebody waits for this, and the answer may take long. Whether the other device is there
        // at all should be clear sooner than that. But if this arrives when the host has ended,
        // Windows throws away here what nobody has read yet, and that can be its last answer.
        if self.asked.is_none() && !is_last && matches!(self.options.to, Target::There(_)) {
            self.ask_for_life(connection);
        }
    }

    fn ask(&mut self, connection: &Connection, open: Open) {
        self.last_request += 1;
        tracing::debug!(request = self.last_request, open.method, "asking");
        let message = open.message(self.last_request);
        if message.len() > LONGEST_REQUEST {
            if let Some(answer) = open.answer {
                let _ = answer.send(Err(Failure::TooLarge));
            }
            return;
        }
        self.open.insert(self.last_request, open);
        self.send(connection, self.last_request, message);
    }

    fn send(&mut self, connection: &Connection, request: u64, message: String) {
        if message.len() >= LONG_MESSAGE {
            self.long_message = Some(request);
        }
        connection.outgoing.send(message);
    }

    fn ask_for_missing(&mut self, connection: &Connection) {
        let mut due = Vec::new();
        for (channel, missing) in &mut self.missing {
            if missing.next.is_some_and(|next| next <= Instant::now()) {
                missing.next = None;
                due.push(Open::subscribe(channel.clone(), missing.turns, None));
            }
        }
        for open in due {
            self.ask(connection, open);
        }
    }

    /// `asked` is when we've asked for a sign of life, if we did.
    fn hear(&mut self, line: &[u8], asked: Option<Instant>) -> Result<(), serde_json::Error> {
        let message: Message = serde_json::from_slice(line)?;
        let params = message.params.map_or("null", RawValue::get);
        match message.method.as_deref() {
            None => return self.hear_answer(message, asked),
            Some("action") => self.hear_action(serde_json::from_str(params)?),
            Some("root/sessionAdded") => {
                let params: SessionAddedParams = serde_json::from_str(params)?;
                self.tell(Event::SessionAdded(params.summary));
            }
            Some("root/sessionRemoved") => {
                let params: SessionRemovedParams = serde_json::from_str(params)?;
                self.tell(Event::SessionRemoved(params.session));
            }
            Some("root/sessionSummaryChanged") => {
                let params: SessionSummaryChangedParams = serde_json::from_str(params)?;
                self.tell(Event::SessionChanged {
                    session: params.session,
                    changes: params.changes,
                });
            }
            Some(extension::ADDRESSES_CHANGED) => {
                let params: AddressesChanged = serde_json::from_str(params)?;
                if let Some(host) = &mut self.host
                    && let Some(device) = &mut host.device
                {
                    device.addresses = params.addresses;
                    if let Target::There(way) = &self.options.to {
                        remember(way, host.clone());
                    }
                }
            }
            Some(_) => {}
        }
        Ok(())
    }

    fn hear_action(&mut self, change: ActionEnvelope) {
        self.seen = self.seen.max(change.server_seq);
        let known = self.channels.get(&change.channel);
        if known.is_some_and(|channel| change.server_seq > channel.from) {
            self.tell(Event::Changed(Box::new(change)));
        }
    }

    fn hear_state(&mut self, snapshot: Snapshot) {
        let from = u64::try_from(snapshot.from_seq).unwrap_or_default();
        self.seen = self.seen.max(from);
        // Somebody may have lost interest while it was on its way.
        if let Some(channel) = self.channels.get_mut(&snapshot.resource) {
            channel.from = from;
            self.tell(Event::State(snapshot));
        }
    }

    fn hear_answer(
        &mut self,
        message: Message<'_>,
        asked: Option<Instant>,
    ) -> Result<(), serde_json::Error> {
        let Some(open) = message.id.and_then(|id| self.open.remove(&id)) else {
            return Ok(());
        };
        tracing::debug!(request = message.id, "answered");
        self.has_answers = true;
        self.long_message
            .take_if(|long| message.id.is_some_and(|id| id >= *long));
        if open.is_ping()
            && let Some(asked) = asked
        {
            self.round_trips.push_back(asked.elapsed());
            if self.round_trips.len() > ROUND_TRIPS {
                self.round_trips.pop_front();
            }
        }
        let result = match (message.error, message.result) {
            (Some(error), _) => Err(Failure::Refused(error)),
            (None, Some(result)) => Ok(result.to_owned()),
            (None, None) => Ok(RawValue::NULL.to_owned()),
        };
        match (&result, open.subscribes) {
            (Ok(result), Some((channel, turns))) => {
                self.missing.remove(&channel);
                let from = 0;
                self.channels.insert(channel, Channel { turns, from });
                let result: SubscribeResult = serde_json::from_str(result.get())?;
                if let Some(snapshot) = result.snapshot {
                    self.hear_state(snapshot);
                }
            }
            (Err(Failure::Refused(error)), Some((channel, _))) if open.answer.is_none() => {
                self.hear_why_missing(channel, error);
            }
            _ => {}
        }
        if let Some(answer) = open.answer {
            let _ = answer.send(result);
        }
        Ok(())
    }

    fn hear_why_missing(&mut self, channel: Uri, error: &JsonRpcError) {
        let Some(missing) = self.missing.get_mut(&channel) else {
            return;
        };
        // The last one means that this device may only watch now, and that it doesn't get to see this
        // any more.
        if matches!(
            error.code,
            NOT_FOUND | SESSION_NOT_FOUND | PERMISSION_DENIED
        ) {
            self.missing.remove(&channel);
            return self.tell(Event::Gone(channel));
        }
        missing.next = Some(Instant::now() + missing.pause);
        missing.pause = (missing.pause * 2).min(LONGEST_PAUSE);
        let problem = error.message.clone();
        self.tell(Event::Unavailable { channel, problem });
    }

    /// Finds or starts a host, picks up where the last connection ended, and sends again what has
    /// no answer.
    async fn connect(&mut self) -> Result<Connection, Problem> {
        self.brake.wait().await;
        match &self.options.to {
            Target::Here { .. } => self.connect_here().await,
            Target::There(way) => {
                let way = way.clone();
                self.connect_there(&way).await
            }
        }
    }

    async fn connect_here(&mut self) -> Result<Connection, Problem> {
        let start = Instant::now();
        let mut dropped = None;
        let mut pause = Duration::from_millis(10);
        loop {
            let problem = match self.try_connect_here().await {
                Ok(connection) => return Ok(connection),
                Err(problem) => problem,
            };
            let is_late = match problem.kind {
                // If somebody has killed a host, the system can take a long time until it drops the connection, and the
                // next one only comes after that.
                Kind::Dropped => {
                    dropped.get_or_insert_with(Instant::now).elapsed() > LONGEST_CHANGE
                }
                Kind::Unclear => start.elapsed() > LONGEST_TROUBLE,
                Kind::Clear => true,
            };
            if is_late {
                return Err(problem);
            }
            sleep(pause).await;
            pause = (pause * 2).min(Duration::from_millis(100));
        }
    }

    async fn try_connect_here(&mut self) -> Result<Connection, Problem> {
        let Target::Here {
            place,
            host: program,
        } = self.options.to.clone()
        else {
            return Err(Problem::clear("The host isn't on this computer."));
        };
        tracing::debug!("connecting");
        let (stream, started) = here::reach(&place, program.as_ref()).await?;
        tracing::debug!("waiting for the first word of the host");
        let found = greet(stream, self.greeting(), LONGEST_HELLO, true).await?;
        let connection = self.go_on_with(found);
        let host = self.host.as_ref().map(|host| host.identity.process);
        let is_looked_after = program.is_some_and(|program| program.is_supervisor());
        if let Some(mut started) = started
            && started.id() != host
            && !is_looked_after
        {
            // Another client was faster, so nobody needs this one. It would only wait for its
            // chance.
            let _ = started.start_kill();
        }
        Ok(connection)
    }

    /// If this fails, the search may still go on.
    async fn connect_there(&mut self, way: &Way) -> Result<Connection, Problem> {
        let start = Instant::now();
        let greeting = self.greeting();
        let new = || Rescue::new(way.clone(), greeting);
        let rescue = self.rescue.get_or_insert_with(new);
        loop {
            let rest = LONGEST_SEARCH.saturating_sub(start.elapsed());
            if timeout(rest, rescue.reach()).await.is_err() {
                let problem = rescue.problem();
                let not_yet = || "The other device hasn't answered yet.".into();
                let problem = problem.unwrap_or_else(not_yet);
                return Err(Problem::unclear(problem));
            }
            // From here on, it's only slow.
            match rescue.hear_hello().await {
                Ok(found) => return Ok(self.go_on_with(found)),
                Err(problem) if problem.kind == Kind::Clear => return Err(problem),
                Err(problem) if start.elapsed() > LONGEST_SEARCH => return Err(problem),
                Err(_) => {}
            }
        }
    }

    /// From now on, this connection is the one that counts. Whatever has no answer yet is sent again.
    fn go_on_with(&mut self, found: Found) -> Connection {
        let Found {
            connection,
            hello,
            channels,
            zone,
        } = found;
        (self.rescue, self.has_answers, self.zone) = (None, false, zone);
        // Somebody may have lost interest since the greeting.
        let is_over = |channel: &&Uri| !self.channels.contains_key(*channel);
        let over = channels.iter().filter(is_over);
        over.for_each(|channel| connection.unsubscribe(channel));
        self.give_up();
        self.welcome(hello);
        self.open
            .retain(|_, open| !open.is_ping() && !open.is_abandoned());
        self.long_message = None;
        let again = self.open.iter().map(|(id, open)| (*id, open.message(*id)));
        for (id, message) in again.collect::<Vec<_>>() {
            self.send(&connection, id, message);
        }
        connection
    }

    fn greeting(&self) -> Greeting {
        let channels: Vec<Uri> = self.channels.keys().cloned().collect();
        let zone = (self.own_zone)();
        let (method, params) = self.hello(channels.clone(), zone.clone());
        let message = json!({ "jsonrpc": "2.0", "id": 0, "method": method, "params": params });
        Greeting {
            message: message.to_string(),
            channels,
            zone,
        }
    }

    fn hello(&self, subscriptions: Vec<Uri>, zone: Option<String>) -> (&'static str, Value) {
        let channel = ROOT_RESOURCE_URI.to_owned();
        if self.host.is_none() {
            let params = InitializeParams {
                channel,
                meta: extension::to_meta(&Introduction {
                    time_zone: zone,
                    rests: false,
                }),
                protocol_versions: VERSIONS.map(str::to_owned).into(),
                client_id: self.id.clone(),
                client_info: Some(Implementation {
                    name: self.options.name.clone(),
                    version: Some(self.options.version.clone()),
                    title: None,
                }),
                initial_subscriptions: Some(subscriptions),
                locale: None,
                capabilities: None,
            };
            return ("initialize", json!(params));
        }
        let turns = self.channels.iter();
        let turns = turns.filter_map(|(uri, channel)| Some((uri.clone(), channel.turns?)));
        let params = ReconnectParams {
            channel,
            meta: extension::to_meta(&Resume {
                turns: turns.collect(),
                host: self.host.as_ref().map(|host| host.identity.instance),
                time_zone: zone,
            }),
            client_id: self.id.clone(),
            last_seen_server_seq: i64::try_from(self.seen).unwrap_or(i64::MAX),
            subscriptions,
            windows: None,
        };
        ("reconnect", json!(params))
    }

    fn welcome(&mut self, hello: Hello) {
        self.seen = self.seen.max(hello.server_seq);
        let host = extension::from_meta(hello.meta.as_ref());
        let host: Welcome = host.unwrap_or_else(|| {
            let unknown = Identity {
                instance: Uuid::nil(),
                version: String::new(),
                process: 0,
            };
            unknown.into()
        });
        let before = self.host.replace(host.clone());
        let is_other = |before: Welcome| before.identity.instance != host.identity.instance;
        let restarted = before.is_some_and(is_other);
        tracing::debug!(host = host.identity.process, restarted, "connected");
        self.tell_connected(restarted);
        if let Target::There(way) = &self.options.to {
            remember(way, host);
        }
        if restarted {
            for (_, open) in self.open.extract_if(.., |_, open| open.is_only_once()) {
                if let Some(answer) = open.answer {
                    let _ = answer.send(Err(Failure::Unclear));
                }
            }
        }

        for channel in hello.missing {
            if self.channels.remove(&channel).is_some() {
                self.tell(Event::Gone(channel));
            }
        }
        if let Some(snapshots) = hello.snapshots {
            let shown: HashSet<Uri> = snapshots.iter().map(|it| it.resource.clone()).collect();
            let missing = self
                .channels
                .extract_if(.., |channel, _| !shown.contains(channel));
            self.missing.extend(missing.map(|(channel, known)| {
                let missing = Missing {
                    turns: known.turns,
                    next: Some(Instant::now()),
                    pause: FIRST_PAUSE,
                };
                (channel, missing)
            }));
            // They're from different moments. So something between them may come a second time, but
            // nothing gets lost.
            let first = snapshots.iter().map(|it| it.from_seq).min();
            for snapshot in snapshots {
                self.hear_state(snapshot);
            }
            if let Some(first) = first {
                self.seen = u64::try_from(first).unwrap_or_default();
            }
        }
        for change in hello.actions.unwrap_or_default() {
            self.hear_action(change);
        }
    }
}

/// What another device says about itself helps to find it when something has changed.
fn remember(way: &Way, host: Welcome) {
    if let Some(device) = host.device {
        let id = way.device.clone();
        Known::new(&way.folder).later(move |known| {
            let news = (host.rights, &device.addresses[..]);
            known.update(&id, None, Some(news))
        });
    }
}

/// A slow line needs more time than the `usual` one, and another connection wouldn't make it any
/// faster. Outages also make answers slow, but not all of them. If they counted, the next one would
/// be noticed much later. So it's the fastest answers that count, except for a single lucky one.
fn longest_answer(usual: Duration, round_trips: &VecDeque<Duration>) -> Duration {
    let mut times: Vec<Duration> = round_trips.iter().copied().collect();
    times.sort();
    match times.len() {
        // Too few to tell the two apart.
        ..3 => usual,
        count => usual.max((times[count / 4] * 3).min(LONGEST_ANSWER)),
    }
}

struct Alarm {
    at: Instant,
    /// The same moment on the clock on the wall.
    clock: SystemTime,
}

impl Alarm {
    fn at(at: Instant) -> Self {
        let rest = at.saturating_duration_since(Instant::now());
        let clock = SystemTime::now() + rest;
        Self { at, clock }
    }

    /// Whether the computer has slept in the meantime. On some systems, only the clock on the wall
    /// goes on then.
    fn is_late(&self) -> bool {
        let late = SystemTime::now().duration_since(self.clock);
        self.at.elapsed() > NAP || late.is_ok_and(|late| late > NAP)
    }
}

/// The first message over a new connection.
#[derive(Clone)]
struct Greeting {
    message: String,
    /// What the client wants to follow from then on.
    channels: Vec<Uri>,
    /// The time zone that it says.
    zone: Option<String>,
}

/// A connection over which the host has said hello.
struct Found {
    connection: Connection,
    hello: Hello,
    /// These are the same as in the [`Greeting`].
    channels: Vec<Uri>,
    zone: Option<String>,
}

/// Says hello, and waits for the answer. `patience` is for silence: if a long state is on its way,
/// that may take as long as it needs.
async fn greet(
    stream: Stream,
    greeting: Greeting,
    patience: Duration,
    is_here: bool,
) -> Result<Found, Problem> {
    let (longest, silence) = match is_here {
        true => (LONGEST_MESSAGE, Kind::Clear),
        false => (LONGEST_FROM_THERE, Kind::Unclear),
    };
    let mut connection = Connection::new(stream, longest, is_here);
    connection.outgoing.send(greeting.message);
    if !has_answer(&mut connection, patience).await? {
        return Err(Problem::new(silence, "The host doesn't answer."));
    }
    let line = connection.lines.next().await?;
    let line = line.ok_or_else(|| Problem::dropped("The host closed the connection."))?;
    let strange = |error| Problem::clear(format!("The host answered something strange: {error}."));
    let answer: Message = serde_json::from_slice(line).map_err(strange)?;
    if let Some(error) = answer.error {
        return Err(Problem::clear(match error.code {
            UNSUPPORTED_PROTOCOL_VERSION => OTHER_VERSION.into(),
            _ => error.message,
        }));
    }
    let hello = answer.result.map_or("{}", RawValue::get);
    let hello = serde_json::from_str(hello).map_err(strange)?;
    Ok(Found {
        connection,
        hello,
        channels: greeting.channels,
        zone: greeting.zone,
    })
}

/// Waits for a message, for as long as something of it arrives. Returns false if nothing does.
async fn has_answer(connection: &mut Connection, patience: Duration) -> io::Result<bool> {
    let start = Instant::now();
    let mut listening = start;
    loop {
        let last = connection.traffic.arrivals.last().max(start);
        let silent_until = connection.silent_until(listening);
        tokio::select! {
            biased;
            // The end of the connection is something, too.
            there = connection.lines.is_there() => return there.map(|_| true),
            () = sleep_until((last + patience).into()) => {
                if connection.traffic.arrivals.last().max(start) == last {
                    return Ok(false);
                }
            }
            () = sleep_until(silent_until.into()) => {
                listening = Instant::now();
                connection.say_listening();
            }
        }
    }
}

/// Waits this long, or until something has changed in the list of devices. Maybe the user has
/// paired the two again.
async fn wait_for_news(way: &Way, patience: Duration) {
    let until = Instant::now() + patience;
    let stamp = || {
        let known = Known::new(&way.folder);
        async { spawn_blocking(move || known.stamp()).await.ok() }
    };
    let before = stamp().await;
    while Instant::now() < until && stamp().await == before {
        sleep(FIRST_PAUSE.min(patience)).await;
    }
}

impl Open {
    fn subscribe(channel: Uri, turns: Option<u32>, answer: Option<Answer>) -> Self {
        let mut params = SubscribeParams::new(channel.clone());
        params.view = turns.map(|turns| SubscribeView {
            turns: Some(turns.into()),
        });
        Self {
            method: "subscribe".into(),
            params: json!(params),
            answer,
            subscribes: Some((channel, turns)),
            counts_only_now: false,
        }
    }

    fn ping() -> Self {
        Self {
            method: "ping".into(),
            params: json!({ "channel": ROOT_RESOURCE_URI }),
            answer: None,
            subscribes: None,
            counts_only_now: false,
        }
    }

    fn is_ping(&self) -> bool {
        self.answer.is_none() && self.subscribes.is_none()
    }

    /// Whether nobody waits for this any more. Maybe the user has taken it back.
    fn is_abandoned(&self) -> bool {
        let answer = self.answer.as_ref();
        self.subscribes.is_none() && answer.is_some_and(oneshot::Sender::is_closed)
    }

    /// Whether another host mustn't do this once more. It can't know whether the last one has done it.
    fn is_only_once(&self) -> bool {
        match &*self.method {
            // By now, somebody may have taken back what this gives.
            CHANGE_DEVICE => self.params["rights"] == json!(Rights::Full),
            extension::TRUST_FOLDER => self.params["trusted"] == true,
            method => ONLY_ONCE.contains(&method),
        }
    }

    fn message(&self, id: u64) -> String {
        let (method, params) = (&self.method, &self.params);
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
    }
}

const OTHER_VERSION: &str = "This is another version of Sepulkit, and the two don't understand each \
                             other. Update the older one.";

/// What [`Event::NoHost`] says if the other device has locked this one out.
pub const NOT_WELCOME: &str = "The other device doesn't let this one in any more. If that's a \
                               mistake, pair the two again.";

/// Makes sure that there's a host on this computer, for whoever wants nothing from it. The error is for
/// the user.
pub async fn wake_host(place: &Place, host: &HostProgram) -> Result<(), String> {
    let reached = here::reach(place, Some(host)).await;
    reached.map(drop).map_err(|problem| problem.text)
}

/// Why there's no connection.
struct Problem {
    kind: Kind,
    /// For the user.
    text: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The host has taken the connection, but not kept it.
    Dropped,
    /// It may work in a moment.
    Unclear,
    /// Trying again doesn't help.
    Clear,
}

impl Problem {
    fn new(kind: Kind, text: impl Into<String>) -> Self {
        let text = text.into();
        Self { kind, text }
    }

    fn dropped(text: impl Into<String>) -> Self {
        Self::new(Kind::Dropped, text)
    }

    fn unclear(text: impl Into<String>) -> Self {
        Self::new(Kind::Unclear, text)
    }

    fn clear(text: impl Into<String>) -> Self {
        Self::new(Kind::Clear, text)
    }
}

/// A connection broke before the host has said hello.
impl From<io::Error> for Problem {
    fn from(error: io::Error) -> Self {
        match tls::trouble(&error) {
            Some(Trouble::Refused) => Self::clear(NOT_WELCOME),
            Some(Trouble::Leaving) => Self::dropped(
                "The other device is locking this one out, but hasn't saved that yet.",
            ),
            _ => Self::dropped(format!("The connection to the host broke: {error}.")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use tokio::net::TcpListener;

    use super::*;
    use crate::{
        devices::Rights,
        remote::{
            address::Address,
            key::DeviceKey,
            known::Device,
            tls::{Door, Purpose},
        },
    };

    /// Another device with a host that only does what a test wants.
    struct Far {
        listener: TcpListener,
        key: DeviceKey,
        laptop: Way,
        _folder: tempfile::TempDir,
    }

    /// How long the client waits for signs of life.
    const MOMENT: Duration = Duration::from_millis(100);

    impl Far {
        async fn new() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let base = tempfile::tempdir().unwrap();
            let [server, laptop] = ["server", "laptop"].map(|name| base.path().join(name));
            let load = |folder| {
                std::fs::create_dir(folder).unwrap();
                DeviceKey::load(folder).unwrap()
            };
            let (key, _) = (load(&server), load(&laptop));
            let device = Device {
                name: "server".into(),
                key: key.public(),
                rights: Rights::Full,
                addresses: vec![Address::new("127.0.0.1", port)],
                last_seen: None,
            };
            let device = Known::new(&laptop).add(device).unwrap().id();
            Self {
                listener,
                key,
                laptop: Way {
                    folder: laptop,
                    device,
                },
                _folder: base,
            }
        }

        fn client(&self) -> (Client, UnboundedReceiver<Event>) {
            self.client_with(MOMENT)
        }

        fn client_with(&self, silence: Duration) -> (Client, UnboundedReceiver<Event>) {
            Client::start(self.options(silence))
        }

        fn options(&self, silence: Duration) -> Options {
            Options {
                to: Target::There(self.laptop.clone()),
                name: "a test".into(),
                version: "1".into(),
                patience: Patience {
                    silence,
                    answer: MOMENT,
                },
            }
        }

        async fn accept(&self) -> Line {
            loop {
                let (stream, _) = self.listener.accept().await.unwrap();
                let door = Door::new(&self.key, Purpose::Talk, |_| true).unwrap();
                // Others have waited for too long and are gone.
                if let Ok(visitor) = tls::accept(stream, |_| door).await {
                    let (read, write) = tokio::io::split(Stream::new(visitor.stream));
                    return Line(Lines::new(read, LONGEST_REQUEST), write);
                }
            }
        }
    }

    struct Line(Lines<ReadHalf<Stream>>, WriteHalf<Stream>);

    impl Line {
        async fn hear(&mut self) -> Value {
            let line = self.0.next().await.unwrap();
            serde_json::from_slice(line.expect("it's still open")).unwrap()
        }

        async fn say(&mut self, text: &str) {
            self.1.write_all(text.as_bytes()).await.unwrap();
            self.1.flush().await.unwrap();
        }

        /// Hears the next message, and says that everything is fine.
        async fn answer(&mut self) {
            let message = self.hear().await;
            if let Some(id) = message.get("id") {
                let answer = json!({ "jsonrpc": "2.0", "id": id, "result": {} });
                self.say(&format!("{answer}\n")).await;
            }
        }

        /// Answers the first message as this host.
        async fn say_hello(&mut self, instance: Uuid) {
            let id = &self.hear().await["id"];
            let identity = Identity {
                instance,
                version: "1".into(),
                process: 1,
            };
            let meta = extension::to_meta(&identity);
            let answer = json!({ "jsonrpc": "2.0", "id": id, "result": { "_meta": meta } });
            self.say(&format!("{answer}\n")).await;
        }

        /// Reads until the client closes the connection.
        async fn until_closed(&mut self) {
            let end = async { while self.0.next().await.is_ok_and(|line| line.is_some()) {} };
            timeout(Duration::from_secs(5), end).await.unwrap();
        }

        /// Answers the first message as a host that doesn't let this device in.
        async fn refuse(&mut self) {
            let id = &self.hear().await["id"];
            let error = json!({ "code": PERMISSION_DENIED, "message": "Go away." });
            let answer = json!({ "jsonrpc": "2.0", "id": id, "error": error });
            self.say(&format!("{answer}\n")).await;
        }

        async fn answer_until<T>(&mut self, done: impl Future<Output = T>) -> T {
            let mut done = std::pin::pin!(done);
            loop {
                tokio::select! {
                    done = &mut done => return done,
                    () = self.answer() => {}
                }
            }
        }
    }

    /// The first connection only takes a while to answer. The second one proves who it is, but then
    /// it says nothing.
    #[tokio::test]
    async fn a_connection_counts_until_another_one_works() {
        let far = Far::new().await;
        let (client, _events) = far.client();
        let mut first = far.accept().await;
        first.answer().await;
        let params = json!({ "channel": ROOT_RESOURCE_URI });
        let ask = || client.request::<Value>("listSessions", &params);
        let mut asked = Box::pin(ask());
        let mut second = tokio::select! {
            second = far.accept() => second,
            _ = &mut asked => unreachable!("nobody has answered"),
        };
        // It doesn't have to wait until the second one gives up.
        let answered = timeout(FIRST_HELLO / 2, first.answer_until(asked)).await;
        assert_eq!(answered.unwrap().unwrap(), json!({}));

        // The next time, nothing comes from the first one any more.
        let mut asked = Box::pin(ask());
        let mut third = tokio::select! {
            third = far.accept() => third,
            _ = &mut asked => unreachable!("nobody has answered"),
        };
        assert_eq!(third.answer_until(asked).await.unwrap(), json!({}));
        assert!(matches!(second.0.next().await, Ok(Some(_))), "its greeting");
        assert!(!matches!(second.0.next().await, Ok(Some(_))), "it's over");
    }

    /// A laptop sleeps on a flight, and its connection goes on after that. What the user calls 9:00 then
    /// is another one than before.
    #[tokio::test]
    async fn the_host_hears_when_the_user_has_travelled() {
        static HAS_LANDED: AtomicBool = AtomicBool::new(false);
        let far = Far::new().await;
        let (client, _events, mut driver) = Client::new(far.options(MOMENT));
        driver.own_zone = || match HAS_LANDED.load(Ordering::Relaxed) {
            false => Some("Europe/Berlin".into()),
            true => Some("America/New_York".into()),
        };
        tokio::spawn(driver.run(None));
        let mut line = far.accept().await;
        let hello = line.hear().await;
        let about: Introduction =
            extension::from_meta(hello["params"]["_meta"].as_object()).unwrap();
        assert_eq!(about.time_zone.as_deref(), Some("Europe/Berlin"));
        let answer = json!({ "jsonrpc": "2.0", "id": hello["id"], "result": {} });
        line.say(&format!("{answer}\n")).await;

        let mut said = Vec::new();
        for has_landed in [false, true, true] {
            HAS_LANDED.store(has_landed, Ordering::Relaxed);
            let sent = client.request::<Value>(extension::DISPATCH, json!({}));
            let mut sent = Box::pin(sent);
            loop {
                let message = tokio::select! {
                    message = line.hear() => message,
                    _ = &mut sent => break,
                };
                let method = message["method"].as_str().unwrap().to_owned();
                if let Some(id) = message.get("id") {
                    let answer = json!({ "jsonrpc": "2.0", "id": id, "result": {} });
                    line.say(&format!("{answer}\n")).await;
                }
                if method == ZONE_CHANGED {
                    said.push(message["params"]["timeZone"].as_str().unwrap().to_owned());
                } else if method == extension::DISPATCH {
                    said.push("a prompt".into());
                }
            }
        }
        let expected = ["a prompt", "America/New_York", "a prompt", "a prompt"];
        assert_eq!(said, expected);
    }

    /// Something goes wrong each time, right after the host has said hello. The two mustn't be busy
    /// with nothing else, and as soon as it works, the client has to go on.
    #[tokio::test]
    async fn a_connection_that_never_lasts_isnt_tried_all_the_time() {
        let far = Far::new().await;
        let (client, _events) = far.client();
        let ask = client.request::<Value>("listSessions", json!({}));
        let mut asked = Box::pin(ask);
        let start = Instant::now();
        let mut count = 0;
        while start.elapsed() < Duration::from_secs(2) {
            let mut line = tokio::select! {
                line = far.accept() => line,
                _ = &mut asked => unreachable!("nobody has answered"),
            };
            line.answer().await;
            count += 1;
        }
        assert!(count <= 8, "{count} times");
        let mut line = far.accept().await;
        let answered = timeout(Duration::from_secs(5), line.answer_until(asked));
        assert_eq!(answered.await.unwrap().unwrap(), json!({}));
    }

    /// The connection is still open, but nobody is there any more. Without a reason, a script would
    /// wait for ever.
    #[tokio::test]
    async fn everyone_learns_why_a_silent_device_isnt_there() {
        let far = Far::new().await;
        let (_client, mut events) = far.client();
        let mut line = far.accept().await;
        line.answer().await;
        assert!(matches!(events.recv().await, Some(Event::Connected { .. })));
        // Others only work for a moment, again and again.
        let breaking = async {
            loop {
                drop(far.accept().await);
            }
        };
        let reasons = async {
            assert!(matches!(events.recv().await, Some(Event::Lost { .. })));
            assert!(matches!(events.recv().await, Some(Event::NoHost(_))));
        };
        let heard = async {
            tokio::select! { () = reasons => {}, () = breaking => {} }
        };
        timeout(Duration::from_secs(20), heard).await.unwrap();
        let Far { listener, .. } = far;
        drop(listener);
        loop {
            let Some(Event::NoHost(problem)) = events.recv().await else {
                panic!("no reason");
            };
            if problem.starts_with("Can't reach server.") {
                break;
            }
        }

        // It has only slept.
        let is_back = async { matches!(events.recv().await, Some(Event::Connected { .. })) };
        assert!(line.answer_until(is_back).await);
    }

    /// A long message was stuck on its way. When it goes on, it can still take minutes until all of it
    /// is there. But the user should know at once that there's a connection.
    #[tokio::test]
    async fn half_a_message_shows_that_somebody_is_there() {
        let far = Far::new().await;
        let (_client, mut events) = far.client();
        let mut line = far.accept().await;
        line.answer().await;
        assert!(matches!(events.recv().await, Some(Event::Connected { .. })));
        let Far { listener, .. } = far;
        drop(listener);
        line.say("{ ").await;
        assert!(matches!(events.recv().await, Some(Event::Lost { .. })));
        let going_on = async {
            loop {
                line.say(" ").await;
                sleep(MOMENT / 2).await;
            }
        };
        let is_back =
            async { while !matches!(events.recv().await, Some(Event::Connected { .. })) {} };
        let heard = async {
            tokio::select! { () = is_back => {}, () = going_on => {} }
        };
        timeout(Duration::from_secs(10), heard).await.unwrap();
    }

    /// With the usual patience, everybody would wait here for longer than the test does.
    #[tokio::test]
    async fn a_new_network_is_used_at_once() {
        const LONG: Duration = Duration::from_secs(3_600);
        let at_once = Duration::from_secs(5);
        let far = Far::new().await;
        let (client, mut events) = far.client_with(LONG);
        let mut first = far.accept().await;
        first.answer().await;
        assert!(matches!(events.recv().await, Some(Event::Connected { .. })));

        // It still works, so it stays. Several reports of the same change are one.
        for _ in 0..5 {
            client.look_again();
        }
        let ask = client.request::<Value>("listSessions", json!({}));
        let answered = timeout(at_once, first.answer_until(ask)).await;
        assert_eq!(answered.unwrap().unwrap(), json!({}));

        // Nobody hears this one any more.
        client.look_again();
        let mut second = timeout(at_once, far.accept()).await.unwrap();
        let ask = client.request::<Value>("listSessions", json!({}));
        let answered = timeout(at_once, second.answer_until(ask)).await;
        assert_eq!(answered.unwrap().unwrap(), json!({}));
        drop(first);
    }

    /// Somebody has allowed something and puts the phone away. That still counts, but it mustn't happen
    /// when they take the phone out again hours later.
    #[tokio::test]
    async fn a_pause_waits_for_answers_and_then_ends_everything() {
        let far = Far::new().await;
        let (client, mut events) = far.client_with(Duration::from_secs(3_600));
        let mut first = far.accept().await;
        first.answer().await;
        assert!(matches!(events.recv().await, Some(Event::Connected { .. })));

        let ask = |client: &Client| {
            let client = client.clone();
            tokio::spawn(async move { client.request::<Value>("listSessions", json!({})).await })
        };
        let asked = ask(&client);
        let request = first.hear().await;
        client.pause(true);
        // Meanwhile, it answers whether it's still there.
        let a_while = timeout(MOMENT * 3, first.answer_until(pending::<()>()));
        assert!(a_while.await.is_err() && !asked.is_finished());
        let answer = json!({ "jsonrpc": "2.0", "id": request["id"], "result": {} });
        first.say(&format!("{answer}\n")).await;
        assert_eq!(asked.await.unwrap().unwrap(), json!({}));
        first.until_closed().await;
        assert!(matches!(events.recv().await, Some(Event::Lost { .. })));

        // This waits, and nobody looks for the host.
        let asked = ask(&client);
        assert!(timeout(MOMENT * 5, far.accept()).await.is_err());
        client.pause(false);
        let mut second = far.accept().await;
        second.answer().await;
        assert!(matches!(events.recv().await, Some(Event::Connected { .. })));
        second.answer_until(asked).await.unwrap().unwrap();

        // Without a connection, nothing is worth a search.
        let asked = ask(&client);
        second.hear().await;
        drop(second);
        let mut third = far.accept().await;
        client.pause(true);
        third.until_closed().await;
        assert!(timeout(MOMENT * 5, far.accept()).await.is_err());
        client.pause(false);
        let mut fourth = far.accept().await;
        fourth.answer_until(asked).await.unwrap().unwrap();
    }

    /// The host has said no, so the client only asks again after longer and longer pauses.
    #[tokio::test]
    async fn a_new_network_ends_a_pause() {
        let far = Far::new().await;
        let (client, _events) = far.client();
        for _ in 0..3 {
            far.accept().await.refuse().await;
        }
        sleep(MOMENT).await;
        let start = Instant::now();
        client.look_again();
        far.accept().await;
        // The next pause would have been four seconds long.
        let time = start.elapsed();
        assert!(time < Duration::from_secs(2), "{time:?}");
    }

    /// The answer got lost, and another host has started. By now, somebody else may have taken back
    /// what the user has allowed.
    #[tokio::test]
    async fn nobody_gets_more_rights_from_a_host_that_wasnt_asked() {
        let far = Far::new().await;
        let (client, mut events) = far.client();
        let mut line = far.accept().await;
        line.say_hello(Uuid::now_v7()).await;
        let trust = |trusted| {
            let params = json!({ "folder": "/work", "trusted": trusted });
            let client = client.clone();
            async move {
                client
                    .request::<Value>(extension::TRUST_FOLDER, params)
                    .await
            }
        };
        let (more, less) = (tokio::spawn(trust(true)), tokio::spawn(trust(false)));
        for _ in 0..2 {
            while line.hear().await["method"] != extension::TRUST_FOLDER {}
        }
        drop(line);
        let mut line = far.accept().await;
        line.say_hello(Uuid::now_v7()).await;
        assert!(matches!(more.await.unwrap(), Err(Failure::Unclear)));
        assert_eq!(line.answer_until(less).await.unwrap().unwrap(), json!({}));
        let restarts = std::iter::from_fn(|| events.try_recv().ok());
        let restarts = restarts.filter(|it| {
            matches!(
                it,
                Event::Connected {
                    restarted: true,
                    ..
                }
            )
        });
        assert_eq!(restarts.count(), 1);
    }

    /// Hours later, nobody expects it any more.
    #[tokio::test]
    async fn what_only_counts_now_never_waits_for_a_connection() {
        let far = Far::new().await;
        let (client, mut events) = far.client_with(Duration::from_secs(3_600));
        let ask_now = || {
            let client = client.clone();
            tokio::spawn(async move { client.request_now::<Value>("now", json!({})).await })
        };
        let end_of = async |asked: JoinHandle<Result<Value, Failure>>| {
            let known = timeout(Duration::from_secs(20), asked).await;
            known.expect("nobody hears of it").unwrap().unwrap_err()
        };
        assert!(matches!(end_of(ask_now()).await, Failure::Away));

        let host = Uuid::now_v7();
        let mut first = far.accept().await;
        first.say_hello(host).await;
        while !matches!(events.recv().await, Some(Event::Connected { .. })) {}
        let hears = async |line: &mut Line| loop {
            let message = line.hear().await;
            let method = message["method"].as_str().unwrap_or_default();
            if ["now", "later"].contains(&method) {
                return method.to_owned();
            }
        };
        let now = ask_now();
        assert_eq!(hears(&mut first).await, "now");
        let asking = client.clone();
        let later = async move { asking.request::<Value>("later", json!({})).await };
        let later = tokio::spawn(later);
        assert_eq!(hears(&mut first).await, "later");
        // The network is another one now, and nobody knows yet that this connection is dead.
        client.look_again();
        let mut second = far.accept().await;
        second.say_hello(host).await;
        assert!(matches!(end_of(now).await, Failure::Lost));
        assert_eq!(hears(&mut second).await, "later");

        let now = ask_now();
        assert_eq!(hears(&mut second).await, "now");
        drop(second);
        assert!(matches!(end_of(now).await, Failure::Lost));
        assert!(matches!(end_of(ask_now()).await, Failure::Away));
        let mut third = far.accept().await;
        third.say_hello(host).await;
        assert_eq!(hears(&mut third).await, "later");
        assert!(!later.is_finished(), "nobody has answered");
    }

    /// A host that has heard that it should end, but hasn't answered yet.
    async fn asked_to_end(
        far: &Far,
        silence: Duration,
    ) -> (Client, UnboundedReceiver<Event>, Line, JoinHandle<bool>) {
        let (client, events) = far.client_with(silence);
        let mut line = far.accept().await;
        line.say_hello(Uuid::nil()).await;
        let asking = client.clone();
        let stopping = tokio::spawn(async move {
            let stop = asking.request::<Value>(extension::STOP_HOST, json!({}));
            stop.await.is_ok()
        });
        while line.hear().await["method"] != extension::STOP_HOST {}
        (client, events, line, stopping)
    }

    /// If something arrives when the host has ended, Windows throws away what this program hasn't
    /// read yet, and that can be the last answer.
    #[tokio::test]
    async fn nothing_follows_the_wish_that_a_host_ends() {
        let far = Far::new().await;
        let (_client, _events, mut line, _stopping) = asked_to_end(&far, LONGEST_HELLO).await;
        let more = timeout(MOMENT, line.hear()).await;
        assert!(more.is_err(), "{more:?}");
    }

    /// It has closed the connection, and nobody answers any more. A firewall can hide the reason.
    #[tokio::test]
    async fn a_host_that_was_asked_to_end_and_is_gone_has_ended() {
        let far = Far::new().await;
        let (client, _events, mut line, stopping) = asked_to_end(&far, MOMENT).await;
        let ask = async move { client.request::<Value>("listSessions", json!({})).await };
        let other = tokio::spawn(ask);
        while line.hear().await["method"] != "listSessions" {}
        drop(line);
        let stopped = timeout(Duration::from_secs(20), stopping).await;
        assert!(stopped.expect("nobody answers").unwrap());
        assert!(!other.is_finished(), "the next host can still do this");
    }

    /// Nobody answers, so it may not even have heard it.
    #[tokio::test]
    async fn an_outage_doesnt_mean_that_a_host_has_ended() {
        let far = Far::new().await;
        let (_client, mut events, line, stopping) = asked_to_end(&far, MOMENT).await;
        while !matches!(events.recv().await, Some(Event::NoHost(_))) {}
        // Some time later, the system gives up on the connection as well.
        drop(line);
        sleep(LONGEST_SEARCH + MOMENT * 3).await;
        assert!(!stopping.is_finished());

        // It's still the same one, and only now it hears what somebody wants.
        let mut line = far.accept().await;
        line.say_hello(Uuid::nil()).await;
        while line.hear().await["method"] != extension::STOP_HOST {}
        assert!(!stopping.is_finished());
    }

    /// Somebody has killed the host, and the system isn't done with it yet.
    #[tokio::test]
    async fn the_next_host_gets_its_time_after_a_slow_end() {
        let folder = tempfile::tempdir().unwrap();
        let place = Place::new(folder.path()).unwrap();
        let mut listener = pipe::Listener::bind(&place.pipe).await.unwrap();
        let (_client, mut events) = Client::start(Options {
            to: Target::Here { place, host: None },
            name: "a test".into(),
            version: "1".into(),
            patience: Patience::HERE,
        });
        let dying = listener.accept().await.unwrap();
        sleep(LONGEST_CHANGE * 2).await;
        drop(dying);
        let (read, write) = tokio::io::split(listener.accept().await.unwrap());
        let mut next = Line(Lines::new(read, LONGEST_REQUEST), write);
        next.say_hello(Uuid::now_v7()).await;
        let first = events.recv().await;
        assert!(matches!(first, Some(Event::Connected { .. })), "{first:?}");
    }

    /// The host keeps the connection busy, but never says anything.
    #[tokio::test]
    async fn nobody_waits_for_a_host_without_a_reason() {
        let far = Far::new().await;
        let (client, _events) = far.client();
        let mut line = far.accept().await;
        line.hear().await;
        line.say("{ ").await;
        drop(client);
        let rest = timeout(Duration::from_secs(5), line.0.next()).await;
        assert!(!matches!(rest.unwrap(), Ok(Some(_))), "it's over");
    }

    #[test]
    fn an_outage_doesnt_look_like_a_slow_line() {
        let usual = Duration::from_secs(1);
        let wait = |times: &[u64]| {
            let times = times.iter().copied().map(Duration::from_millis);
            longest_answer(usual, &times.collect())
        };
        assert_eq!(wait(&[]), usual);
        assert_eq!(wait(&[3_000]), usual, "maybe that was an outage");
        assert_eq!(wait(&[5, 8, 7, 5, 6]), usual);
        assert_eq!(wait(&[5, 3_000, 7, 5, 6]), usual);
        assert_eq!(wait(&[4_000, 5, 3_000, 5, 6]), usual);
        assert_eq!(
            wait(&[4_000, 5, 3_000, 5, 6_000]),
            usual,
            "one after the other"
        );
        // Every answer takes this long.
        assert_eq!(wait(&[900, 700, 800]), Duration::from_millis(2_100));
        assert_eq!(wait(&[9_000; 5]), LONGEST_ANSWER);
        // One was lucky.
        assert_eq!(wait(&[900, 5, 800, 700, 900]), Duration::from_millis(2_100));
    }

    #[test]
    fn an_alarm_that_comes_too_late_means_that_the_computer_has_slept() {
        let now = Instant::now();
        assert!(!Alarm::at(now).is_late());
        let ago = now.checked_sub(NAP + Duration::from_secs(1)).unwrap();
        assert!(Alarm::at(ago).is_late());
        // Not every clock goes on while a computer sleeps, but the one on the wall does.
        let mut alarm = Alarm::at(now);
        alarm.clock -= NAP + Duration::from_secs(1);
        assert!(alarm.is_late());
    }
}
