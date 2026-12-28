//! What every client of a host needs.
//!
//! [`Client`] sends requests, and a stream of [`Event`]s says what happens. One task owns the
//! connection and handles everything in the order in which the host sent it. So the state from a
//! [`Mirror`](crate::mirror::Mirror) is always exact.
//!
//! If the connection breaks, the task gets it back by itself and starts a host if there's none.
//! Requests that have no answer yet are sent again. That's safe, because the host accepts
//! everything with an ID once.

use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsString,
    fs,
    future::pending,
    io,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use ahp_types::{
    actions::{ActionEnvelope, StateAction},
    commands::{
        Implementation, InitializeParams, ReconnectParams, SubscribeParams, SubscribeResult,
        SubscribeView,
    },
    common::{ROOT_RESOURCE_URI, Uri},
    errors::ahp_error_codes::{NOT_FOUND, SESSION_NOT_FOUND},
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
    process::Child,
    sync::{
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        oneshot,
    },
    task::spawn_blocking,
    time::{sleep, sleep_until, timeout},
};
use uuid::Uuid;

use crate::{
    extension::{self, Dispatched, Identity, Resume},
    extensions::ONLY_ONCE,
    pipe::{self, LONGEST_REQUEST, Lines, Stream},
    place::Place,
};

/// The versions of AHP that this client speaks.
const VERSIONS: [&str; 2] = ["1.1.0", "1.0.0"];

/// The exit code of a host that ended because another one is already using the folder.
pub const IN_USE: i32 = 3;

/// A host that can't start leaves the reason here, inside the folder for logs.
pub const START_PROBLEM: &str = "start-problem.txt";

/// A host starts within a second, but a virus scanner can take much longer with a new program.
const LONGEST_START: Duration = Duration::from_secs(60);

/// A host that doesn't answer the first message for this long is as good as gone. The same goes
/// for one that doesn't take a message.
const LONGEST_HELLO: Duration = Duration::from_secs(60);

/// How long it's worth trying again if nobody knows what's wrong.
const LONGEST_TROUBLE: Duration = Duration::from_secs(5);

/// The same for a host that takes the connection and then drops it, because that one is about to
/// end, and on a busy computer the next one needs some time.
const LONGEST_CHANGE: Duration = Duration::from_secs(30);

/// If another host is using the folder, it lets clients in within this time. If not, it's about to
/// end, or somebody has killed it.
const LONGEST_ENTRY: Duration = Duration::from_secs(2);

/// How long to wait before asking again for a channel that the host couldn't show. It doubles each
/// time.
const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// Snapshots of long chats can be huge.
const LONGEST_MESSAGE: usize = 2 * 1024 * 1024 * 1024 - 2;

#[derive(Clone, Debug)]
pub struct Options {
    pub place: Place,
    /// The name and version of the client, for information only.
    pub name: String,
    pub version: String,
    /// How to start a host if there's none. `None` waits until someone else does.
    pub host: Option<HostProgram>,
    /// After this long without a word from the host, the client asks whether it's still there. If
    /// there's no answer after twice that time, it connects again.
    pub longest_silence: Duration,
}

/// Good for a host on the same computer, which may be very busy.
pub const LONGEST_SILENCE: Duration = Duration::from_secs(15);

#[derive(Clone, Debug)]
pub struct HostProgram {
    pub path: PathBuf,
    pub arguments: Vec<OsString>,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// Connected, for the first time or again. If the host was `restarted`, a reply that it was
    /// just writing is gone, and the states that follow say what's left.
    Connected {
        host: Identity,
        restarted: bool,
    },
    /// The connection is gone. The client gets it back by itself.
    Lost,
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
}

enum Order {
    Request {
        method: String,
        params: Value,
        answer: Answer,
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
        let (orders, queue) = unbounded_channel();
        let (events, received) = unbounded_channel();
        let mut driver = Driver {
            options,
            id: Uuid::now_v7().to_string(),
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
            last_word: Instant::now(),
            asked: None,
        };
        let connection = driver.connect().await?;
        tokio::spawn(driver.run(connection));
        Ok((Client { orders }, received))
    }

    /// Sends a request until it has an answer, also across lost connections and restarts of the
    /// host. So it has to be one that can be repeated. Those that must happen [only
    /// once](ONLY_ONCE) fail with [`Failure::Unclear`] when the host was restarted.
    pub async fn request<R: DeserializeOwned>(
        &self,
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
    id: String,
    queue: UnboundedReceiver<Order>,
    events: UnboundedSender<Event>,
    host: Option<Identity>,
    /// The number of the last action we've seen, for reconnecting.
    seen: u64,
    channels: BTreeMap<Uri, Channel>,
    /// The ones that the host didn't show after a reconnect. Maybe they don't exist any more.
    missing: BTreeMap<Uri, Missing>,
    last_request: u64,
    /// Requests without an answer, in the order in which they were sent.
    open: BTreeMap<u64, Open>,
    last_dispatch: i64,
    /// When the host has said something.
    last_word: Instant,
    /// When we've asked whether it's still there, if there's no answer yet.
    asked: Option<Instant>,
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
}

struct Connection {
    lines: Lines<ReadHalf<Stream>>,
    write: WriteHalf<Stream>,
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
    async fn run(mut self, mut connection: Connection) {
        loop {
            if !self.serve(&mut connection).await {
                return;
            }
            tracing::debug!("the connection is lost");
            self.tell(Event::Lost);
            let mut told = None;
            connection = loop {
                match self.connect().await {
                    Ok(connection) => break connection,
                    Err(problem) => {
                        // Once is enough.
                        if told.as_ref() != Some(&problem) {
                            self.tell(Event::NoHost(problem.clone()));
                            told = Some(problem);
                        }
                        sleep(Duration::from_secs(1)).await;
                    }
                }
                if self.queue.is_closed() {
                    return;
                }
            };
        }
    }

    fn tell(&self, event: Event) {
        let _ = self.events.send(event);
    }

    /// Returns false when nobody needs the client any more, and true when the connection is lost.
    async fn serve(&mut self, connection: &mut Connection) -> bool {
        self.last_word = Instant::now();
        self.asked = None;
        loop {
            let silence = self.options.longest_silence;
            let too_quiet = match self.asked {
                None => self.last_word + silence,
                Some(asked) => asked + silence * 2,
            };
            let next = self.missing.values().filter_map(|it| it.next).min();
            let look_again = async {
                match next {
                    Some(next) => sleep_until(next.into()).await,
                    None => pending().await,
                }
            };
            tokio::select! {
                // What has already arrived shows that the host is still there.
                biased;
                order = self.queue.recv() => {
                    let Some(order) = order else {
                        let _ = connection.write.shutdown().await;
                        return false;
                    };
                    if !self.obey(connection, order).await {
                        return true;
                    }
                }
                () = look_again => {
                    if !self.ask_for_missing(connection).await {
                        return true;
                    }
                }
                line = connection.lines.next() => match line {
                    Ok(Some(line)) => {
                        self.last_word = Instant::now();
                        self.asked = None;
                        if let Err(error) = self.hear(line) {
                            tracing::warn!("ignored a message of the host: {error}");
                        }
                    }
                    Ok(None) => return true,
                    Err(error) => {
                        tracing::warn!("the connection to the host broke: {error}");
                        return true;
                    }
                },
                () = sleep_until(too_quiet.into()) => {
                    if self.asked.is_some() {
                        tracing::warn!("the host doesn't answer any more");
                        return true;
                    }
                    self.asked = Some(Instant::now());
                    if !self.ask(connection, Open::ping()).await {
                        return true;
                    }
                }
            }
        }
    }

    /// Returns false if the connection is broken.
    async fn obey(&mut self, connection: &mut Connection, order: Order) -> bool {
        let open = match order {
            Order::Request {
                method,
                mut params,
                answer,
            } => {
                if method == extension::DISPATCH {
                    self.last_dispatch += 1;
                    params["clientSeq"] = self.last_dispatch.into();
                }
                Open {
                    method,
                    params,
                    answer: Some(answer),
                    subscribes: None,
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
                let message = json!({
                    "jsonrpc": "2.0",
                    "method": "unsubscribe",
                    "params": { "channel": channel },
                });
                return send(connection, message.to_string()).await;
            }
        };
        self.ask(connection, open).await
    }

    /// Returns false if the connection is broken.
    async fn ask(&mut self, connection: &mut Connection, open: Open) -> bool {
        self.last_request += 1;
        tracing::debug!(request = self.last_request, open.method, "asking");
        let message = open.message(self.last_request);
        if message.len() > LONGEST_REQUEST {
            if let Some(answer) = open.answer {
                let _ = answer.send(Err(Failure::TooLarge));
            }
            return true;
        }
        self.open.insert(self.last_request, open);
        send(connection, message).await
    }

    async fn ask_for_missing(&mut self, connection: &mut Connection) -> bool {
        let mut due = Vec::new();
        for (channel, missing) in &mut self.missing {
            if missing.next.is_some_and(|next| next <= Instant::now()) {
                missing.next = None;
                due.push(Open::subscribe(channel.clone(), missing.turns, None));
            }
        }
        for open in due {
            if !self.ask(connection, open).await {
                return false;
            }
        }
        true
    }

    fn hear(&mut self, line: &[u8]) -> Result<(), serde_json::Error> {
        let message: Message = serde_json::from_slice(line)?;
        let params = message.params.map_or("null", RawValue::get);
        match message.method.as_deref() {
            None => return self.hear_answer(message),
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
        if let Some(channel) = self.channels.get_mut(&snapshot.resource) {
            channel.from = from;
        }
        self.tell(Event::State(snapshot));
    }

    fn hear_answer(&mut self, message: Message<'_>) -> Result<(), serde_json::Error> {
        let Some(open) = message.id.and_then(|id| self.open.remove(&id)) else {
            return Ok(());
        };
        tracing::debug!(request = message.id, "answered");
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
        if matches!(error.code, NOT_FOUND | SESSION_NOT_FOUND) {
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
    async fn connect(&mut self) -> Result<Connection, String> {
        let start = Instant::now();
        loop {
            let (problem, patience) = match self.try_connect().await {
                Ok(connection) => return Ok(connection),
                Err(Problem::Dropped(problem)) => (problem, LONGEST_CHANGE),
                Err(Problem::Unclear(problem)) => (problem, LONGEST_TROUBLE),
                Err(Problem::Clear(problem)) => return Err(problem),
            };
            if start.elapsed() > patience {
                return Err(problem);
            }
            sleep(Duration::from_millis(10)).await;
        }
    }

    async fn try_connect(&mut self) -> Result<Connection, Problem> {
        tracing::debug!("connecting");
        let (stream, started) = reach(&self.options).await?;
        tracing::debug!("waiting for the first word of the host");
        let (read, write) = tokio::io::split(stream);
        let mut connection = Connection {
            lines: Lines::new(read, LONGEST_MESSAGE),
            write,
        };
        let hello = timeout(LONGEST_HELLO, self.greet(&mut connection));
        let silent = |_| Problem::Clear("The host doesn't answer.".into());
        hello.await.map_err(silent)??;
        let host = self.host.as_ref().map(|host| host.process);
        if let Some(mut started) = started
            && started.id() != host
        {
            // Another client was faster, so nobody needs this one. It would only wait for its
            // chance.
            let _ = started.start_kill();
        }
        self.open.retain(|_, open| !open.is_ping());
        for (id, open) in &self.open {
            if !send(&mut connection, open.message(*id)).await {
                break;
            }
        }
        Ok(connection)
    }

    async fn greet(&mut self, connection: &mut Connection) -> Result<(), Problem> {
        let (method, params) = self.greeting();
        let message = json!({ "jsonrpc": "2.0", "id": 0, "method": method, "params": params });
        let is_sent = send(connection, message.to_string()).await;
        let line = match connection.lines.next().await {
            Ok(Some(line)) if is_sent => line,
            Ok(_) => return Err(Problem::Dropped("The host closed the connection.".into())),
            Err(error) => {
                let problem = format!("The connection to the host broke: {error}.");
                return Err(Problem::Dropped(problem));
            }
        };
        let strange =
            |error| Problem::Clear(format!("The host answered something strange: {error}."));
        let answer: Message = serde_json::from_slice(line).map_err(strange)?;
        if let Some(error) = answer.error {
            return Err(Problem::Clear(error.message));
        }
        let hello = answer.result.map_or("{}", RawValue::get);
        let hello: Hello = serde_json::from_str(hello).map_err(strange)?;
        self.welcome(hello);
        Ok(())
    }

    fn greeting(&self) -> (&str, Value) {
        let channel = ROOT_RESOURCE_URI.to_owned();
        let subscriptions: Vec<Uri> = self.channels.keys().cloned().collect();
        if self.host.is_none() {
            let params = InitializeParams {
                channel,
                meta: None,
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
                host: self.host.as_ref().map(|host| host.instance),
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
        let host: Identity = extension::from_meta(hello.meta.as_ref()).unwrap_or(Identity {
            instance: Uuid::nil(),
            version: String::new(),
            process: 0,
        });
        let before = self.host.replace(host.clone());
        let restarted = before.is_some_and(|before| before.instance != host.instance);
        tracing::debug!(host = host.process, restarted, "connected");
        self.tell(Event::Connected { host, restarted });
        if restarted {
            let is_unclear = |open: &Open| ONLY_ONCE.contains(&open.method.as_str());
            for (_, open) in self.open.extract_if(.., |_, open| is_unclear(open)) {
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
        }
    }

    fn ping() -> Self {
        Self {
            method: "ping".into(),
            params: json!({ "channel": ROOT_RESOURCE_URI }),
            answer: None,
            subscribes: None,
        }
    }

    fn is_ping(&self) -> bool {
        self.answer.is_none() && self.subscribes.is_none()
    }

    fn message(&self, id: u64) -> String {
        let (method, params) = (&self.method, &self.params);
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
    }
}

/// Returns false if the connection is broken. Whatever was sent then is still open and gets sent
/// again.
async fn send(connection: &mut Connection, mut line: String) -> bool {
    line.push('\n');
    let send = async {
        connection.write.write_all(line.as_bytes()).await?;
        connection.write.flush().await
    };
    matches!(timeout(LONGEST_HELLO, send).await, Ok(Ok(())))
}

/// Why there's no connection, for the user.
enum Problem {
    /// The host has taken the connection, but not kept it.
    Dropped(String),
    /// It may work in a moment.
    Unclear(String),
    /// Trying again doesn't help.
    Clear(String),
}

/// Connects to the host, and starts one if necessary. Then its process is returned as well, unless
/// it has already ended.
async fn reach(options: &Options) -> Result<(Stream, Option<Child>), Problem> {
    let pipe = &options.place.pipe;
    let start = Instant::now();
    let mut pause = Duration::from_millis(1);
    let mut starting: Option<Child> = None;
    // Since when the folder belongs to a host that somebody else has started.
    let mut taken: Option<Instant> = None;
    loop {
        match pipe::connect(pipe).await {
            Ok(stream) => return Ok((stream, starting)),
            Err(error) if is_nobody_there(&error) => {}
            Err(error) => {
                let problem = format!("Can't connect to the Kedge host: {error}.");
                return Err(Problem::Unclear(problem));
            }
        }
        match (&mut starting, &options.host) {
            (_, None) => return Err(Problem::Clear("No Kedge host is running.".into())),
            (None, Some(program)) if taken.is_none_or(|since| since.elapsed() > LONGEST_ENTRY) => {
                options.place.check().map_err(Problem::Clear)?;
                let (program, place) = (program.clone(), options.place.clone());
                let path = program.path.clone();
                // A virus scanner may want to look at it first.
                let started = spawn_blocking(move || start_host(&program, &place)).await;
                let started = started.unwrap_or_else(|error| Err(io::Error::other(error)));
                starting = Some(started.map_err(|error| {
                    let path = path.display();
                    Problem::Clear(format!("Can't start the Kedge host, {path}: {error}."))
                })?);
            }
            (Some(host), _) => match host.try_wait() {
                Ok(Some(status)) if status.code() == Some(IN_USE) => {
                    // Another client was faster. Its host will answer soon.
                    starting = None;
                    taken = Some(Instant::now());
                }
                Ok(Some(status)) => {
                    let reason = options.place.logs().join(START_PROBLEM);
                    let problem =
                        |reason: &str| format!("The Kedge host didn't start: {}", reason.trim());
                    return Err(match fs::read_to_string(reason) {
                        Ok(reason) => Problem::Clear(problem(&reason)),
                        // It didn't get as far as saying why. Maybe it was killed.
                        Err(_) => Problem::Unclear(problem(&status.to_string())),
                    });
                }
                _ => {}
            },
            _ => {}
        }
        if start.elapsed() > LONGEST_START {
            let problem = "The Kedge host was started, but it doesn't answer.";
            return Err(Problem::Clear(problem.into()));
        }
        sleep(pause).await;
        pause = (pause * 2).min(Duration::from_millis(20));
    }
}

fn is_nobody_there(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

/// Starts a host that outlives this program. It opens no window, and it keeps nothing of this
/// program open: a script that reads our output would otherwise wait until the host ends.
fn start_host(program: &HostProgram, place: &Place) -> io::Result<Child> {
    let _ = fs::remove_file(place.logs().join(START_PROBLEM));
    let command = || {
        let mut command = Command::new(&program.path);
        command
            .args(&program.arguments)
            .env("KEDGE_FOLDER", &place.folder)
            .env("KEDGE_PIPE", &place.pipe)
            .current_dir(&place.folder)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    };

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let start = |flags| {
            let mut command = command();
            command.creation_flags(flags).inherit_handles(false);
            tokio::process::Command::from(command).spawn()
        };
        // Some terminals end everything in their job when they close. Not all of them let go.
        start(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| start(CREATE_NO_WINDOW))
    }
    #[cfg(unix)]
    {
        // The host leaves our terminal by itself. It couldn't if it had its own group already.
        // Tokio notices when it ends, so that nothing of it stays behind.
        tokio::process::Command::from(command()).spawn()
    }
}
