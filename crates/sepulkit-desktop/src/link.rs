//! The connections to hosts.
//!
//! They live on threads of their own. A [`Link`] passes on what the user wants. What a host says
//! comes back as [`Update`]s, in the order in which it happened. Whatever takes time about them is
//! done before they reach the window, such as laying out a long chat.

use std::{
    future::{Future, pending, poll_fn},
    io, mem,
    path::Path,
    pin::{Pin, pin},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use ahp::reducers::apply_action_to_root;
use ahp_types::{
    actions::{ActionEnvelope, StateAction},
    commands::ListSessionsResult,
    common::{ROOT_RESOURCE_URI, Uri},
    notifications::PartialSessionSummary,
    state::{
        AutomationState, ChatState, RootState, SessionModelInfo, SessionState, SessionSummary,
        Snapshot, SnapshotState,
    },
};
use futures_util::future::BoxFuture;
use jiff::Timestamp;
use sepulkit_link::{
    client::{Client, Event, Failure, Options},
    devices::{DEVICES, DevicesState},
    extension::{self, Dispatched, HostState, Welcome},
    pipe,
};
use sepulkit_panels::{door, reader};
use sepulkit_transcript::document::Document;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::{
    runtime::{self, Handle, Runtime},
    sync::{
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        oneshot, watch,
    },
    task::JoinSet,
    time::{sleep, sleep_until, timeout},
};
use uuid::Uuid;

use crate::{folder::Paths, memory::Notebook};

/// How long to wait before asking again for a list that the host couldn't give.
const RETRY_LIST: Duration = Duration::from_secs(3);

const LONGEST_STOP: Duration = Duration::from_millis(200);

#[derive(Clone, Debug, PartialEq)]
pub enum Connection {
    /// Nobody has answered since the app was started.
    Starting,
    Connected {
        /// It's another host than before, so replies that were being written are gone.
        restarted: bool,
    },
    /// It was there a moment ago. This is when something has arrived for the last time.
    Lost { since: Timestamp },
    /// No host can be reached, for this reason.
    NoHost(String),
}

/// Something about a host has changed.
pub enum Update {
    /// What was known about another device when the app was open the last time.
    Remembered {
        paths: Option<Paths>,
        sessions: Vec<SessionSummary>,
        trusted: Vec<String>,
        has_chats: bool,
    },
    /// Who has answered. [`Connection::Connected`] follows.
    Welcome(Box<Welcome>),
    Connection(Connection),
    Models(Vec<SessionModelInfo>),
    About(Box<HostState>),
    /// Which devices get in there. Only comes if somebody has asked for it.
    Guests(Box<DevicesState>),
    /// All automations there. The same goes for them.
    Automations(Box<AutomationState>),
    /// All sessions there are.
    Sessions(Vec<SessionSummary>),
    SessionAdded(Box<SessionSummary>),
    SessionRemoved(Uri),
    SessionChanged {
        session: Uri,
        changes: Box<PartialSessionSummary>,
    },
    /// The whole state of a session, for whoever has [subscribed](Link::subscribe) to it.
    Session {
        session: Uri,
        state: Box<SessionState>,
    },
    /// The same for a chat, and how it looks.
    Chat {
        chat: Uri,
        state: Box<ChatState>,
        document: Box<Document>,
    },
    /// In a session or a chat.
    Changed(Box<ActionEnvelope>),
    /// This session or this chat doesn't exist any more.
    Gone(Uri),
    /// The host can't show this at the moment, for this reason. It's asked again.
    Unavailable {
        channel: Uri,
        problem: String,
    },
    /// About extensions.
    Extensions(reader::Update),
    /// Everything that the host had said before it answered a request is here now, see
    /// [`Link::arrived`].
    Arrived(oneshot::Sender<()>),
}

/// The threads for all connections.
pub struct Engine {
    runtime: Runtime,
    connector: Connector,
}

impl Engine {
    pub fn start() -> io::Result<Self> {
        let runtime = runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("hosts")
            .enable_all()
            .build()?;
        let connector = Connector {
            runtime: runtime.handle().clone(),
            work: Arc::default(),
        };
        Ok(Self { runtime, connector })
    }

    /// For other work that has to wait for something.
    pub fn handle(&self) -> Handle {
        self.runtime.handle().clone()
    }

    pub fn connector(&self) -> Connector {
        self.connector.clone()
    }

    /// Ends all connections. Only waits for a moment, so that nobody talks to an app that's gone:
    /// Windows may take long to clean up after a program.
    pub fn stop(self) {
        let mut work = mem::take(&mut *self.connector.work());
        let end = self.runtime.spawn(async move {
            work.shutdown().await;
            pipe::settle().await;
        });
        let _ = wait_for(LONGEST_STOP, end);
        self.runtime.shutdown_timeout(LONGEST_STOP);
    }
}

/// Blocks until the work is done. Returns `None` if that takes longer than this, whatever all other
/// threads are doing.
pub fn wait_for<T>(longest: Duration, work: impl Future<Output = T>) -> Option<T> {
    let runtime = runtime::Builder::new_current_thread().enable_time().build();
    let done = async { timeout(longest, work).await };
    runtime.ok()?.block_on(done).ok()
}

/// Makes connections. They end with the [`Engine`]. It's cheap to clone.
#[derive(Clone)]
pub struct Connector {
    runtime: Handle,
    /// What the engine has to end. It can't rely on others for that: at the end of the window, GPUI
    /// doesn't let go of whoever has a [`Link`].
    work: Arc<Mutex<JoinSet<()>>>,
}

impl Connector {
    fn work(&self) -> MutexGuard<'_, JoinSet<()>> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) {
        let mut all = self.work();
        // Some have ended by themselves in the meantime.
        while all.try_join_next().is_some() {}
        all.spawn_on(work, &self.runtime);
    }

    /// Goes on trying for as long as somebody takes the updates. With a `notebook`, the app
    /// remembers what's there.
    pub fn connect(
        &self,
        options: Options,
        notebook: Option<Notebook>,
    ) -> (Link, UnboundedReceiver<Update>) {
        let (updates, received) = unbounded_channel();
        let (answered, answers) = unbounded_channel();
        let (client, events, connection) = Client::prepare(options);
        let follower = Follower {
            updates,
            root: None,
            models: Vec::new(),
            extensions: reader::Reader::default(),
            notebook,
        };
        let end = watch::Sender::new(false);
        let (mut connected, following) = (end.subscribe(), end.subscribe());
        self.spawn(async move {
            let is_over = async { connected.wait_for(|is_over| *is_over).await.is_ok() };
            tokio::select! {
                () = connection => {}
                true = is_over => {}
            }
        });
        let follow = follower.follow(client.clone(), events, answers);
        self.spawn(async move {
            follow.await;
            drop(following);
        });
        let link = Link(Some(There {
            client,
            tokio: self.runtime.clone(),
            answered,
            end: end.into(),
        }));
        (link, received)
    }
}

/// Talks to a host. It's cheap to clone.
///
/// Whatever somebody wants while there's no connection waits until there is one. All of this can
/// be awaited anywhere, but better not on the UI thread: a prompt with images takes a while to
/// write.
#[derive(Clone)]
pub struct Link(Option<There>);

#[derive(Clone)]
struct There {
    client: Client,
    tokio: Handle,
    answered: UnboundedSender<oneshot::Sender<()>>,
    /// Whether it's [over](Link::end). Whatever still runs for it listens to this.
    end: Arc<watch::Sender<bool>>,
}

impl Link {
    /// Leads to no host at all, for tests and for pictures of the window.
    pub fn to_nowhere() -> Self {
        Self(None)
    }

    async fn client(&self) -> &Client {
        match &self.0 {
            Some(there) => &there.client,
            None => pending().await,
        }
    }

    /// Runs something that needs Tokio, for example because it waits for a while. The threads of the
    /// window don't have that.
    pub async fn with_tokio<T>(&self, work: impl Future<Output = T>) -> T {
        let mut work = pin!(work);
        let handle = self.0.as_ref().map(|there| &there.tokio);
        poll_fn(|context| {
            let _here = handle.map(Handle::enter);
            work.as_mut().poll(context)
        })
        .await
    }

    /// Sends a request until it has an answer, so it has to be one that can be repeated.
    pub async fn request<R: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> Result<R, Failure> {
        self.client().await.request(method, params).await
    }

    /// See [`Client::request_now`].
    pub async fn request_now<R: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> Result<R, Failure> {
        self.client().await.request_now(method, params).await
    }

    /// Changes something in a session or a chat. Returns once the host has saved it.
    pub async fn dispatch(
        &self,
        channel: &str,
        action: &StateAction,
    ) -> Result<Dispatched, Failure> {
        self.client().await.dispatch(channel, action).await
    }

    /// See [`Client::add_file`].
    pub async fn add_file(&self, session: &str, path: &Path, id: Uuid) -> Result<Uri, String> {
        let adding = self.client().await.add_file(session, path, id);
        self.with_tokio(adding).await
    }

    /// Follows a session or a chat. For a chat, `turns` limits how many of its newest turns come
    /// at first.
    pub async fn subscribe(&self, channel: &str, turns: Option<u32>) -> Result<(), Failure> {
        self.client().await.subscribe(channel, turns).await
    }

    pub fn unsubscribe(&self, channel: &str) {
        if let Some(there) = &self.0 {
            there.client.unsubscribe(channel);
        }
    }

    /// See [`Client::look_again`].
    pub fn look_again(&self) {
        if let Some(there) = &self.0 {
            there.client.look_again();
        }
    }

    /// See [`Client::pause`].
    pub fn pause(&self, is_paused: bool) {
        if let Some(there) = &self.0 {
            there.client.pause(is_paused);
        }
    }

    /// Ends the connection although others may still have this link, because nobody wants anything from
    /// this host any more. Whatever waits for an answer gets [`Failure::Closed`]. Once the result is
    /// ready, nothing comes from there any more, and the [`Notebook`] writes nothing.
    pub fn end(&self) -> impl Future<Output = ()> + Send + use<> {
        let end = self.0.as_ref().map(|there| there.end.clone());
        if let Some(end) = &end {
            end.send_replace(true);
        }
        async move {
            if let Some(end) = end {
                end.closed().await;
            }
        }
    }

    /// Waits until the window has everything that the host has said so far. An answer takes another
    /// way than what's different because of it, so it can overtake that.
    pub async fn arrived(&self) {
        let (sender, arrived) = oneshot::channel();
        let there = self.0.as_ref();
        if there.is_some_and(|there| there.answered.send(sender).is_ok()) {
            // Without a window, there's nothing to wait for.
            let _ = arrived.await;
        }
    }
}

impl door::Host for Link {
    fn request(
        &self,
        method: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, Failure>> {
        let link = self.clone();
        Box::pin(async move {
            let answer = Self::request(&link, method, params).await;
            link.arrived().await;
            answer
        })
    }

    fn request_now(
        &self,
        method: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, Failure>> {
        let link = self.clone();
        Box::pin(async move {
            let answer = Self::request_now(&link, method, params).await;
            link.arrived().await;
            answer
        })
    }

    fn subscribe(&self, channel: Uri) -> BoxFuture<'static, Result<(), Failure>> {
        let link = self.clone();
        Box::pin(async move { Self::subscribe(&link, &channel, None).await })
    }

    fn unsubscribe(&self, channel: &str) {
        Self::unsubscribe(self, channel);
    }
}

type List = Result<ListSessionsResult, Failure>;

/// The list of all sessions while it's on its way.
#[derive(Default)]
struct Listing(Option<Pin<Box<dyn Future<Output = List> + Send>>>);

impl Listing {
    fn ask(&mut self, client: &Client, pause: Duration) {
        let client = client.clone();
        self.0 = Some(Box::pin(async move {
            sleep(pause).await;
            let params = json!({ "channel": ROOT_RESOURCE_URI });
            client.request("listSessions", params).await
        }));
    }

    /// Nothing gets lost if nobody waits until it's there.
    async fn arrives(&mut self) -> List {
        let Some(list) = &mut self.0 else {
            return pending().await;
        };
        let list = list.await;
        self.0 = None;
        list
    }

    /// Only if it's there already.
    fn take(&mut self) -> Option<List> {
        let mut context = Context::from_waker(Waker::noop());
        match self.0.as_mut()?.as_mut().poll(&mut context) {
            Poll::Ready(list) => {
                self.0 = None;
                Some(list)
            }
            Poll::Pending => None,
        }
    }
}

/// Turns what a host says into updates.
struct Follower {
    updates: UnboundedSender<Update>,
    root: Option<RootState>,
    models: Vec<SessionModelInfo>,
    extensions: reader::Reader,
    notebook: Option<Notebook>,
}

impl Follower {
    async fn follow(
        mut self,
        client: Client,
        mut events: UnboundedReceiver<Event>,
        mut answers: UnboundedReceiver<oneshot::Sender<()>>,
    ) {
        if let Some(notebook) = &mut self.notebook
            && let Some(memory) = notebook.open().await
        {
            let _ = self.updates.send(Update::Remembered {
                sessions: memory.sessions(),
                paths: memory.paths,
                trusted: memory.trusted,
                has_chats: memory.has_chats,
            });
        }
        let mut listing = Listing::default();
        while !self.updates.is_closed() {
            let due = self.notebook.as_ref().and_then(Notebook::due);
            let event = tokio::select! {
                biased;
                list = listing.arrives() => {
                    self.take_list(list, &mut listing, &client);
                    continue;
                }
                event = events.recv() => event,
                Some(arrived) = answers.recv() => {
                    // What came before the answer is here already, but maybe only since a moment.
                    while let Ok(event) = events.try_recv() {
                        self.hear(event, &mut listing, &client);
                    }
                    self.tell(Update::Arrived(arrived));
                    continue;
                }
                () = at(due) => {
                    if let Some(notebook) = &mut self.notebook {
                        notebook.save().await;
                    }
                    continue;
                }
            };
            let Some(event) = event else { return };
            self.hear(event, &mut listing, &client);
        }
    }

    fn hear(&mut self, event: Event, listing: &mut Listing, client: &Client) {
        // If both are there now, the event is newer: the host has said it after the list.
        if let Some(list) = listing.take() {
            self.take_list(list, listing, client);
        }
        if let Event::Connected { .. } = event {
            // While there was no connection, nobody has told us about other sessions.
            listing.ask(client, Duration::ZERO);
        }
        self.take(event);
    }

    fn tell(&mut self, update: Update) {
        if let Some(notebook) = &mut self.notebook {
            notebook.note(&update);
        }
        let _ = self.updates.send(update);
    }

    fn take_list(&mut self, list: List, listing: &mut Listing, client: &Client) {
        match list {
            Ok(list) => self.tell(Update::Sessions(list.items)),
            Err(problem) => {
                tracing::warn!("the host can't list its sessions: {problem}");
                listing.ask(client, RETRY_LIST);
            }
        }
    }

    fn take(&mut self, event: Event) {
        let update = match event {
            Event::Connected { host, restarted } => {
                self.extensions.connected();
                self.tell(Update::Welcome(host));
                Update::Connection(Connection::Connected { restarted })
            }
            Event::Lost { since } => Update::Connection(Connection::Lost {
                since: since.try_into().unwrap_or_else(|_| Timestamp::now()),
            }),
            Event::NoHost(problem) => Update::Connection(Connection::NoHost(problem)),
            Event::State(snapshot) => return self.take_state(snapshot),
            // The one who has sent it hears about it.
            Event::Changed(change) if change.rejection_reason.is_some() => return,
            Event::Changed(change) if change.channel == ROOT_RESOURCE_URI => {
                let Some(root) = &mut self.root else { return };
                apply_action_to_root(root, &change.action);
                return self.tell_models();
            }
            Event::Changed(change) if change.channel == extension::HOST => {
                let Some(about) = HostState::from_action(&change.action) else {
                    return;
                };
                Update::About(about.into())
            }
            Event::Changed(change) if change.channel == DEVICES => {
                let Some(guests) = DevicesState::from_action(&change.action) else {
                    return;
                };
                Update::Guests(guests.into())
            }
            Event::Changed(change) if reader::is_ours(&change.channel) => {
                match self.extensions.action(&change.channel, &change.action) {
                    Some(update) => Update::Extensions(update),
                    None => return,
                }
            }
            Event::Changed(change) => Update::Changed(change),
            Event::Gone(channel) if reader::is_ours(&channel) => {
                let problem = "This panel isn't there any more.".to_owned();
                Update::Extensions(reader::Update::Trouble { channel, problem })
            }
            Event::Gone(channel) => Update::Gone(channel),
            Event::Unavailable { channel, problem } if reader::is_ours(&channel) => {
                Update::Extensions(reader::Update::Trouble { channel, problem })
            }
            Event::Unavailable { channel, problem } => Update::Unavailable { channel, problem },
            Event::SessionAdded(summary) => Update::SessionAdded(summary.into()),
            Event::SessionRemoved(session) => Update::SessionRemoved(session),
            Event::SessionChanged { session, changes } => Update::SessionChanged {
                session,
                changes: changes.into(),
            },
        };
        self.tell(update);
    }

    fn take_state(&mut self, snapshot: Snapshot) {
        let channel = snapshot.resource;
        match snapshot.state {
            SnapshotState::Root(root) => {
                self.root = Some(*root);
                self.tell_models();
            }
            SnapshotState::Session(state) => self.tell(Update::Session {
                session: channel,
                state,
            }),
            SnapshotState::Chat(state) => {
                let document = Document::new(&state).into();
                self.tell(Update::Chat {
                    chat: channel,
                    state,
                    document,
                });
            }
            SnapshotState::Automations(state) => self.tell(Update::Automations(state)),
            SnapshotState::Unknown(state) if reader::is_ours(&channel) => {
                if let Some(update) = self.extensions.state(&channel, state) {
                    self.tell(Update::Extensions(update));
                }
            }
            SnapshotState::Unknown(state) if channel == extension::HOST => {
                match serde_json::from_value::<HostState>(state) {
                    Ok(about) => self.tell(Update::About(about.into())),
                    Err(error) => tracing::warn!("the host says strange things: {error}"),
                }
            }
            SnapshotState::Unknown(state) if channel == DEVICES => {
                match serde_json::from_value::<DevicesState>(state) {
                    Ok(guests) => self.tell(Update::Guests(guests.into())),
                    Err(error) => tracing::warn!("the host says strange things: {error}"),
                }
            }
            _ => {}
        }
    }

    fn tell_models(&mut self) {
        let agent = self.root.as_ref().and_then(|root| root.agents.first());
        let models = agent.map_or(&[][..], |agent| &agent.models);
        if self.models != models {
            self.models = models.to_vec();
            self.tell(Update::Models(self.models.clone()));
        }
    }
}

async fn at(time: Option<Instant>) {
    match time {
        Some(time) => sleep_until(time.into()).await,
        None => pending().await,
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use sepulkit_link::{
        client::{Patience, Target},
        place::Place,
    };

    use super::*;

    /// Otherwise, they couldn't be made on another thread than the one of the window.
    #[test]
    fn updates_can_go_to_another_thread() {
        fn can_go<T: Send>() {}
        can_go::<Update>();
        can_go::<Link>();
    }

    /// There's no host in this folder.
    fn alone(folder: &Path) -> Options {
        Options {
            to: Target::Here {
                place: Place::new(folder).unwrap(),
                host: None,
            },
            name: "a test".into(),
            version: "1".into(),
            patience: Patience::HERE,
        }
    }

    /// Otherwise, a phone would go on looking for a device that the user has forgotten.
    #[test]
    fn a_link_can_end_while_somebody_waits_for_an_answer() {
        let engine = Engine::start().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let options = alone(folder.path());
        let (link, mut updates) = engine.connector().connect(options, None);
        let waiting = link.clone();
        let request = async move { waiting.request::<Value>("ping", json!({})).await };
        let request = engine.handle().spawn(request);
        let end = async {
            sleep(Duration::from_millis(50)).await;
            assert!(!request.is_finished());
            link.end().await;
            while updates.recv().await.is_some() {}
            request.await.unwrap()
        };
        let answer = async { timeout(RETRY_LIST, end).await };
        let answer = engine.runtime.block_on(answer);
        assert!(matches!(answer, Ok(Err(Failure::Closed))));
    }

    #[test]
    fn the_threads_of_the_window_can_wait_too() {
        let engine = Engine::start().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let options = alone(folder.path());
        let (link, _updates) = engine.connector().connect(options, None);
        // Without Tokio, this would panic.
        let wait = link.with_tokio(async { sleep(RETRY_LIST).await });
        assert_eq!(wait.now_or_never(), None);
    }
}
