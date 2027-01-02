//! One client: what it says, and who does it.
//!
//! Nothing in here waits for a session, a disk or a model. Whoever has the answer sends it. Only
//! the first message is different, because nothing else can go on before it's answered.
//!
//! A device that may only watch gets what's in [`FOR_VIEWERS`] and in [`is_for_viewers`], and
//! nothing else. So whatever somebody adds needs full control, unless it's put in there.
//!
//! If a device changes something and that doesn't happen right here, it has to say with which right:
//! what a session does goes through [`Client::give`], and everything else looks at
//! [`Devices::check`](crate::devices::Devices::check) when it begins.

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    future::pending,
    io,
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Duration,
};

use ahp_types::{
    actions::{ActionOrigin, StateAction},
    commands::{
        AutomationCapabilities, AutomationCreateCapability, AutomationScheduleCapabilities,
        CreateSessionParams, DispatchActionParams, DisposeSessionParams, FetchAutomationRunsResult,
        FetchTurnsParams, HostEnvironment, Implementation, InitializeResult,
        ListAutomationTriggerDefinitionsResult, ListSessionsParams, ResourceListParams,
        ResourceReadParams, ResourceResolveParams, RunAutomationParams, SubscribeView,
        UnsubscribeParams,
    },
    common::Uri,
    errors::{ahp_error_codes as ahp, json_rpc_error_codes as code},
    state::Snapshot,
    version::{SUPPORTED_PROTOCOL_VERSIONS, negotiate_protocol_version},
};
use futures_util::{
    SinkExt, StreamExt,
    stream::{self, SplitSink, SplitStream},
};
use sepulkit_core::{
    agent::Stopped,
    id::{ExecutionId, GrantId, PromptId, SessionId},
};
use sepulkit_link::{
    ask::{ASK, Ask},
    automations::{CHANGE_AUTOMATION, ChangeAutomation},
    changes::{UNDO, Undo},
    choices::{CHOOSE, Choose},
    devices::{self, ChangeDevice, RemoveDevice, Rights, StartPairing, StopPairing},
    extension::{
        self, AddFile, AllowAll, AskBuildServers, BuildServer, BuildServers, DeleteSession,
        Dispatched, FindCalls, FindFiles, FindPrompts, FindText, FoundFiles, FoundText, GiveWork,
        GoesAlong, ImportSessions, Introduction, MoveSession, NewSession, ReadBackground,
        ReadImage, Resume, StartSignIn, StopBackground, StopHost, TrustFolder, UseModel, Welcome,
        ZoneChanged,
    },
    files::STYLE,
    frugal::Frugal,
    pipe::{self, LONGEST_REQUEST, Lines, Moment, Stream, Traffic},
    remote::key::DeviceId,
    sources::{
        ADD_SOURCE, AddSource, FIND_MODELS, FindModels, NameSource, REMOVE_SOURCE, TRY_SOURCE,
    },
    versions::{self, ChangeVersion, DecideChange, UpdateSepulkit, WindowWorks},
    web::{OPEN_PAGE, OpenPage, SEARCH_WEB, SearchWeb},
    when,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use tokio::{
    io::{AsyncWriteExt, BufWriter, ReadHalf, WriteHalf},
    net::TcpStream,
    runtime::Handle,
    sync::{OwnedSemaphorePermit, oneshot},
    task::block_in_place,
    time::{Instant, sleep, timeout, timeout_at},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{self, Message},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    ask, automations, branches, catalogue,
    content::{self, Content},
    devices::{Asker, Share, Visit},
    extensions, files,
    history::Limit,
    host::Host,
    hub::{ConnectionId, Outbox, Outgoing, Place, Reply, outbox, tell_end},
    models::PROVIDER,
    names::{self, Channel},
    network,
    once::Key,
    rpc::{self, Fault, Frame, Incoming, RequestId},
    said::Before,
    session::{
        Answer, Job, Part, Subscriber,
        chain::{Giver, Wish},
        undo::undo,
    },
    take_back::take_back,
    updates, web,
};

/// What a device can ask that may only watch.
const FOR_VIEWERS: [&str; 14] = [
    "fetchAutomationRuns",
    "fetchTurns",
    "initialize",
    "listAutomationTriggerDefinitions",
    "listSessions",
    "ping",
    "reconnect",
    "resourceRead",
    "subscribe",
    extension::FIND_CALLS,
    extension::FIND_PROMPTS,
    extension::FIND_TEXT,
    extension::READ_BACKGROUND,
    extension::READ_IMAGE,
];

/// The same for the channels it can follow. Panels of extensions aren't among them, because to show
/// one, the host has to run its code.
fn is_for_viewers(channel: &Channel) -> bool {
    matches!(
        channel,
        Channel::Root
            | Channel::Host
            | Channel::Attention
            | Channel::Session(_)
            | Channel::Chat(_)
            | Channel::Branch(..)
            | Channel::Extensions
            | Channel::Automations
            | Channel::Run(_)
    )
}

/// A client on this computer that takes nothing for this long is stuck.
const LONGEST_WRITE: Duration = Duration::from_secs(30);

/// Another device from which nothing arrives and that takes nothing for this long is gone. Sepulkit's
/// clients say much more often that they're still there.
const LONGEST_SILENCE: Duration = Duration::from_secs(90);

/// The same for one that sleeps most of the time and has said so. It still has to look after its
/// connection much more often than this, because networks forget those that are silent.
const LONGEST_REST: Duration = Duration::from_secs(60 * 60);

/// How often a device hears that more of its long message has arrived.
const RECEIPT: Duration = Duration::from_millis(500);

/// How long the last messages may take when the connection ends.
pub const LONGEST_GOODBYE: Duration = Duration::from_secs(2);

/// How long the client may take after that to close the connection, too. If it doesn't, nobody is
/// there any more, for example because its computer sleeps.
const LONGEST_CLOSING: Duration = Duration::from_secs(1);

/// How long a client that comes back waits for a session that can't be opened at the moment.
/// Without it, most clients think that the session is gone. Sepulkit's own ones ask once more.
const LONGEST_OPENING: Duration = Duration::from_secs(30);
const LONGEST_OPENING_FOR_SEPULKIT: Duration = Duration::from_secs(3);

/// In bytes. Reading a larger message takes some time, and other clients shouldn't notice.
const LARGE_MESSAGE: usize = 1024 * 1024;

/// In bytes. A device that may only watch has nothing long to say, and it shouldn't be able to fill
/// up the memory.
const LONGEST_OF_VIEWER: usize = 1024 * 1024;

// One message can name any number of channels, and each of them makes work. So another device can't
// have everything at once.

/// So many channels can a connection of another device follow.
const MOST_CHANNELS: usize = 500;

/// So many of them are opened at the same time. In between, others get their turn.
const MOST_OPENING: usize = 32;

/// So many chats can be in one answer. Each can have more than a megabyte. Sepulkit's clients ask for
/// the others one by one.
const MOST_CHATS_AT_ONCE: usize = 64;

/// Who's on the other side.
pub enum Who {
    /// A program of the user on this computer.
    Here,
    Device(Visit),
}

impl Who {
    pub fn rights(&self) -> Rights {
        match self {
            Self::Here => Rights::Full,
            Self::Device(visit) => visit.rights,
        }
    }

    fn device(&self) -> Option<DeviceId> {
        match self {
            Self::Here => None,
            Self::Device(visit) => Some(visit.device()),
        }
    }

    fn asker(&self) -> Asker {
        match self {
            Self::Here => Asker::default(),
            Self::Device(visit) => visit.asker(),
        }
    }

    fn grant(&self) -> Option<GrantId> {
        match self {
            Self::Here => None,
            Self::Device(visit) => Some(visit.grant),
        }
    }

    /// The same with what fires when that ends. For things that can take a while.
    fn device_that_acts(&self) -> Option<(GrantId, CancellationToken)> {
        match self {
            Self::Here => None,
            Self::Device(visit) => Some((visit.grant, visit.revoked.clone())),
        }
    }

    /// Waits until this one has fewer requests under way than it may have. Whatever has to wait for
    /// a session needs one, also if it isn't a request. Otherwise, a device could fill up the
    /// memory. The error means that it's locked out by now.
    async fn permit(&self) -> Result<Option<OwnedSemaphorePermit>, ()> {
        let Self::Device(visit) = self else {
            return Ok(None);
        };
        tokio::select! {
            biased;
            () = visit.end.cancelled() => Err(()),
            permit = visit.share.requests.clone().acquire_owned() => {
                permit.map(Some).map_err(drop)
            }
        }
    }

    fn share(&self) -> Option<&Share> {
        match self {
            Self::Here => None,
            Self::Device(visit) => Some(&visit.share),
        }
    }
}

pub type WebSocket = WebSocketStream<Frugal<TcpStream>>;

pub enum Source {
    Pipe(Lines<ReadHalf<Stream>>),
    /// Also when something has arrived. With another device, the connection can end without a word.
    Network(Lines<ReadHalf<Stream>>, Moment),
    Web(SplitStream<WebSocket>),
}

pub enum Target {
    /// Also when something has moved.
    Pipe(BufWriter<WriteHalf<Stream>>, Traffic),
    Network(BufWriter<WriteHalf<Stream>>, Traffic),
    Web(SplitSink<WebSocket, Message>),
}

pub fn over_pipe(stream: Stream) -> (Source, Target) {
    let (lines, traffic, write) = split(stream, LONGEST_REQUEST);
    (Source::Pipe(lines), Target::Pipe(write, traffic))
}

pub fn over_network(stream: Stream, rights: Rights) -> (Source, Target) {
    let (lines, traffic, write) = split(stream, longest_from(rights));
    let source = Source::Network(lines, traffic.arrivals.clone());
    (source, Target::Network(write, traffic))
}

fn longest_from(rights: Rights) -> usize {
    match rights {
        Rights::Full => LONGEST_REQUEST,
        Rights::ViewOnly => LONGEST_OF_VIEWER,
    }
}

type Parts = (
    Lines<ReadHalf<Stream>>,
    Traffic,
    BufWriter<WriteHalf<Stream>>,
);

fn split(stream: Stream, longest: usize) -> Parts {
    let traffic = stream.traffic();
    let (read, write) = tokio::io::split(stream);
    let write = BufWriter::with_capacity(64 * 1024, write);
    (Lines::new(read, longest), traffic, write)
}

pub fn over_websocket(stream: WebSocket) -> (Source, Target) {
    let (write, read) = stream.split();
    (Source::Web(read), Target::Web(write))
}

impl Source {
    /// The error is `InvalidData` if a message is too long. `tell` is called every now and then
    /// while a long one arrives from another device. That one may be silent for up to `silence`.
    async fn next(
        &mut self,
        silence: Duration,
        tell: impl Fn(),
    ) -> io::Result<Option<Cow<'_, [u8]>>> {
        match self {
            Self::Pipe(lines) => Ok(lines.next().await?.map(Cow::Borrowed)),
            Self::Network(lines, arrivals) => {
                wait_for_message(lines, arrivals, silence, tell).await?;
                Ok(lines.next().await?.map(Cow::Borrowed))
            }
            Self::Web(messages) => loop {
                match messages.next().await {
                    Some(Ok(Message::Text(text))) => {
                        return Ok(Some(Cow::Owned(text.as_bytes().to_vec())));
                    }
                    Some(Ok(Message::Close(_))) | None => return Ok(None),
                    // The library answers pings by itself.
                    Some(Ok(_)) => {}
                    Some(Err(tungstenite::Error::Capacity(error))) => {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, error));
                    }
                    Some(Err(error)) => return Err(io::Error::other(error)),
                }
            },
        }
    }

    /// Ignores what the client still says, until it has closed the connection, too.
    ///
    /// If something arrives after this side is gone, the client hears that the connection is broken.
    /// Then Windows throws away over there what the client hasn't read yet, and that may be the last
    /// answer. Pipes keep it.
    async fn skip_rest(&mut self) {
        match self {
            Self::Pipe(_) => {}
            Self::Network(lines, _) => lines.skip_rest().await,
            Self::Web(messages) => while let Some(Ok(_)) = messages.next().await {},
        }
    }
}

/// It's an error if nothing at all arrives for too long.
async fn wait_for_message(
    lines: &mut Lines<ReadHalf<Stream>>,
    arrivals: &Moment,
    silence: Duration,
    tell: impl Fn(),
) -> io::Result<()> {
    let mut told = Instant::now().into_std();
    loop {
        tokio::select! {
            biased;
            there = lines.is_there() => return there.map(drop),
            () = sleep(RECEIPT) => {}
        }
        let last = arrivals.last();
        if last > told {
            told = last;
            tell();
        } else if last.elapsed() > silence {
            return Err(io::ErrorKind::TimedOut.into());
        }
    }
}

impl Target {
    /// `more` says that the next message follows at once. This can take long, but it's an error if
    /// nothing moves at all.
    async fn send(&mut self, frame: Frame, more: bool) -> io::Result<()> {
        match self {
            Self::Pipe(pipe, traffic) => {
                let last = || traffic.departures.last();
                send_line(pipe, &frame, more, last, LONGEST_WRITE).await
            }
            Self::Network(pipe, traffic) => {
                send_line(pipe, &frame, more, || traffic.last(), LONGEST_SILENCE).await
            }
            Self::Web(messages) => {
                let message = Message::text(&*frame);
                let send = async {
                    match more {
                        true => messages.feed(message).await,
                        false => messages.send(message).await,
                    }
                };
                timeout(LONGEST_WRITE, send)
                    .await?
                    .map_err(io::Error::other)
            }
        }
    }

    async fn close(&mut self) {
        let _ = match self {
            Self::Pipe(pipe, _) | Self::Network(pipe, _) => pipe.shutdown().await,
            Self::Web(messages) => messages.close().await.map_err(io::Error::other),
        };
    }
}

/// See [`pipe::while_moving`] for the last two.
async fn send_line(
    to: &mut BufWriter<WriteHalf<Stream>>,
    line: &str,
    more: bool,
    last: impl Fn() -> std::time::Instant,
    patience: Duration,
) -> io::Result<()> {
    pipe::write_all(to, line.as_bytes(), &last, patience, |_| {}).await?;
    let end = async {
        to.write_all(b"\n").await?;
        match more {
            true => Ok(()),
            false => to.flush().await,
        }
    };
    pipe::while_moving(end, &last, patience).await
}

/// Serves a client until one of the two goes away.
pub async fn serve(host: Arc<Host>, (mut source, target): (Source, Target), who: Who) {
    let _connected = host.connections.token();
    let end = match &who {
        Who::Here => host.stop.child_token(),
        Who::Device(visit) => visit.end.child_token(),
    };
    let locked_out = match &who {
        Who::Here => None,
        Who::Device(visit) => Some(visit.end.clone()),
    };
    let waiting = who.share().map(|share| share.waiting.clone());
    let (outbox, outgoing) = outbox(end.clone(), waiting);
    let id = host.hub.connect(outbox.clone(), who.rights());
    let writer = write(id, outgoing, target, end.clone());
    let writer = tokio::spawn({
        let stop = host.stop.clone();
        async move {
            let is_locked_out = async {
                match locked_out {
                    Some(locked_out) => locked_out.cancelled().await,
                    None => pending().await,
                }
                // If the host ends, everyone may hear the rest.
                if stop.is_cancelled() {
                    pending::<()>().await;
                }
            };
            tokio::select! {
                () = writer => {}
                () = is_locked_out => {}
            }
        }
    });
    let mut client = Client {
        host,
        id,
        who,
        looking_for: None,
        remembers: None,
        outbox,
        name: None,
        rests: false,
        zone: None,
        wanted: HashSet::new(),
        active_in: HashSet::new(),
        right_of_agent: Arc::default(),
    };
    if let Who::Device(visit) = &client.who {
        tracing::info!(
            connection = id,
            device = visit.name,
            "a device has connected"
        );
    }
    tracing::debug!(connection = id, "a client has connected");
    let listening = rpc::notification(extension::LISTENING, &json!({ "channel": extension::HOST }));
    let mut is_too_long = false;
    loop {
        // The first message a client gets has to be the answer to its greeting.
        let (hub, has_said_hello) = (client.host.hub.clone(), client.name.is_some());
        let tell = || {
            if has_said_hello {
                hub.send_ahead(id, listening.clone());
            }
        };
        let silence = match client.rests {
            true => LONGEST_REST,
            false => LONGEST_SILENCE,
        };
        let message = tokio::select! {
            // Whoever is locked out at this moment doesn't get to say anything more.
            biased;
            () = end.cancelled() => break,
            message = source.next(silence, tell) => message,
        };
        match message {
            Ok(Some(message)) if message.len() > LARGE_MESSAGE => {
                block_in_place(|| Handle::current().block_on(client.hear(&message)));
            }
            Ok(Some(message)) => client.hear(&message).await,
            Ok(None) => break,
            Err(error) => {
                tracing::debug!(connection = id, %error, "a connection broke");
                if error.kind() == io::ErrorKind::TimedOut {
                    tell_end(Some(id), "nothing came from it any more", "");
                }
                if error.kind() == io::ErrorKind::InvalidData {
                    tell_end(Some(id), "it sent something wrong", &error);
                    is_too_long = true;
                    let limit = longest_from(client.who.rights()) / (1024 * 1024);
                    let message = format!("This message is too long. The limit is {limit} MB.");
                    let fault = Fault::new(code::INVALID_REQUEST, message);
                    client.outbox.send(rpc::refusal(RawValue::NULL, &fault));
                }
                break;
            }
        }
    }
    client.leave();
    end.cancel();
    let _ = writer.await;
    if is_too_long || client.host.stop.is_cancelled() && !client.rests {
        // This side has had the last word. Somebody who sleeps doesn't hear it in time anyway.
        let _ = timeout(LONGEST_CLOSING, source.skip_rest()).await;
    }
    tracing::debug!(connection = id, "a client has gone");
}

async fn write(
    id: ConnectionId,
    mut outgoing: Outgoing,
    mut target: Target,
    end: CancellationToken,
) {
    let work = async {
        loop {
            let frame = tokio::select! {
                // What's already there still counts.
                biased;
                frame = outgoing.next() => frame,
                () = end.cancelled() => break,
            };
            let Some(frame) = frame else { break };
            let more = !outgoing.is_empty();
            if let Err(error) = target.send(frame, more).await {
                use io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset, TimedOut};
                let reason = match error.kind() {
                    TimedOut => "it took nothing any more",
                    BrokenPipe | ConnectionAborted | ConnectionReset => "nobody was there any more",
                    _ => "the host couldn't write to it",
                };
                // Otherwise, it's over anyway.
                if !end.is_cancelled() {
                    tell_end(Some(id), reason, &error);
                }
                end.cancel();
                return;
            }
        }
        target.close().await;
    };
    // Also in the middle of a long message.
    let too_late = async {
        end.cancelled().await;
        sleep(LONGEST_GOODBYE).await;
    };
    tokio::select! {
        biased;
        () = work => {}
        () = too_late => {}
    }
}

// What the host needs of the parameters with which clients connect and subscribe. The rest is
// about optional features that Sepulkit doesn't have. Some of them change from version to version,
// and that mustn't keep a client out.

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hello {
    protocol_versions: Vec<String>,
    client_id: String,
    client_info: Option<Value>,
    initial_subscriptions: Option<Vec<Uri>>,
    #[serde(rename = "_meta")]
    meta: Option<ahp_types::common::JsonObject>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HelloAgain {
    client_id: String,
    last_seen_server_seq: i64,
    subscriptions: Vec<Uri>,
    #[serde(rename = "_meta")]
    meta: Option<ahp_types::common::JsonObject>,
}

#[derive(Deserialize)]
struct Subscribe {
    channel: Uri,
    view: Option<SubscribeView>,
}

struct Client {
    host: Arc<Host>,
    id: ConnectionId,
    who: Who,
    /// The last files that the client was looking for. The search ends when this is dropped.
    looking_for: Option<((PathBuf, String), oneshot::Sender<()>)>,
    /// The same for what was said.
    remembers: Option<(FindText, oneshot::Sender<()>)>,
    outbox: Outbox,
    /// What it calls itself. `None` until it has said hello.
    name: Option<String>,
    /// Whether it sleeps most of the time, see [`Introduction`].
    rests: bool,
    /// The time zone of its user, see [`Introduction`].
    zone: Option<Arc<str>>,
    /// The channels that it has asked for and hasn't given up since. Some may not exist.
    wanted: HashSet<Uri>,
    /// The sessions it takes part in, see AHP's `session/activeClientSet`.
    active_in: HashSet<SessionId>,
    /// If an agent on this computer gives work to another one from here, with which right it works itself.
    right_of_agent: Arc<OnceLock<GrantId>>,
}

impl Client {
    async fn hear(&mut self, message: &[u8]) {
        match rpc::parse(message) {
            Ok(Incoming::Request { id, method, params }) => {
                self.request(id, &method, params).await;
            }
            Ok(Incoming::Notification { method, params }) => {
                self.notification(&method, params).await;
            }
            Ok(Incoming::Answer) => {}
            Err(answer) => self.outbox.send(answer),
        }
    }

    fn asker(&self) -> web::Asker {
        web::Asker {
            device: self.who.device_that_acts(),
            has_gone: self.outbox.end.clone(),
        }
    }

    fn leave(&mut self) {
        self.host.hub.disconnect(self.id);
        self.host.handover.left(self.id);
        // Only now, so that nobody shows it a panel after this.
        self.host.extensions.all.hide_all(self.id);
        for session in std::mem::take(&mut self.active_in) {
            self.leave_session(session);
        }
    }

    fn leave_session(&self, session: SessionId) {
        if let Some(client) = self.name.clone() {
            let connection = self.id;
            let left = Job::Left { client, connection };
            self.host.sessions.tell(session, left);
        }
    }

    async fn request(&mut self, id: RequestId, method: &str, params: &RawValue) {
        if method == "ping" {
            let answer = rpc::answer(&id, &Value::Null);
            return self.host.hub.send_ahead(self.id, answer);
        }
        let name = self.name.as_deref().unwrap_or_default();
        let once = Key::new(self.who.device(), name, &id, method, params);
        let reply = Reply::new(self.host.hub.clone(), self.id, id);
        let is_hello = matches!(method, "initialize" | "reconnect");
        if self.name.is_some() == is_hello {
            let message = match is_hello {
                true => "This connection is already initialized.",
                false => "The first request has to be `initialize` or `reconnect`.",
            };
            return reply.send(Err::<(), _>(Fault::new(code::INVALID_REQUEST, message)));
        }
        let is_allowed = !self.only_watches() || FOR_VIEWERS.contains(&method);
        // If it has taken rights from itself, it comes back without them, and wants to know whether
        // that has worked.
        let reply = match once {
            Some(key) => self.host.once.enter(key, reply, is_allowed),
            None => Some(reply),
        };
        let Some(reply) = reply else { return };
        if !is_allowed {
            return reply.send(Err::<(), _>(only_for_watching()));
        }
        let Ok(permit) = self.who.permit().await else {
            return;
        };
        // Whoever has the answer takes the reply. An error in here is about the request itself.
        let mut reply = Some(reply.with_permit(permit));
        let result = match method {
            "initialize" => self.initialize(params, &mut reply).await,
            "reconnect" => self.reconnect(params, &mut reply).await,
            _ => self.pass_on(method, params, &mut reply),
        };
        if let (Err(fault), Some(reply)) = (result, reply) {
            let is_hopeless = fault.code == ahp::UNSUPPORTED_PROTOCOL_VERSION;
            reply.send(Err::<(), _>(fault));
            if is_hopeless {
                tell_end(Some(self.id), "it speaks another version of AHP", "");
                self.outbox.end.cancel();
            }
        }
    }

    /// Reads what's at an address, as soon as the session that it belongs to is here.
    fn read<R: Serialize + Send + 'static>(
        &self,
        uri: &str,
        reply: &mut Option<Reply>,
        read: impl FnOnce() -> Result<R, Fault> + Send + 'static,
    ) {
        let session = Content::parse(uri).and_then(|content| content.session());
        let reads = self.who.share().map(|share| share.reads.clone());
        let work = self.host.work.clone();
        let Some(reply) = reply.take() else {
            return;
        };
        when_here(&self.host, session, move || {
            work.clone().spawn(async move {
                // Others can still ask for something else in the meantime.
                let _turn = match reads {
                    Some(reads) => reads.acquire_owned().await.ok(),
                    None => None,
                };
                let _ = work.spawn_blocking(move || reply.send(read())).await;
            });
        });
    }

    fn pass_on(
        &mut self,
        method: &str,
        params: &RawValue,
        reply: &mut Option<Reply>,
    ) -> Result<(), Fault> {
        let host = self.host.clone();
        let connection = self.id;
        let by = self.grant();
        match method {
            "subscribe" => {
                let params: Subscribe = rpc::params(params)?;
                let turns = params.view.and_then(|view| view.turns);
                let turns = turns.map(|turns| usize::try_from(turns).unwrap_or(0));
                self.want(&params.channel)?;
                if let Some(reply) = reply.take() {
                    self.subscribe(&params.channel, turns, Subscriber::One(reply));
                }
            }
            "createSession" => return self.create_session(rpc::params(params)?, reply),
            "disposeSession" => {
                let params: DisposeSessionParams = rpc::params(params)?;
                let name = session_name(&params.channel)?;
                let (id, name) = (names::session_id(name), name.to_owned());
                let extra: DeleteSession =
                    extension::from_meta(params.meta.as_ref()).unwrap_or_default();
                let with_folders = extra.with_folders.iter();
                let with_folders = with_folders
                    .filter_map(|uri| sepulkit_link::files::path(uri))
                    .collect();
                if let Some(reply) = reply.take() {
                    let delete = Job::Delete {
                        name,
                        with_folders,
                        reply,
                    };
                    self.give(id, delete);
                }
            }
            // Clients ask this before they create a session. There's nothing to choose.
            "resolveSessionConfig" => {
                if let Some(reply) = reply.take() {
                    let schema = json!({ "type": "object", "properties": {} });
                    reply.send(Ok(json!({ "schema": schema, "values": {} })));
                }
            }
            "listSessions" => {
                let params: ListSessionsParams = rpc::params(params)?;
                if let Some(reply) = reply.take() {
                    self.host.work.spawn_blocking(move || {
                        // Right after the start, it's worth a moment. Nothing else has to wait.
                        host.imports.wait_for_first_look(&host);
                        // What changes from now on arrives after the list.
                        let Some(place) = host.hub.keep_place(connection) else {
                            return;
                        };
                        let list = catalogue::list(&host, &params);
                        if let Some(answer) = reply.into_frame(list) {
                            place.fill(answer);
                        }
                    });
                }
            }
            "fetchTurns" => {
                let params: FetchTurnsParams = rpc::params(params)?;
                let session = names::talk(&params.channel).map(|talk| talk.session);
                answer_when_here(&self.host, session, reply, move || {
                    catalogue::load_turns(&host, connection, &params)
                });
            }
            extension::FIND_CALLS => {
                let params: FindCalls = rpc::params(params)?;
                let session = names::talk(&params.channel).map(|talk| talk.session);
                answer_when_here(&self.host, session, reply, move || {
                    catalogue::find_calls(&host, &params)
                });
            }
            extension::FIND_PROMPTS => {
                let params: FindPrompts = rpc::params(params)?;
                let session = names::talk(&params.channel).map(|talk| talk.session);
                answer_when_here(&self.host, session, reply, move || {
                    catalogue::find_prompts(&host, &params)
                });
            }
            "resourceRead" => {
                let params: ResourceReadParams = rpc::params(params)?;
                let rights = self.who.rights();
                self.read(&params.uri.clone(), reply, move || {
                    content::read(&host, &params, rights)
                });
            }
            extension::READ_IMAGE => {
                let params: ReadImage = rpc::params(params)?;
                self.read(&params.uri.clone(), reply, move || {
                    content::read_image(&host, &params)
                });
            }
            "resourceList" => {
                let params: ResourceListParams = rpc::params(params)?;
                answer_later(&self.host, reply, move || {
                    files::list(host.store.folder(), &params)
                });
            }
            "resourceResolve" => {
                let params: ResourceResolveParams = rpc::params(params)?;
                answer_later(&self.host, reply, move || files::resolve(&params));
            }
            extension::FIND_FILES => {
                let params: FindFiles = rpc::params(params)?;
                let folder = folder(&params.folder)?;
                self.find_files(folder, params, reply);
            }
            extension::FIND_TEXT => self.find_text(rpc::params(params)?, reply),
            extension::DISPATCH => {
                let params = rpc::action_params(params)?;
                match Channel::parse(&params.channel) {
                    Some(Channel::Branch(..)) => {
                        return Err(Fault::invalid("This chat can only be read."));
                    }
                    Some(Channel::Automations) => {
                        let Some(reply) = reply.take() else {
                            return Ok(());
                        };
                        self.host.work.spawn(async move {
                            let action = &params.action;
                            let done = automations::change(&host, action, None, by).await;
                            reply.send(done.map(|_| Dispatched { already: false }));
                        });
                        return Ok(());
                    }
                    _ => {}
                }
                let (part, name) = part(&params.channel).ok_or_else(no_channel)?;
                if let Some(reply) = reply.take() {
                    self.act(part, name, &params, Answer::Reply(reply));
                }
            }
            CHANGE_AUTOMATION => {
                let params: ChangeAutomation = rpc::params(params)?;
                if let Some(reply) = reply.take() {
                    self.host.work.spawn(async move {
                        let agent = params.session.map(|session| automations::Agent {
                            session,
                            work: params.work.map(PromptId),
                            call: params.call.map(ExecutionId),
                        });
                        reply.send(automations::change(&host, &params.action, agent, by).await);
                    });
                }
            }
            "runAutomation" => {
                let params: RunAutomationParams = rpc::params(params)?;
                if let Some(reply) = reply.take() {
                    self.host.work.spawn(async move {
                        reply.send(automations::run_now(&host, params, by).await);
                    });
                }
            }
            // All that the host has is in the list already.
            "fetchAutomationRuns" => {
                if let Some(reply) = reply.take() {
                    reply.send(Ok(FetchAutomationRunsResult {}));
                }
            }
            // A command that looks first can find out all that others have triggers for.
            "listAutomationTriggerDefinitions" => {
                if let Some(reply) = reply.take() {
                    let items = Vec::new();
                    reply.send(Ok(ListAutomationTriggerDefinitionsResult { items }));
                }
            }
            extension::USE_MODEL => {
                let params: UseModel = rpc::params(params)?;
                match Channel::parse(&params.channel) {
                    Some(Channel::Chat(name)) => {
                        if let Some(reply) = reply.take() {
                            let job = Job::UseModel {
                                model: params.model,
                                by_agent: params.by_agent,
                                reply,
                            };
                            self.give(names::session_id(name), job);
                        }
                    }
                    Some(Channel::Host) => answer_later(&self.host, reply, move || {
                        let choice = host.choose_model(&params.model, None)?;
                        // That may have taken a while.
                        host.devices.check(by)?;
                        host.prefer(choice)?;
                        Ok(Dispatched { already: false })
                    }),
                    _ => return Err(no_channel()),
                }
            }
            extension::ADD_FILE => {
                let params: AddFile = rpc::params(params)?;
                let session = names::session_id(session_name(&params.channel)?);
                if let Some(reply) = reply.take() {
                    self.give(session, Job::AddFile(params, reply));
                }
            }
            extension::MOVE_SESSION => {
                let params: MoveSession = rpc::params(params)?;
                let session = names::session_id(session_name(&params.channel)?);
                let folder = params.folder.as_deref().map(folder).transpose()?;
                if let Some(reply) = reply.take() {
                    self.give(session, Job::MoveTo(folder, reply));
                }
            }
            extension::GOES_ALONG => {
                let params: GoesAlong = rpc::params(params)?;
                let sessions = params.sessions.iter();
                let sessions = sessions.map(|uri| session_name(uri).map(names::session_id));
                let sessions = sessions.collect::<Result<Vec<_>, _>>()?;
                answer_later(&self.host, reply, move || {
                    Ok(host.what_goes_along(&sessions))
                });
            }
            extension::STOP_BACKGROUND => {
                let params: StopBackground = rpc::params(params)?;
                let session = chat_with_agent(&params.channel)?;
                let call = params.id.as_deref().map(call_id).transpose()?;
                let why = match params.by_agent {
                    true => Stopped::ByAgent,
                    false => Stopped::ByUser,
                };
                if let Some(reply) = reply.take() {
                    self.give(session, Job::StopBackground { call, why, reply });
                }
            }
            extension::READ_BACKGROUND => {
                let params: ReadBackground = rpc::params(params)?;
                let session = chat_with_agent(&params.channel)?;
                let call = call_id(&params.id)?;
                if let Some(reply) = reply.take() {
                    self.give(session, Job::ReadBackground(call, reply));
                }
            }
            UNDO => {
                let params: Undo = rpc::params(params)?;
                let session = names::session_id(session_name(&params.channel)?);
                let call = params.call.as_deref().map(call_id).transpose()?;
                answer_later(&self.host, reply, move || {
                    undo(&host, session, &params, call, by)
                });
            }
            extension::BUILD_SERVERS => {
                let params: AskBuildServers = rpc::params(params)?;
                let session = match Channel::parse(&params.channel) {
                    Some(Channel::Host) => None,
                    Some(Channel::Session(name)) => Some(names::session_id(name)),
                    _ => return Err(no_channel()),
                };
                answer_later(&self.host, reply, move || {
                    host.devices.check(by)?;
                    Ok(build_servers(&host, session, params.end))
                });
            }
            extension::GIVE_WORK => {
                let params: GiveWork = rpc::params(params)?;
                let session = names::session_id(session_name(&params.channel)?);
                if let Some(reply) = reply.take() {
                    let right = self.right_of_agent.clone();
                    let answer = move |giver: Result<Giver, Fault>| {
                        if let Ok(Giver { by: Some(by), .. }) = &giver {
                            let _ = right.set(*by);
                        }
                        reply.send(giver.map(|giver| giver.from));
                    };
                    let wish = Wish {
                        starts_agent: params.is_new,
                        counts: !params.is_new,
                        is_elsewhere: params.is_elsewhere,
                        work: params.work.map(PromptId),
                        call: params.call.map(ExecutionId),
                        from: None,
                        answer: Box::new(answer),
                    };
                    self.give(session, Job::GiveWork(wish));
                }
            }
            extension::IMPORT => {
                let params: ImportSessions = rpc::params(params)?;
                answer_later(&self.host, reply, move || {
                    host.devices.check(by)?;
                    host.imports.import_now(&host, params.all)
                });
            }
            extension::SIGN_IN => {
                let params: StartSignIn = rpc::params(params)?;
                host.sign_in(params.plain_text, by)?;
                done(reply);
            }
            extension::SIGN_OUT => {
                if let Some(reply) = reply.take() {
                    self.host.work.spawn(async move {
                        let done = match host.devices.check(by) {
                            Ok(()) => host.sign_out().await,
                            Err(fault) => Err(fault),
                        };
                        reply.send(done);
                    });
                }
            }
            ADD_SOURCE => {
                // An error could have a part of what's in there.
                let params: AddSource = rpc::params(params)
                    .map_err(|_| Fault::invalid("This needs a source and a key."))?;
                if let Some(reply) = reply.take() {
                    self.host.work.spawn(async move {
                        reply.send(host.add_source(&params.source, &params.key, by).await);
                    });
                }
            }
            REMOVE_SOURCE => {
                let params: NameSource = rpc::params(params)?;
                if let Some(reply) = reply.take() {
                    self.host.work.spawn(async move {
                        reply.send(host.remove_source(&params.source, by).await);
                    });
                }
            }
            TRY_SOURCE => {
                let params: NameSource = rpc::params(params)?;
                if let Some(reply) = reply.take() {
                    self.host.work.spawn(async move {
                        reply.send(host.try_source(&params.source, by).await);
                    });
                }
            }
            FIND_MODELS => {
                let params: FindModels = rpc::params(params)?;
                answer_later(&self.host, reply, move || Ok(host.find_models(&params)));
            }
            extension::TRUST_FOLDER => {
                let params: TrustFolder = rpc::params(params)?;
                answer_later(&self.host, reply, move || {
                    host.devices.check(by)?;
                    host.trust(&params.folder, params.trusted)
                });
            }
            extension::ALLOW_ALL => {
                let params: AllowAll = rpc::params(params)?;
                let (call, on) = (params.call, params.on);
                if let Some(Channel::Session(name)) = Channel::parse(&params.channel) {
                    if let Some(reply) = reply.take() {
                        let job = Job::AllowAll {
                            on,
                            call,
                            for_all_runs: params.for_all_runs,
                            reply,
                        };
                        self.give(names::session_id(name), job);
                    }
                    return Ok(());
                }
                if call.is_some() {
                    let message = "A question belongs to a session.";
                    return Err(Fault::invalid(message));
                }
                if let Some(id) = names::automation_id(&params.channel) {
                    let id = id.to_owned();
                    answer_later(&self.host, reply, move || {
                        host.devices.check(by)?;
                        host.allow_all_in_runs(&id, on, by)
                    });
                } else if let (Some(Channel::Host), Some(on)) =
                    (Channel::parse(&params.channel), on)
                {
                    answer_later(&self.host, reply, move || {
                        host.devices.check(by)?;
                        host.allow_all(on, by)
                    });
                } else if on.is_none() {
                    let message = "For all sessions, it's either on or off.";
                    return Err(Fault::invalid(message));
                } else {
                    return Err(no_channel());
                }
            }
            CHOOSE => {
                let params: Choose = rpc::params(params)?;
                answer_later(&self.host, reply, move || {
                    host.devices.check(by)?;
                    host.choices.choose(&host, params.what, params.choice)
                });
            }
            devices::PAIR => {
                let params: StartPairing = rpc::params(params)?;
                let asker = self.who.asker();
                if let Some(reply) = reply.take() {
                    self.host.work.spawn(async move {
                        let code = network::start_pairing(&host, params.rights, asker);
                        reply.send(code.await);
                    });
                }
            }
            devices::STOP_PAIRING => {
                let params: StopPairing = rpc::params(params)?;
                host.devices.stop_pairing(&host.hub, &params.id);
                done(reply);
            }
            devices::CHANGE_DEVICE => {
                let change: ChangeDevice = rpc::params(params)?;
                if change.name.is_some() && change.rights.is_some() {
                    let message = "Change either the name or the rights, not both at once.";
                    return Err(Fault::invalid(message));
                }
                // Right here, because other threads may have a lot to do.
                let lost = match change.rights {
                    Some(Rights::ViewOnly) => host.devices.limit(&host.hub, &change.device)?,
                    _ => None,
                };
                let (params, asker) = (change, self.who.asker());
                answer_with_losses(&self.host, reply, lost, move || {
                    let (id, name) = (&params.device, params.name.as_deref());
                    let devices = &host.devices;
                    devices.change(&host.hub, id, name, params.rights, &asker)
                });
            }
            devices::REMOVE_DEVICE => {
                let params: RemoveDevice = rpc::params(params)?;
                let lost = host.devices.lock_out(&host.hub, &params.device);
                let save = move || host.devices.save_lockout();
                answer_with_losses(&self.host, reply, lost, save);
            }
            extension::STOP_HOST => {
                let params: StopHost = rpc::params(params)?;
                let is_other = |instance| instance != host.identity.instance;
                done(reply);
                if !params.instance.is_some_and(is_other) {
                    tracing::info!("a client wants the host to end");
                    host.handover.leave();
                    host.stop.cancel();
                }
            }
            versions::CHANGE_VERSION => {
                let params: ChangeVersion = rpc::params(params)?;
                // A program on this computer can only say that it has fewer rights than it has.
                let by = by.or(params.by.map(GrantId));
                answer_later(&self.host, reply, move || {
                    host.devices.check(by)?;
                    host.handover.want(&host, &params, by)
                });
            }
            versions::DECIDE_CHANGE => {
                let params: DecideChange = rpc::params(params)?;
                answer_later(&self.host, reply, move || {
                    host.devices.check(by)?;
                    host.handover.decide(&host, params.id, params.decision)
                });
            }
            versions::LOOK_FOR_UPDATE => {
                if let Some(reply) = reply.take() {
                    self.host.work.spawn(async move {
                        reply.send(updates::look(&host, by).await);
                    });
                }
            }
            versions::UPDATE => {
                let params: UpdateSepulkit = rpc::params(params)?;
                let device = self.who.device_that_acts();
                if let Some(reply) = reply.take() {
                    self.host.work.spawn(async move {
                        reply.send(updates::update(&host, &params, device).await);
                    });
                }
            }
            ASK => {
                let params: Ask = rpc::params(params)?;
                let asker = self.asker();
                if let Some(reply) = reply.take() {
                    self.host.work.spawn(async move {
                        reply.send(ask::ask(&host, params, asker).await);
                    });
                }
            }
            SEARCH_WEB => {
                let params: SearchWeb = rpc::params(params)?;
                let asker = self.asker();
                if let Some(reply) = reply.take() {
                    self.host.work.spawn(async move {
                        reply.send(web::search(&host, &params.question, asker).await);
                    });
                }
            }
            OPEN_PAGE => {
                let params: OpenPage = rpc::params(params)?;
                let asker = self.asker();
                if let Some(reply) = reply.take() {
                    self.host.work.spawn(async move {
                        reply.send(web::open(&host, &params, asker).await);
                    });
                }
            }
            versions::WINDOW_WORKS => {
                let params: WindowWorks = rpc::params(params)?;
                let handover = &host.handover;
                handover.window_works(&host, connection, &params.version);
                done(reply);
            }
            _ => {
                let device = self.who.device_that_acts();
                if !extensions::pass_on(&host, connection, device, method, params, reply)? {
                    let message = format!("Sepulkit doesn't have the method \"{method}\".");
                    return Err(Fault::new(code::METHOD_NOT_FOUND, message));
                }
            }
        }
        Ok(())
    }

    fn find_files(&mut self, folder: PathBuf, params: FindFiles, reply: &mut Option<Reply>) {
        let Some(reply) = reply.take() else { return };
        let question = (folder.clone(), params.text.clone());
        let (over, is_over) = oneshot::channel::<()>();
        let before = self.looking_for.replace((question.clone(), over));
        // This also ends the last one.
        let is_again = before.is_some_and(|(before, _)| before == question);
        let host = self.host.clone();
        self.host.work.spawn(async move {
            let most = usize::try_from(params.most).unwrap_or(usize::MAX);
            let find = host.finder.find(&folder, params.text, most, is_again);
            let found = tokio::select! {
                found = find => found,
                _ = is_over => FoundFiles::default(),
            };
            reply.send(Ok(found));
        });
    }

    fn find_text(&mut self, question: FindText, reply: &mut Option<Reply>) {
        let Some(reply) = reply.take() else { return };
        let (over, is_over) = oneshot::channel::<()>();
        let before = self.remembers.replace((question.clone(), over));
        // This also ends the last one.
        let before = match before {
            None => Before::Nothing,
            Some((before, _)) if before == question => Before::TheSame,
            Some(_) => Before::Something,
        };
        let host = self.host.clone();
        self.host.work.spawn(async move {
            let found = tokio::select! {
                found = host.said.find(&host, question, before) => found,
                _ = is_over => Ok(FoundText::default()),
            };
            reply.send(found);
        });
    }

    async fn notification(&mut self, method: &str, params: &RawValue) {
        if self.name.is_none() {
            return;
        }
        match method {
            "unsubscribe" => {
                if let Ok(params) = rpc::params::<UnsubscribeParams>(params) {
                    self.unsubscribe(&params.channel).await;
                }
            }
            extension::ZONE_CHANGED => {
                if let Ok(ZoneChanged { time_zone }) = rpc::params(params) {
                    self.note_zone(Some(time_zone));
                }
            }
            "dispatchAction" => {
                let Ok(params) = rpc::action_params(params) else {
                    tracing::debug!("ignored an action that isn't one");
                    return;
                };
                let origin = self.origin(params.client_seq);
                if self.only_watches() {
                    let (channel, action) = (&params.channel, &params.action);
                    let reason = only_for_watching().message;
                    let hub = &self.host.hub;
                    hub.reject(self.id, channel, action, &origin, &reason);
                } else if let Some((part, name)) = part(&params.channel) {
                    let Ok(permit) = self.who.permit().await else {
                        return;
                    };
                    let answer = Answer::Rejection {
                        connection: self.id,
                        channel: params.channel.clone(),
                        action: Box::new(params.action.clone()),
                        origin,
                        _permit: permit,
                    };
                    self.act(part, name, &params, answer);
                } else if let Some(Channel::Automations) = Channel::parse(&params.channel) {
                    let (host, id, by) = (self.host.clone(), self.id, self.grant());
                    let Ok(permit) = self.who.permit().await else {
                        return;
                    };
                    self.host.work.spawn(async move {
                        let _permit = permit;
                        let action = &params.action;
                        let done = automations::change(&host, action, None, by).await;
                        if let Err(fault) = done {
                            let hub = &host.hub;
                            hub.reject(id, &params.channel, action, &origin, &fault.message);
                        }
                    });
                } else if Channel::parse(&params.channel).is_some() {
                    let (channel, action) = (&params.channel, &params.action);
                    let reason = "Clients can't change this.";
                    let hub = &self.host.hub;
                    hub.reject(self.id, channel, action, &origin, reason);
                }
            }
            // A new one has to look at `only_watches` first.
            _ => {}
        }
    }

    /// Whether it's a device that may see everything and change nothing.
    fn only_watches(&self) -> bool {
        self.who.rights() == Rights::ViewOnly
    }

    fn may_follow(&self, channel: &str) -> bool {
        !self.only_watches() || Channel::parse(channel).is_none_or(|it| is_for_viewers(&it))
    }

    /// Remembers that the client wants to follow this channel. The error says why it can't.
    fn want(&mut self, channel: &str) -> Result<(), Fault> {
        if Channel::parse(channel).is_none() {
            return Err(no_channel());
        }
        if !self.may_follow(channel) {
            return Err(only_for_watching());
        }
        let is_new = !self.wanted.contains(channel);
        if is_new && self.who.share().is_some() && self.wanted.len() >= MOST_CHANNELS {
            // Some of them are gone, or have never been there. If one is only on its way, the client
            // can't give it up any more, but nobody comes this far who means well.
            let (hub, connection) = (&self.host.hub, self.id);
            self.wanted.retain(|it| hub.is_following(connection, it));
            if self.wanted.len() >= MOST_CHANNELS {
                let message =
                    format!("One connection can follow {MOST_CHANNELS} channels at most.");
                return Err(Fault::invalid(message));
            }
        }
        self.wanted.insert(channel.to_owned());
        Ok(())
    }

    async fn unsubscribe(&mut self, channel: &str) {
        // Anything else would only be work for others, and there's no end to the names that somebody
        // can make up.
        if self.wanted.remove(channel) {
            self.give_up(channel).await;
        }
        if let Some(Channel::Session(name)) = Channel::parse(channel) {
            let session = names::session_id(name);
            if self.active_in.remove(&session) {
                self.leave_session(session);
            }
        }
    }

    async fn give_up(&self, channel: &str) {
        let connection = self.id;
        if let Some(Channel::Panel(panel)) = Channel::parse(channel) {
            return extensions::unsubscribe(&self.host, connection, panel);
        }
        let Some((part, name)) = part(channel) else {
            return self.host.hub.detach(connection, channel);
        };
        let Ok(permit) = self.who.permit().await else {
            return;
        };
        // The session may still have to do what this client wanted before.
        let job = Job::Unsubscribe {
            connection,
            part,
            _permit: permit,
        };
        if !self.host.sessions.tell(names::session_id(name), job) {
            self.host.hub.detach(connection, channel);
        }
    }

    // Saying hello.

    async fn initialize(
        &mut self,
        params: &RawValue,
        reply: &mut Option<Reply>,
    ) -> Result<(), Fault> {
        let params: Hello = rpc::params(params)?;
        let version = negotiate_protocol_version(&params.protocol_versions);
        let Some(version) = version.map_err(Fault::invalid)? else {
            let message = "Sepulkit speaks another version of AHP.";
            let mut fault = Fault::new(ahp::UNSUPPORTED_PROTOCOL_VERSION, message);
            fault.data = Some(json!({ "supportedVersions": SUPPORTED_PROTOCOL_VERSIONS }));
            return Err(fault);
        };
        let version = version.to_owned();
        self.introduce(params.client_id)?;
        let about: Option<Introduction> = extension::from_meta(params.meta.as_ref());
        let about = about.unwrap_or_default();
        self.note_zone(about.time_zone);
        if let Who::Device(visit) = &self.who
            && about.rests
        {
            self.rests = true;
            self.host.devices.rest(visit);
        }
        let client = params.client_info.as_ref();
        tracing::info!(
            connection = self.id,
            client = client.and_then(|client| client["name"].as_str()),
            version,
            rests = self.rests,
            "a client says hello"
        );

        // The states may be a little newer. Then the client may get some of what's in them once
        // more if it has to reconnect at once, but it can't miss anything.
        let server_seq = i64::try_from(self.host.hub.last_number()).unwrap_or(i64::MAX);
        let channels = params.initial_subscriptions.unwrap_or_default();
        let (snapshots, places) = self.snapshots(channels, |_| None, LONGEST_OPENING).await;
        let host = &self.host;
        let home = std::env::home_dir();
        let welcome = Welcome {
            silence: self.rests.then_some(LONGEST_REST.as_secs() as u32),
            ..host.welcome(&self.who).await
        };
        let result = InitializeResult {
            protocol_version: version,
            server_seq,
            server_info: Some(Implementation {
                name: "sepulkit-host".into(),
                version: Some(host.identity.version.clone()),
                title: Some("Sepulkit".into()),
            }),
            meta: extension::to_meta(&welcome),
            snapshots,
            environment: Some(HostEnvironment {
                path_style: Some(STYLE),
            }),
            default_directory: home.map(|home| sepulkit_link::files::uri(&home)),
            completion_trigger_characters: None,
            terminal_command_prefix: None,
            telemetry: None,
            automations: Some(AutomationCapabilities {
                create: Some(AutomationCreateCapability {}),
                schedules: Some(AutomationScheduleCapabilities::default()),
                run_cancellation: None,
                run_history_limit: i64::try_from(automations::HISTORY).ok(),
                customizations: None,
            }),
            tcp_connections: None,
            multiple_chat_providers: None,
        };
        self.deliver(reply, places, move |reply| reply.into_frame(Ok(result)))
            .await;
        Ok(())
    }

    async fn reconnect(
        &mut self,
        params: &RawValue,
        reply: &mut Option<Reply>,
    ) -> Result<(), Fault> {
        let params: HelloAgain = rpc::params(params)?;
        self.introduce(params.client_id)?;
        let resume: Option<Resume> = extension::from_meta(params.meta.as_ref());
        self.note_zone(resume.as_ref().and_then(|it| it.time_zone.clone()));
        let before = resume.as_ref().and_then(|resume| resume.host);
        let is_new_here = before.is_some_and(|host| host != self.host.identity.instance);
        let seen = u64::try_from(params.last_seen_server_seq).unwrap_or(0);
        // Some of them can be from a time when this device could do more.
        let channels = unique(params.subscriptions).into_iter();
        let (channels, hidden): (Vec<_>, Vec<_>) = channels.partition(|it| self.may_follow(it));
        let meta = extension::to_meta(&self.host.welcome(&self.who).await);

        // The host would have to refuse some of them.
        let is_too_much = self.who.share().is_some() && channels.len() > MOST_CHANNELS;
        // What happens in these isn't logged. Whoever comes back gets the newest state.
        let has_no_log = |uri: &Uri| {
            let channel = Channel::parse(uri);
            matches!(channel, Some(Channel::Panel(_) | Channel::Attention))
        };
        let (states, logged): (Vec<Uri>, Vec<Uri>) = channels.iter().cloned().partition(has_no_log);
        if !is_new_here
            && !is_too_much
            && let Some(missed) = self.host.hub.resume(self.id, &logged, seen)
        {
            let (missed, mut gone, place) = (missed.actions, missed.gone, missed.place);
            gone.extend(hidden);
            let answer = move |reply: Reply| {
                #[derive(Serialize)]
                struct Replay<'a> {
                    r#type: &'static str,
                    actions: Vec<&'a RawValue>,
                    missing: &'a [Uri],
                    #[serde(rename = "_meta")]
                    meta: Option<ahp_types::common::JsonObject>,
                }
                let actions = missed.iter().filter_map(|frame| {
                    let envelope = rpc::envelope_in(frame);
                    serde_json::from_str::<&RawValue>(envelope).ok()
                });
                reply.into_frame(Ok(Replay {
                    r#type: "replay",
                    actions: actions.collect(),
                    missing: &gone,
                    meta,
                }))
            };
            self.deliver(reply, vec![place], answer).await;
            self.wanted.extend(channels);
            for uri in &states {
                match Channel::parse(uri) {
                    Some(Channel::Panel(panel)) => {
                        extensions::subscribe_again(&self.host, self.id, panel);
                    }
                    Some(Channel::Attention) => {
                        self.host.notices.catch_up(&self.host.hub, self.id);
                    }
                    _ => {}
                }
            }
            return Ok(());
        }

        let turns = |channel: &str| {
            let turns = resume.as_ref()?.turns.get(channel)?;
            Some(usize::try_from(*turns).unwrap_or(usize::MAX))
        };
        let patience = match &resume {
            Some(_) => LONGEST_OPENING_FOR_SEPULKIT,
            None => LONGEST_OPENING,
        };
        let (snapshots, places) = self.snapshots(channels, turns, patience).await;
        let answer = move |reply: Reply| {
            #[derive(Serialize)]
            struct Fresh {
                r#type: &'static str,
                snapshots: Vec<Snapshot>,
                #[serde(rename = "_meta")]
                meta: Option<ahp_types::common::JsonObject>,
            }
            reply.into_frame(Ok(Fresh {
                r#type: "snapshot",
                snapshots,
                meta,
            }))
        };
        self.deliver(reply, places, answer).await;
        Ok(())
    }

    fn introduce(&mut self, client: String) -> Result<(), Fault> {
        if client.is_empty() || client.len() > 256 {
            return Err(Fault::invalid(
                "The ID of the client has to be a short text.",
            ));
        }
        let device = self.who.device();
        self.host.hub.introduce(self.id, device.as_ref(), &client);
        self.name = Some(client);
        // While nobody was here, other programs may have got new sessions.
        self.host.imports.look_again();
        Ok(())
    }

    fn note_zone(&mut self, zone: Option<String>) {
        // Whatever this computer doesn't know is of no use.
        let zone = zone.filter(|zone| when::zone(zone).is_ok());
        self.zone = zone.map(Into::into);
    }

    /// Subscribes to these channels. Those that don't exist are missing in the result, and so
    /// are those that take too long.
    async fn snapshots(
        &mut self,
        channels: Vec<Uri>,
        turns: impl Fn(&str) -> Option<usize>,
        patience: Duration,
    ) -> (Vec<Snapshot>, Vec<Place>) {
        // Whatever happens from now on comes after the answer, also in channels that are missing
        // in it.
        let first = self.host.hub.keep_place(self.id);
        let mut channels = unique(channels);
        channels.retain(|channel| Channel::parse(channel).is_some() && self.may_follow(channel));
        let mut at_once = usize::MAX;
        if self.who.share().is_some() {
            let mut chats = 0;
            channels.retain(|channel| match Channel::parse(channel) {
                Some(Channel::Chat(_) | Channel::Branch(..)) => {
                    chats += 1;
                    chats <= MOST_CHATS_AT_ONCE
                }
                _ => true,
            });
            channels.truncate(MOST_CHANNELS);
            at_once = MOST_OPENING;
        }
        self.wanted.extend(channels.iter().cloned());
        let until = Instant::now() + patience;
        let (this, turns) = (&*self, &turns);
        let open = async |channel: Uri| {
            // If the session can't answer now, this still waits there when the client has gone, and
            // maybe comes back soon to do the same again.
            let permit = timeout_at(until, this.who.permit()).await.ok()?.ok()?;
            let (collector, snapshot) = oneshot::channel();
            let to = Subscriber::Several {
                collector,
                _permit: permit,
            };
            this.subscribe(&channel, turns(&channel), to);
            timeout_at(until, snapshot).await.ok()?.ok()
        };
        let arrived = stream::iter(channels.into_iter().map(open));
        let arrived: Vec<_> = arrived.buffer_unordered(at_once).collect().await;
        let (snapshots, mut places): (_, Vec<_>) = arrived.into_iter().flatten().unzip();
        places.extend(first);
        (snapshots, places)
    }

    /// Writing long chats as JSON takes a while, so that happens somewhere else.
    async fn deliver(
        &self,
        reply: &mut Option<Reply>,
        places: Vec<Place>,
        answer: impl FnOnce(Reply) -> Option<Frame> + Send + 'static,
    ) {
        let Some(reply) = reply.take() else { return };
        let (host, id) = (self.host.clone(), self.id);
        let task = self.host.work.spawn_blocking(move || {
            if let Some(answer) = answer(reply) {
                host.hub.send_for_all(id, places, answer);
            }
        });
        let _ = task.await;
    }

    // Everything else.

    /// The client has to [want](Client::want) this.
    fn subscribe(&self, channel: &str, turns: Option<usize>, to: Subscriber) {
        let host = &self.host;
        if !self.may_follow(channel) {
            return to.refuse(only_for_watching());
        }
        let mut turns = turns;
        if self.who.share().is_some() {
            // Otherwise, it would be everything.
            turns = turns.or(Some(Limit::PAGE.turns));
        }
        let Some((part, name)) = part(channel) else {
            let rights = self.who.rights();
            let state = match Channel::parse(channel) {
                Some(Channel::Root) => host.root.attach(&host.hub, self.id),
                Some(Channel::Host) => host.about.attach(&host.hub, self.id, rights),
                Some(Channel::Attention) => host.notices.attach(&host.hub, self.id),
                Some(Channel::Devices) => host.devices.shown.attach(&host.hub, self.id),
                Some(Channel::Extensions) => host.extensions.attach(&host.hub, self.id),
                Some(Channel::Automations) => {
                    return automations::subscribe(host, self.id, None, to);
                }
                Some(Channel::Run(run)) => {
                    return automations::subscribe(host, self.id, Some(run), to);
                }
                Some(Channel::Panel(panel)) => {
                    return extensions::subscribe(host, self.id, panel, to);
                }
                Some(Channel::Branch(name, branch)) => {
                    let (here, connection) = (host.clone(), self.id);
                    let session = names::session_id(name);
                    let name = name.to_owned();
                    return when_here(host, Some(session), move || {
                        branches::subscribe(&here, connection, (&name, branch), turns, to);
                    });
                }
                _ => return to.refuse(no_channel()),
            };
            if let Some((snapshot, place)) = state {
                to.send(snapshot, place);
            }
            return;
        };
        let job = Job::Subscribe {
            connection: self.id,
            part,
            turns,
            to,
        };
        host.sessions.send(host, names::session_id(name), job);
    }

    fn act(&mut self, part: Part, name: &str, params: &DispatchActionParams, answer: Answer) {
        let session = names::session_id(name);
        if matches!(params.action, StateAction::SessionActiveClientSet(_)) {
            self.active_in.insert(session);
        }
        let job = Job::Act {
            part,
            action: Box::new(params.action.clone()),
            connection: self.id,
            origin: self.origin(params.client_seq),
            zone: self.zone.clone(),
            answer,
        };
        self.give(session, job);
        if let StateAction::ChatTurnCancelled(stop) = &params.action {
            let sessions = &self.host.sessions;
            sessions.brake(session, names::prompt_id(&stop.turn_id));
        }
    }

    /// Goes with everything that comes from here, see [`Job::By`].
    fn grant(&self) -> Option<GrantId> {
        let of_agent = || self.right_of_agent.get().copied();
        self.who.grant().or_else(of_agent)
    }

    /// For everything that changes something.
    fn give(&self, session: SessionId, job: Job) {
        let job = job.by(self.grant());
        self.host.sessions.send(&self.host, session, job);
    }

    fn origin(&self, client_seq: i64) -> ActionOrigin {
        ActionOrigin {
            client_id: self.name.clone().unwrap_or_default(),
            client_seq,
        }
    }

    fn create_session(
        &mut self,
        params: CreateSessionParams,
        reply: &mut Option<Reply>,
    ) -> Result<(), Fault> {
        let name = session_name(&params.channel)?.to_owned();
        if params.provider.as_ref().is_some_and(|it| it != PROVIDER) {
            let message = format!("The only provider here is \"{PROVIDER}\".");
            return Err(Fault::new(ahp::PROVIDER_NOT_FOUND, message));
        }
        let uri = params.working_directories.iter().flatten().next();
        let folder = uri.map(|uri| folder(uri)).transpose()?;
        let session = names::session_id(&name);
        if let Some(client) = &params.active_client {
            if self.name.as_ref() != Some(&client.client_id) {
                return Err(Fault::invalid("A client can only speak for itself."));
            }
            self.active_in.insert(session);
        }
        let new: Option<NewSession> = extension::from_meta(params.meta.as_ref());
        if let Some(reply) = reply.take() {
            let job = Job::Create {
                name,
                folder,
                client: params.active_client.map(|client| (client, self.id)),
                from: new.and_then(|new| new.from),
                reply,
            };
            self.give(session, job);
        }
        Ok(())
    }
}

/// The session that a channel belongs to.
fn part(channel: &str) -> Option<(Part, &str)> {
    match Channel::parse(channel)? {
        Channel::Session(name) => Some((Part::Session, name)),
        Channel::Chat(name) => Some((Part::Chat, name)),
        Channel::Root
        | Channel::Host
        | Channel::Attention
        | Channel::Devices
        | Channel::Branch(..)
        | Channel::Extensions
        | Channel::Panel(_)
        | Channel::Automations
        | Channel::Run(_) => None,
    }
}

fn folder(uri: &str) -> Result<PathBuf, Fault> {
    let path = sepulkit_link::files::path(uri);
    path.ok_or_else(|| Fault::invalid(format!("This isn't a folder on this computer: {uri}")))
}

/// The session of a chat, but not the chat of one of its sub-agents.
fn chat_with_agent(uri: &str) -> Result<SessionId, Fault> {
    match part(uri) {
        Some((Part::Chat, name)) => Ok(names::session_id(name)),
        _ => Err(no_channel()),
    }
}

fn call_id(id: &str) -> Result<ExecutionId, Fault> {
    let call = Uuid::try_parse(id).map(ExecutionId);
    call.map_err(|_| Fault::invalid(format!("This isn't the ID of a call: {id}")))
}

fn session_name(uri: &str) -> Result<&str, Fault> {
    match Channel::parse(uri) {
        Some(Channel::Session(name)) => Ok(name),
        _ => Err(Fault::invalid(format!(
            "This isn't the URI of a session: {uri}"
        ))),
    }
}

fn only_for_watching() -> Fault {
    let message = "This device may only watch. Another one with full control can change that.";
    Fault::new(ahp::PERMISSION_DENIED, message)
}

pub fn no_channel() -> Fault {
    Fault::new(ahp::NOT_FOUND, "Sepulkit doesn't have this channel.")
}

fn done(reply: &mut Option<Reply>) {
    if let Some(reply) = reply.take() {
        reply.send(Ok(Value::Null));
    }
}

/// For everything that has to look at the disk.
fn answer_later<R: Serialize>(
    host: &Host,
    reply: &mut Option<Reply>,
    answer: impl FnOnce() -> Result<R, Fault> + Send + 'static,
) {
    if let Some(reply) = reply.take() {
        host.work.spawn_blocking(move || reply.send(answer()));
    }
}

/// The servers of build tools that have stayed after the commands of a session, or of all.
fn build_servers(host: &Host, session: Option<SessionId>, end: bool) -> BuildServers {
    let found = host.ongoing.build_servers(session).into_iter();
    let servers = found.map(|server| BuildServer {
        name: server.name.into(),
        process: server.id,
        started_at: names::time(server.since.into()),
    });
    let servers = servers.collect();
    if end {
        host.ongoing.end_build_servers(session);
    }
    BuildServers { servers }
}

/// Saves that a device can do less, and answers with what had to end because of that.
fn answer_with_losses(
    host: &Arc<Host>,
    reply: &mut Option<Reply>,
    lost: Option<GrantId>,
    save: impl FnOnce() -> Result<(), Fault> + Send + 'static,
) {
    let (host, reply) = (host.clone(), reply.take());
    let saving = host.work.spawn_blocking(save);
    host.work.clone().spawn(async move {
        // Whatever the disk does.
        let taken = match lost {
            Some(lost) => Some(take_back(&host, lost).await),
            None => None,
        };
        if let (Ok(saved), Some(reply)) = (saving.await, reply) {
            reply.send(saved.map(|()| taken));
        }
    });
}

/// The same for something that needs all of this session. If it's just being imported, that comes
/// first.
fn answer_when_here<R: Serialize>(
    host: &Arc<Host>,
    session: Option<SessionId>,
    reply: &mut Option<Reply>,
    answer: impl FnOnce() -> Result<R, Fault> + Send + 'static,
) {
    if let Some(reply) = reply.take() {
        let work = host.work.clone();
        when_here(host, session, move || {
            work.spawn_blocking(move || reply.send(answer()));
        });
    }
}

/// Does this as soon as the session is here. It mustn't block.
fn when_here(host: &Arc<Host>, session: Option<SessionId>, work: impl FnOnce() + Send + 'static) {
    match session.filter(|session| host.imports.is_coming(*session)) {
        Some(session) => {
            let sessions = &host.sessions;
            sessions.send(host, session, Job::Then(Box::new(work)));
        }
        None => work(),
    }
}

fn unique(channels: Vec<Uri>) -> Vec<Uri> {
    let mut seen = HashMap::new();
    channels
        .into_iter()
        .filter(|channel| seen.insert(channel.clone(), ()).is_none())
        .collect()
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, duplex};

    use super::*;

    /// A client that takes a little every now and then could go on like this for hours.
    #[tokio::test]
    async fn the_end_of_a_connection_doesnt_wait_for_a_long_message() {
        let (here, mut there) = duplex(1024);
        let (_, target) = over_pipe(Stream::new(here));
        let end = CancellationToken::new();
        let (outbox, outgoing) = outbox(end.clone(), None);
        let writing = tokio::spawn(write(1, outgoing, target, end.clone()));
        outbox.send("x".repeat(50_000_000).into());
        let taking = tokio::spawn(async move {
            let mut some = [0; 1024];
            while let Ok(1..) = there.read(&mut some).await {
                sleep(Duration::from_millis(5)).await;
            }
        });
        sleep(Duration::from_millis(200)).await;
        assert!(!writing.is_finished());
        end.cancel();
        let ended = timeout(LONGEST_GOODBYE * 3, writing).await;
        assert!(ended.is_ok());
        taking.await.unwrap();
    }
}
