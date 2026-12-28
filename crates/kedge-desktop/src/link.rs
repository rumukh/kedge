//! The connections to hosts.
//!
//! They live on threads of their own. A [`Link`] passes on what the user wants. What a host says
//! comes back as [`Update`]s, in the order in which it happened. Whatever takes time about them is
//! done before they reach the window, such as laying out a long chat.

use std::{
    future::{Future, pending},
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Waker},
    time::Duration,
};

use ahp::reducers::apply_action_to_root;
use ahp_types::{
    actions::{ActionEnvelope, StateAction},
    commands::ListSessionsResult,
    common::{ROOT_RESOURCE_URI, Uri},
    notifications::PartialSessionSummary,
    state::{
        ChatState, RootState, SessionModelInfo, SessionState, SessionSummary, Snapshot,
        SnapshotState,
    },
};
use futures_util::future::BoxFuture;
use kedge_link::{
    client::{Client, Event, Failure, Options},
    extension::{self, Dispatched, HostState},
};
use kedge_panels::{door, reader};
use kedge_transcript::document::Document;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::{
    runtime::{self, Runtime},
    sync::{
        Notify,
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        oneshot, watch,
    },
    time::sleep,
};

/// How long to wait before trying to reach a host again.
const RETRY: Duration = Duration::from_secs(1);

/// The same for a list that the host couldn't give.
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
    /// It was there a moment ago.
    Lost,
    /// No host can be reached, for this reason.
    NoHost(String),
}

/// Something about a host has changed.
pub enum Update {
    Connection(Connection),
    Models(Vec<SessionModelInfo>),
    About(Box<HostState>),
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
}

impl Engine {
    pub fn start() -> io::Result<Self> {
        let runtime = runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("hosts")
            .enable_all()
            .build()?;
        Ok(Self { runtime })
    }

    pub fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) {
        self.runtime.spawn(work);
    }

    /// Ends all connections. Only waits for a moment, so that nobody talks to an app that's gone:
    /// Windows may take long to clean up after a program.
    pub fn stop(self) {
        self.runtime.shutdown_timeout(LONGEST_STOP);
    }

    /// Goes on trying for as long as somebody takes the updates.
    pub fn connect(&self, options: Options) -> (Link, UnboundedReceiver<Update>) {
        let (updates, received) = unbounded_channel();
        let (sender, client) = watch::channel(None);
        let again = Arc::new(Notify::new());
        let (answered, answers) = unbounded_channel();
        let follower = Follower {
            updates,
            root: None,
            models: Vec::new(),
            extensions: reader::Reader::default(),
        };
        let connect = follower.follow(options, sender, again.clone(), answers);
        self.runtime.spawn(connect);
        let link = Link {
            client,
            again,
            answered,
        };
        (link, received)
    }
}

/// Talks to a host. It's cheap to clone.
///
/// Whatever somebody wants while there's no connection waits until there is one. All of this can
/// be awaited anywhere, but better not on the UI thread: a prompt with images takes a while to
/// write.
#[derive(Clone)]
pub struct Link {
    client: watch::Receiver<Option<Client>>,
    again: Arc<Notify>,
    answered: UnboundedSender<oneshot::Sender<()>>,
}

impl Link {
    /// Leads to no host at all, for tests and for pictures of the window.
    pub fn to_nowhere() -> Self {
        let (sender, client) = watch::channel(None);
        // Without it, everybody would hear that the connection was closed.
        std::mem::forget(sender);
        Self {
            client,
            again: Arc::default(),
            answered: unbounded_channel().0,
        }
    }

    async fn client(&self) -> Result<Client, Failure> {
        let mut client = self.client.clone();
        let there = client.wait_for(Option::is_some).await;
        let client = there.map_err(|_| Failure::Closed)?.clone();
        client.ok_or(Failure::Closed)
    }

    /// Sends a request until it has an answer, so it has to be one that can be repeated.
    pub async fn request<R: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> Result<R, Failure> {
        self.client().await?.request(method, params).await
    }

    /// Changes something in a session or a chat. Returns once the host has saved it.
    pub async fn dispatch(
        &self,
        channel: &str,
        action: &StateAction,
    ) -> Result<Dispatched, Failure> {
        self.client().await?.dispatch(channel, action).await
    }

    /// Follows a session or a chat. For a chat, `turns` limits how many of its newest turns come
    /// at first.
    pub async fn subscribe(&self, channel: &str, turns: Option<u32>) -> Result<(), Failure> {
        self.client().await?.subscribe(channel, turns).await
    }

    pub fn unsubscribe(&self, channel: &str) {
        if let Some(client) = &*self.client.borrow() {
            client.unsubscribe(channel);
        }
    }

    /// Waits until the window has everything that the host has said so far. An answer takes another
    /// way than what's different because of it, so it can overtake that.
    async fn arrived(&self) {
        let (sender, arrived) = oneshot::channel();
        if self.answered.send(sender).is_ok() {
            // Without a window, there's nothing to wait for.
            let _ = arrived.await;
        }
    }

    /// Doesn't wait any longer before trying again to reach a host.
    pub fn try_again(&self) {
        self.again.notify_waiters();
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
}

impl Follower {
    async fn follow(
        mut self,
        options: Options,
        there: watch::Sender<Option<Client>>,
        again: Arc<Notify>,
        mut answers: UnboundedReceiver<oneshot::Sender<()>>,
    ) {
        let (client, mut events) = loop {
            match Client::connect(options.clone()).await {
                Ok(connected) => break connected,
                Err(problem) => self.tell(Update::Connection(Connection::NoHost(problem))),
            }
            if self.updates.is_closed() {
                return;
            }
            tokio::select! {
                () = sleep(RETRY) => {}
                () = again.notified() => {}
            }
        };
        there.send_replace(Some(client.clone()));
        let mut listing = Listing::default();
        while !self.updates.is_closed() {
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

    fn tell(&self, update: Update) {
        let _ = self.updates.send(update);
    }

    fn take_list(&self, list: List, listing: &mut Listing, client: &Client) {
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
            Event::Connected { restarted, .. } => {
                self.extensions.connected();
                Update::Connection(Connection::Connected { restarted })
            }
            Event::Lost { .. } => Update::Connection(Connection::Lost),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Otherwise, they couldn't be made on another thread than the one of the window.
    #[test]
    fn updates_can_go_to_another_thread() {
        fn can_go<T: Send>() {}
        can_go::<Update>();
        can_go::<Link>();
    }
}
