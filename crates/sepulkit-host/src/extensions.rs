//! Connects extensions with the rest of the host: clients see and use them, and they have their say
//! in the loop of an agent. What they are and how they run is in [`sepulkit_extensions`].

use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak},
    time::Duration,
};

use ahp_types::{
    errors::ahp_error_codes as ahp,
    state::{Snapshot, SnapshotState},
};
use futures_util::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use sepulkit_core::{
    agent::{DoneCall, Matter, Moment, NoteReason, Work},
    id::{GrantId, SessionId},
    message::{Author as By, Part, UserMessage},
    time::Timestamp,
    tool::{CallCheck, Workplace},
};
use sepulkit_extensions::{
    Cost, Extensions as All, HAS_PLAIN_SECRETS, News, PanelKey, Place, Programs, Published,
    Suggestion, Trouble, called_tool,
};
use sepulkit_link::{
    extensions::{
        self as link, AboutExtension, Author, ChangeExtension, ChangedTo, CommandDone,
        ExtensionChange, ExtensionLog, ExtensionSource, ExtensionVersions, ExtensionsState,
        HookName, Panel, PanelEvent, PanelState, PublishExtension, PublishResult, Render, Rendered,
        RunCommand, SetSecret, ShowRows, Suggested, panel_changed,
    },
    files,
};
use sepulkit_store::{Store, StoreError};
use sepulkit_tools::Access;
use serde::Serialize;
use serde_json::{Value, json, value::RawValue};
use tokio::{runtime::Handle, sync::oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    costs::Costs,
    host::Host,
    hub::{ConnectionId, Hub, Place as Seat, Reply},
    names::{self, Channel},
    prompts,
    rpc::{self, Fault},
    session::{Answer, Job, Subscriber, summary},
    shared::Shown,
};

/// In bytes. An agent reads it before it goes on, so an extension shouldn't tell it stories.
const LONGEST_NOTE: usize = 8_000;

/// Of how many requests that must happen only once the host remembers the results.
const RESULTS: usize = 1_000;
/// And of how many that they're done. A client that repeats one comes back within minutes.
const REQUESTS: usize = 100_000;

pub struct Extensions {
    pub all: All,
    outlet: Arc<Outlet>,
    shown: Shown,
    once: Once,
    returning: Returning,
}

/// What it takes to have extensions, except for what every host has.
pub struct Parts {
    pub programs: Programs,
    pub access: Access,
    /// See [`sepulkit_extensions::Parts::are_off`].
    pub are_off: bool,
    pub linger: Duration,
}

impl Extensions {
    /// Nothing starts here, so no extension can keep the host from starting.
    pub fn new(
        store: &Store,
        folder: &Path,
        hub: Arc<Hub>,
        work: Handle,
        parts: Parts,
    ) -> Result<Self, StoreError> {
        let store = store.extensions()?;
        let problem = store.problem().map(str::to_owned);
        let outlet = Arc::new(Outlet {
            hub,
            host: OnceLock::new(),
            names: Mutex::default(),
            costs: Costs::default(),
        });
        let all = All::new(sepulkit_extensions::Parts {
            store,
            folder: folder.to_owned(),
            programs: parts.programs,
            access: parts.access,
            host: outlet.clone(),
            runtime: work,
            linger: parts.linger,
            are_off: parts.are_off,
        });
        let extensions = all.list();
        Ok(Self {
            all,
            outlet,
            shown: Shown::new(ExtensionsState {
                extensions,
                problem,
                has_plain_secrets: HAS_PLAIN_SECRETS,
            }),
            once: Once::default(),
            returning: Returning::default(),
        })
    }

    /// From now on, extensions can reach sessions.
    pub fn connect(&self, host: &Arc<Host>) {
        let _ = self.outlet.host.set(Arc::downgrade(host));
    }

    /// Lets a client follow the list of all extensions.
    pub fn attach(&self, hub: &Arc<Hub>, connection: ConnectionId) -> Option<(Snapshot, Seat)> {
        self.shown.attach(hub, connection)
    }

    /// See [`Costs::grow`].
    pub fn costs_grow(&self, session: SessionId) {
        self.outlet.costs.grow(session);
    }

    /// The session doesn't exist any more. Blocks for some milliseconds.
    pub fn forget_session(&self, hub: &Hub, name: &str) {
        let session = names::session_id(name);
        self.all.forget_session(session);
        for channel in hub.channels_below(link::PANEL) {
            if Panel::parse(&channel).is_some_and(|panel| panel.session == name) {
                hub.close(&channel);
            }
        }
        self.outlet.names().remove(&session);
    }
}

/// Where extensions reach the host.
struct Outlet {
    hub: Arc<Hub>,
    /// It only comes into being when there are extensions.
    host: OnceLock<Weak<Host>>,
    /// The names of sessions with panels that somebody has seen. Their channels have these names.
    names: Mutex<HashMap<SessionId, String>>,
    costs: Costs,
}

impl Outlet {
    fn host(&self) -> Option<Arc<Host>> {
        self.host.get()?.upgrade()
    }

    fn names(&self) -> MutexGuard<'_, HashMap<SessionId, String>> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl sepulkit_extensions::Host for Outlet {
    fn changed(&self) {
        if let Some(host) = self.host() {
            let list = || host.extensions.all.list();
            host.extensions.shown.update(&host.hub, list);
        }
    }

    fn panel(&self, key: &PanelKey, state: &PanelState) {
        let channel = {
            let names = self.names();
            let Some(session) = names.get(&key.session) else {
                return;
            };
            uri(key, session)
        };
        self.hub.publish_state(&channel, &panel_changed(state));
    }

    fn prompt(
        &self,
        session: SessionId,
        extension: &str,
        text: String,
        by: Option<GrantId>,
    ) -> BoxFuture<'static, Result<(), String>> {
        let (answer, sent) = oneshot::channel();
        if let Some(host) = self.host() {
            let prompt = prompts::from_extension(extension, &host.hidden.hide(&text));
            let answer = Answer::Extension(answer);
            let job = Job::Prompt { prompt, answer }.by(by);
            host.sessions.send(&host, session, job);
        }
        let ending = || Err("The host is about to end, so the prompt may be lost.".into());
        async move { sent.await.unwrap_or_else(|_| ending()) }.boxed()
    }

    fn suggest(&self, session: SessionId, suggestion: Suggestion) {
        let Some(host) = self.host() else { return };
        let summary = host.sessions.summary(session);
        let uri = || names::session_uri(&session.to_string());
        let session = summary.map_or_else(uri, |summary| summary.resource);
        let suggested = match suggestion {
            Suggestion::Theme { extension, theme } => Suggested {
                session,
                extension,
                theme: Some(theme),
                panel: None,
            },
            Suggestion::Panel { extension, panel } => Suggested {
                session,
                extension,
                theme: None,
                panel: Some(panel),
            },
        };
        host.extensions.shown.suggest(&host.hub, &suggested);
    }

    fn title(&self, session: SessionId) -> Option<String> {
        let summary = self.host()?.sessions.summary(session)?;
        Some(summary.title).filter(|title| !title.is_empty())
    }

    fn project(&self, session: SessionId) -> Option<PathBuf> {
        let host = self.host()?;
        let open = host.sessions.summary(session);
        let summary = open.or_else(|| summary::of_closed(&host, session));
        files::path(&summary?.project?.uri)
    }

    fn costs(&self, since: Timestamp) -> Result<Vec<Cost>, String> {
        let host = self.host().ok_or("The host is about to end.")?;
        let costs = self.costs.since(&host.store, &host.chats, since);
        costs.map_err(|error| format!("Sepulkit can't find out what agents have cost: {error}"))
    }

    fn running_changed(&self, session: SessionId) {
        let Some(host) = self.host() else { return };
        let is_told = host.sessions.tell(session, Job::RunningChanged);
        // The user has to see what runs, also if nobody has opened the session yet.
        if !is_told && !host.extensions.all.running(session).is_empty() {
            host.sessions.send(&host, session, Job::RunningChanged);
        }
    }
}

/// A panel, and a client that has come back to it.
type Visit = (ConnectionId, PanelKey);

/// Clients that have come back don't know the newest state of a panel yet, and that comes first. So whatever
/// they do there waits in the queue of the session. What comes after that must not overtake it, so it waits,
/// too, until nothing of theirs is in there any more.
#[derive(Clone, Default)]
struct Returning(Arc<Mutex<HashMap<Visit, usize>>>);

/// Something of a client is in the queue for as long as this is there.
struct Queued(Returning, Visit);

impl Returning {
    fn lock(&self) -> MutexGuard<'_, HashMap<Visit, usize>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn come_back(&self, visit: Visit) -> Queued {
        *self.lock().entry(visit.clone()).or_default() += 1;
        Queued(self.clone(), visit)
    }

    /// `None` if there's nothing that this has to wait for.
    fn queue(&self, visit: Visit) -> Option<Queued> {
        *self.lock().get_mut(&visit)? += 1;
        Some(Queued(self.clone(), visit))
    }
}

impl Drop for Queued {
    fn drop(&mut self) {
        let mut all = self.0.lock();
        if let Some(count) = all.get_mut(&self.1) {
            *count -= 1;
            if *count == 0 {
                all.remove(&self.1);
            }
        }
    }
}

/// Requests that a client repeats after a lost connection, although they must happen only once.
#[derive(Default)]
struct Once(Mutex<Requests>);

type Done = Shared<BoxFuture<'static, Result<Value, Fault>>>;

#[derive(Default)]
struct Requests {
    /// `None` if it's over, and too long ago for its result.
    known: HashMap<Uuid, Option<Done>>,
    /// In the order in which they came.
    order: VecDeque<Uuid>,
    /// How many of the first ones have no result any more.
    without_result: usize,
}

impl Requests {
    fn add(&mut self, id: Uuid, done: Done) {
        self.known.insert(id, Some(done));
        self.order.push_back(id);
        while self.order.len() - self.without_result > RESULTS {
            let is_over = |done: &Option<Done>| done.as_ref().is_none_or(|it| it.peek().is_some());
            match self.known.get_mut(&self.order[self.without_result]) {
                Some(done) if is_over(done) => *done = None,
                // One that still runs is never forgotten.
                _ => break,
            }
            self.without_result += 1;
        }
        while self.order.len() > REQUESTS && self.without_result > 0 {
            self.without_result -= 1;
            if let Some(oldest) = self.order.pop_front() {
                self.known.remove(&oldest);
            }
        }
    }
}

impl Once {
    /// `start` has to begin the work before it returns, so that everything happens in order. It
    /// goes on even if nobody waits for it any more.
    fn run<R: Serialize + 'static>(
        &self,
        work: &Handle,
        id: Uuid,
        start: impl FnOnce() -> BoxFuture<'static, Result<R, Fault>>,
    ) -> Done {
        let mut requests = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(done) = requests.known.get(&id) {
            let too_late = || {
                let fault = "This was already done, but so long ago that the result is gone.";
                futures_util::future::ready(Err(Fault::internal(fault)))
                    .boxed()
                    .shared()
            };
            return done.clone().unwrap_or_else(too_late);
        }
        let done = start().map(|done| Ok(serde_json::to_value(done?).unwrap_or_default()));
        let done = done.boxed().shared();
        requests.add(id, done.clone());
        work.spawn(done.clone());
        done
    }
}

// --- What clients want

fn uri(key: &PanelKey, session: &str) -> String {
    let panel = Panel {
        extension: &key.extension,
        panel: &key.panel,
        session,
    };
    panel.uri()
}

fn key(panel: Panel<'_>) -> PanelKey {
    PanelKey {
        session: names::session_id(panel.session),
        extension: panel.extension.to_owned(),
        panel: panel.panel.to_owned(),
    }
}

/// Shows a panel to a client from now on.
pub fn subscribe(host: &Arc<Host>, connection: ConnectionId, panel: Panel<'_>, to: Subscriber) {
    let (here, key, channel) = (host.clone(), key(panel), panel.uri());
    let names = &host.extensions.outlet;
    names.names().insert(key.session, panel.session.to_owned());
    with_place(host, key.session, move |place| {
        let place = match place {
            Ok(place) => place,
            Err(fault) => return to.refuse(fault),
        };
        let extensions = &here.extensions.all;
        let shown = extensions.show(key.clone(), place, connection, |state| {
            let seat = here.hub.attach(connection, &channel)?;
            let snapshot = Snapshot {
                resource: channel.clone(),
                state: SnapshotState::Unknown(serde_json::to_value(state).unwrap_or_default()),
                from_seq: i64::try_from(seat.number).unwrap_or(i64::MAX),
            };
            Some((snapshot, seat))
        });
        match shown {
            Ok(Some((snapshot, seat))) => to.send(snapshot, seat),
            // The client has gone in the meantime.
            Ok(None) => extensions.hide(&key, connection),
            Err(problem) => to.refuse(Fault::new(ahp::NOT_FOUND, problem)),
        }
    });
}

/// The same for a client that has come back. It still knows an older state.
pub fn subscribe_again(host: &Arc<Host>, connection: ConnectionId, panel: Panel<'_>) {
    let (here, key, channel) = (host.clone(), key(panel), panel.uri());
    let queued = host
        .extensions
        .returning
        .come_back((connection, key.clone()));
    with_place(host, key.session, move |place| {
        let _queued = queued;
        let catch_up = |state: &PanelState| {
            here.hub
                .catch_up(connection, &channel, &panel_changed(state))
        };
        let extensions = &here.extensions.all;
        match place {
            Ok(place) => {
                if !extensions.show_again(key.clone(), place, connection, catch_up) {
                    extensions.hide(&key, connection);
                }
            }
            Err(fault) => {
                catch_up(&PanelState {
                    extension: key.extension,
                    panel: key.panel,
                    problem: Some(fault.message),
                    ..PanelState::default()
                });
            }
        }
    });
}

pub fn unsubscribe(host: &Arc<Host>, connection: ConnectionId, panel: Panel<'_>) {
    let (here, key, channel) = (host.clone(), key(panel), panel.uri());
    let session = key.session;
    let leave = move || {
        here.hub.detach(connection, &channel);
        here.extensions.all.hide(&key, connection);
    };
    // It may still be on its way in.
    let job = Job::Then(Box::new(leave.clone()));
    if !host.sessions.tell(session, job) {
        leave();
    }
}

/// Finds out where a session works. `work` mustn't block.
fn with_place(
    host: &Arc<Host>,
    session: SessionId,
    work: impl FnOnce(Result<Place, Fault>) + Send + 'static,
) {
    let job = Job::Where(Box::new(work));
    host.sessions.send(host, session, job);
}

/// If the user has to be asked first, the client gets what it has to send back.
fn fault(trouble: Trouble) -> Fault {
    let fault = Fault::internal(trouble.to_string());
    match trouble {
        Trouble::AskFirst(confirmation) => Fault {
            data: Some(json!(confirmation)),
            ..fault
        },
        _ => fault,
    }
}

/// Does what a request wants, if it's about extensions. Returns false if it isn't. If it's from
/// another `device`, that's the right with which it does this, and what fires when that's gone.
pub fn pass_on(
    host: &Arc<Host>,
    connection: ConnectionId,
    device: Option<(GrantId, CancellationToken)>,
    method: &str,
    params: &RawValue,
    reply: &mut Option<Reply>,
) -> Result<bool, Fault> {
    let (here, all) = (host.clone(), &host.extensions.all);
    let by = device.as_ref().map(|(grant, _)| *grant);
    let all = match device {
        Some((grant, revoked)) => all.for_device(grant, revoked),
        None => all.clone(),
    };
    match method {
        link::SHOW_ROWS => {
            let ShowRows { channel, rows } = rpc::params(params)?;
            let key = panel_key(&channel)?;
            if let Some(reply) = reply.take() {
                let session = key.session;
                let show = move || {
                    let done = all.show_rows(&key, connection, rows);
                    reply.send(done.map_err(Fault::invalid));
                };
                // The panel may still be on its way.
                let job = Job::Then(Box::new(show));
                host.sessions.send(host, session, job);
            }
        }
        link::PANEL_EVENT => {
            let PanelEvent {
                id,
                channel,
                event,
                confirmed,
            } = rpc::params(params)?;
            let key = panel_key(&channel)?;
            let (session, mut reply) = (key.session, reply.take());
            let queued = host.extensions.returning.queue((connection, key.clone()));
            let begin = move || {
                answer_once(&here, &mut reply, id, || {
                    let done = all.event(&key, event, confirmed);
                    done.map(|done| done.map_err(fault)).boxed()
                });
            };
            match queued {
                // It may ask for something once more, and what has changed since comes before the
                // answer to that.
                Some(queued) => {
                    let begin = move || {
                        begin();
                        drop(queued);
                    };
                    let job = Job::Then(Box::new(begin));
                    host.sessions.send(host, session, job);
                }
                None => begin(),
            }
        }
        link::RUN_COMMAND => {
            let params: RunCommand = rpc::params(params)?;
            in_session(
                host,
                &params.channel.clone(),
                by,
                reply,
                move |place, mut reply| {
                    answer_once(&here, &mut reply, params.id, || {
                        let RunCommand {
                            extension,
                            command,
                            text,
                            confirmed,
                            ..
                        } = params;
                        let done = all.run_command(&extension, &command, &text, &place, confirmed);
                        let done = done.map(|done| {
                            Ok(CommandDone {
                                text: done.map_err(fault)?,
                            })
                        });
                        done.boxed()
                    });
                },
            )?;
        }
        link::RENDER => {
            let params: Render = rpc::params(params)?;
            in_session(
                host,
                &params.channel.clone(),
                by,
                reply,
                move |place, mut reply| {
                    answer(&here, &mut reply, async move {
                        let tree = all.render(&params.language, &params.code, &place).await;
                        Ok(Rendered { tree })
                    });
                },
            )?;
        }
        link::PUBLISH_EXTENSION => {
            let params: PublishExtension = rpc::params(params)?;
            answer_once(host, reply, params.id, || {
                async move { publish(&here, &all, params, by).await }.boxed()
            });
        }
        link::CHANGE_EXTENSION => {
            let params: ChangeExtension = rpc::params(params)?;
            answer_once(host, reply, params.id, || {
                async move { change(&all, params).await }.boxed()
            });
        }
        link::SET_SECRET => {
            let params: SetSecret = rpc::params(params)?;
            answer_once(host, reply, params.id, || {
                let set = async move {
                    let (name, secret) = (&params.extension, &params.secret);
                    let server = params.server.as_deref();
                    let set = all.set_secret(name, secret, server, params.value);
                    set.await.map_err(Fault::invalid)
                };
                set.boxed()
            });
        }
        link::EXTENSION_VERSIONS => {
            let AboutExtension { extension, .. } = rpc::params(params)?;
            answer(host, reply, async move {
                let versions = all.versions(&extension).await.map_err(Fault::invalid)?;
                Ok(ExtensionVersions { versions })
            });
        }
        link::EXTENSION_SOURCE => {
            let params: AboutExtension = rpc::params(params)?;
            answer(host, reply, async move {
                let source = all.source(&params.extension, params.version).await;
                let source = source.map_err(Fault::invalid)?;
                Ok(ExtensionSource { source })
            });
        }
        link::EXTENSION_LOG => {
            let AboutExtension { extension, .. } = rpc::params(params)?;
            answer(host, reply, async move {
                let lines = all.log(&extension);
                Ok(ExtensionLog { lines })
            });
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn panel_key(channel: &str) -> Result<PanelKey, Fault> {
    match Channel::parse(channel) {
        Some(Channel::Panel(panel)) => Ok(key(panel)),
        _ => Err(Fault::invalid(format!(
            "This isn't the channel of a panel: {channel}"
        ))),
    }
}

/// Does something in the session with this channel, or in the one of this chat.
fn in_session(
    host: &Arc<Host>,
    channel: &str,
    by: Option<GrantId>,
    reply: &mut Option<Reply>,
    work: impl FnOnce(Place, Option<Reply>) + Send + 'static,
) -> Result<(), Fault> {
    let session = match Channel::parse(channel) {
        Some(Channel::Session(name) | Channel::Chat(name)) => names::session_id(name),
        _ => {
            return Err(Fault::invalid(format!(
                "This isn't the channel of a session: {channel}"
            )));
        }
    };
    let reply = reply.take();
    let work = move |place| match (place, reply) {
        (Ok(place), reply) => work(place, reply),
        (Err(fault), Some(reply)) => reply.send(Err::<(), _>(fault)),
        (Err(_), None) => {}
    };
    let job = Job::Where(Box::new(work)).by(by);
    host.sessions.send(host, session, job);
    Ok(())
}

fn answer<R: Serialize>(
    host: &Host,
    reply: &mut Option<Reply>,
    answer: impl Future<Output = Result<R, Fault>> + Send + 'static,
) {
    if let Some(reply) = reply.take() {
        host.work.spawn(async move { reply.send(answer.await) });
    }
}

fn answer_once<R: Serialize + 'static>(
    host: &Host,
    reply: &mut Option<Reply>,
    id: Uuid,
    start: impl FnOnce() -> BoxFuture<'static, Result<R, Fault>>,
) {
    let done = host.extensions.once.run(&host.work, id, start);
    answer(host, reply, done);
}

/// For the user. Agents have the tool `ext`.
async fn publish(
    host: &Host,
    all: &All,
    params: PublishExtension,
    by: Option<GrantId>,
) -> Result<PublishResult, Fault> {
    let file = params.file.as_deref().unwrap_or("extension.ts");
    let prepared = match all.prepare(&params.source, file).await {
        Ok(prepared) => prepared,
        Err(unfit) => {
            let problems = unfit.problems;
            return Ok(PublishResult::Problems { problems });
        }
    };
    let extension = prepared.manifest.name.clone();
    let newest = version_of(all, &extension).map(|(_, newest)| newest);
    if let Some(newest) = newest.filter(|newest| params.replaces != Some(*newest)) {
        return Ok(PublishResult::Conflict { extension, newest });
    }
    if let Some(question) = all.ask(&prepared).await
        && params.approved.as_ref() != Some(&question.fingerprint)
    {
        return Ok(PublishResult::Question(question));
    }
    // Preparing it takes a while.
    host.devices.check(by)?;
    let (author, change) = (Author::default(), &params.change);
    let published = all.publish(&prepared, &author, change, newest);
    Ok(match published.await.map_err(Fault::internal)? {
        Published::Version(version) => PublishResult::Published { extension, version },
        Published::Conflict { newest } => PublishResult::Conflict { extension, newest },
    })
}

async fn change(all: &All, params: ChangeExtension) -> Result<ChangedTo, Fault> {
    let name = &params.extension;
    let done = match params.change {
        ExtensionChange::Undo => all.go_to(name, None, params.seen).await.map(drop),
        ExtensionChange::Version(version) => {
            let done = all.go_to(name, Some(version), params.seen).await;
            done.map(drop)
        }
        ExtensionChange::TurnOff => all.turn_off(name).await,
        ExtensionChange::TurnOn => all.turn_on(name).await,
        ExtensionChange::Remove => all.remove(name).await,
    };
    done.map_err(Fault::invalid)?;
    let version = version_of(all, name).map(|(version, _)| version);
    Ok(ChangedTo { version })
}

/// The version that counts, and the newest one.
fn version_of(all: &All, name: &str) -> Option<(u32, u32)> {
    let listed = all.list().into_iter().find(|it| it.manifest.name == name)?;
    Some((listed.version, listed.newest))
}

// --- What agents do

/// What extensions have to say at this moment, and what the agent has to know about them.
pub async fn consult(
    all: &All,
    moment: &Moment,
    place: &Place,
    cancel: &CancellationToken,
) -> (Vec<(NoteReason, UserMessage)>, Option<News>) {
    let ask = async |hook, events: &[Value]| {
        let mut said = all.hook(hook, events, place, cancel).await;
        // It may say the same about each change of an `edit`.
        let mut before = Vec::new();
        said.retain(|it| {
            let is_new = !before.contains(it);
            before.extend(is_new.then(|| it.clone()));
            is_new
        });
        let said = said.into_iter();
        said.filter_map(|(extension, note)| Some(advice(&extension, note.as_str()?)))
            .collect::<Vec<_>>()
    };
    match &moment.about {
        Matter::Request { prompt, calls } => {
            let mut notes = Vec::new();
            if let Some(prompt) = prompt {
                let event = json!({ "prompt": texts(&prompt.parts) });
                notes.extend(ask(HookName::BeforePrompt, &[event]).await);
            }
            for call in calls {
                notes.extend(ask(HookName::AfterCall, &ended(call)).await);
            }
            let news = match moment.memory {
                Some(memory) => all.news(place.session, &memory.0.to_string()).await,
                None => None,
            };
            let told = news
                .as_ref()
                .map(|news| (NoteReason::News, note(&news.text)));
            notes.extend(told);
            (notes, news)
        }
        Matter::End { notes } => {
            let event = json!({ "notes": notes });
            (ask(HookName::BeforeEnd, &[event]).await, None)
        }
    }
}

/// What extensions have to say about a call before it runs. They can refuse it or let the user
/// decide, but they can't allow anything.
pub fn guard(
    host: &Host,
    work: &Work,
    place: &Workplace,
    check: CallCheck,
    cancel: &CancellationToken,
) -> Result<CallCheck, String> {
    let seen = seen(&work.tool, work.arguments.clone());
    // Whatever goes wrong in a hook, an agent can still repair it.
    if seen.iter().all(|(tool, _)| tool.starts_with("sepulkit.")) {
        return Ok(check);
    }
    let events = seen.into_iter();
    let events = events.map(|(tool, input)| json!({ "tool": tool, "input": input }));
    let events: Vec<Value> = events.collect();
    let place = Place {
        session: place.session,
        folder: place.folder.clone(),
        trusted: place.trusted,
        is_far: false,
    };
    let hook = HookName::BeforeCall;
    let hook = host.extensions.all.hook(hook, &events, &place, cancel);
    let said = host.work.block_on(hook);
    let find = |what: &'static str| {
        said.iter().filter_map(move |(extension, said)| {
            // The next line would look like something that Sepulkit says. And it may be about what it has found in a
            // file.
            let text = link::quoted(&host.hidden.hide(said.get(what)?.as_str()?));
            Some((extension, text))
        })
    };
    if let Some((extension, why)) = find("deny").next() {
        return Err(format!(
            "Not run: the extension {extension} doesn't allow it. It says: {why}"
        ));
    }
    let mut reasons: Vec<String> = check.needs_approval.iter().cloned().collect();
    for (extension, why) in find("ask") {
        let reason = format!("The extension {extension} wants you to look at this: {why}");
        if !reasons.contains(&reason) {
            reasons.push(reason);
        }
    }
    Ok(CallCheck {
        needs_approval: (!reasons.is_empty()).then(|| reasons.join("\n")),
        ..check
    })
}

/// A call as hooks see it: the tools of extensions have names of their own there.
///
/// Each change of an `edit` is like a call of its own, as it was before there could be several. Otherwise, a
/// hook that protects a file by its `path` wouldn't find that any more, and nobody would notice.
fn seen(tool: &str, mut arguments: Value) -> Vec<(String, Value)> {
    let changes = arguments.get_mut("changes").filter(|_| tool == "edit");
    let changes = changes.and_then(Value::as_array_mut).map(std::mem::take);
    match changes {
        _ if tool == "ext" => called_tool(&arguments).into_iter().collect(),
        Some(changes) if !changes.is_empty() => {
            let changes = changes.into_iter();
            changes.map(|change| (tool.to_owned(), change)).collect()
        }
        _ => vec![(tool.to_owned(), arguments)],
    }
}

fn ended(call: &DoneCall) -> Vec<Value> {
    let arguments = match call.arguments.trim() {
        "" => json!({}),
        arguments => match serde_json::from_str(arguments) {
            Ok(arguments) => arguments,
            Err(_) => return Vec::new(),
        },
    };
    let output = texts(&call.parts);
    let event = |(tool, input)| {
        json!({
            "tool": tool,
            "input": input,
            "output": output,
            "failed": call.is_error,
        })
    };
    let seen = seen(&call.tool, arguments);
    seen.into_iter().map(event).collect()
}

fn texts(parts: &[Part]) -> String {
    let texts = parts.iter().filter_map(|part| match part {
        Part::Text(text) => Some(text.as_str()),
        Part::Image { .. } | Part::File { .. } => None,
    });
    texts.collect::<Vec<_>>().join("\n")
}

fn advice(extension: &str, text: &str) -> (NoteReason, UserMessage) {
    let text = shorten(text);
    let text = format!("The extension {extension} says:\n{text}");
    (NoteReason::Advice, note(&text))
}

/// Sepulkit says this, but much of it are words of extensions.
fn note(text: &str) -> UserMessage {
    UserMessage {
        author: By::Sepulkit,
        parts: vec![Part::Text(prompts::without_notes(text))],
    }
}

fn shorten(text: &str) -> String {
    if text.len() <= LONGEST_NOTE {
        return text.to_owned();
    }
    let end = text.floor_char_boundary(LONGEST_NOTE);
    format!(
        "{}\n(The rest is left out, because it's too long.)",
        &text[..end]
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// There are hooks that protect a file by its `path`.
    #[test]
    fn hooks_hear_about_each_change_of_an_edit() {
        let change = |path: &str| json!({ "path": path, "old_text": "a", "new_text": "b" });
        let edit = |input| ("edit".to_owned(), input);
        let both = json!({ "changes": [change("x"), change("y")] });
        assert_eq!(seen("edit", both), [edit(change("x")), edit(change("y"))]);
        // Sessions that have started with an earlier version still write it like this.
        assert_eq!(seen("edit", change("x")), [edit(change("x"))]);
        assert_eq!(seen("edit", json!({ "changes": [] })).len(), 1);
        let other = json!({ "changes": [change("x")] });
        let expected = [("shell".to_owned(), other.clone())];
        assert_eq!(seen("shell", other), expected);
        let of_extension = json!({ "tool": "todo.add", "arguments": "{\"changes\":[1]}" });
        let expected = [("todo.add".to_owned(), json!({ "changes": [1] }))];
        assert_eq!(seen("ext", of_extension), expected);
    }

    #[test]
    fn nothing_overtakes_what_a_client_has_done_before() {
        let returning = Returning::default();
        let panel = PanelKey {
            session: SessionId::new(),
            extension: "piano".into(),
            panel: "main".into(),
        };
        let visit = |client| (client, panel.clone());
        let [back, other] = [1, 2];
        assert!(returning.queue(visit(back)).is_none());
        let coming = returning.come_back(visit(back));
        let first = returning.queue(visit(back)).unwrap();
        assert!(returning.queue(visit(other)).is_none());
        drop(coming);
        // It knows the newest state by now, but what it has done before that is still in the queue.
        let second = returning.queue(visit(back)).unwrap();
        drop(first);
        assert!(returning.queue(visit(back)).is_some());
        drop(second);
        assert!(returning.queue(visit(back)).is_none());
    }

    #[tokio::test]
    async fn a_repeated_request_never_runs_twice() {
        let once = Once::default();
        let count = AtomicUsize::new(0);
        let run = |id, answer: BoxFuture<'static, Result<Value, Fault>>| {
            once.run(&Handle::current(), id, || {
                count.fetch_add(1, Ordering::Relaxed);
                answer
            })
        };
        let ready = |value: Value| futures_util::future::ready(Ok(value)).boxed();
        let [slow, quick] = [(); 2].map(|()| Uuid::now_v7());
        let (finish, finished) = oneshot::channel();
        let slow_one = run(slow, async { Ok(finished.await.unwrap()) }.boxed());
        assert_eq!(run(quick, ready(json!(1))).await.unwrap(), 1);
        assert_eq!(run(quick, ready(json!(2))).await.unwrap(), 1);
        for _ in 0..RESULTS + 10 {
            run(Uuid::now_v7(), ready(json!(3))).await.unwrap();
        }
        // It still runs, no matter how much has happened since.
        let again = run(slow, ready(json!(4)));
        finish.send(json!("slow")).unwrap();
        assert_eq!(slow_one.await.unwrap(), "slow");
        assert_eq!(again.await.unwrap(), "slow");
        for _ in 0..RESULTS + 10 {
            run(Uuid::now_v7(), ready(json!(3))).await.unwrap();
        }
        let ran = count.load(Ordering::Relaxed);
        for id in [slow, quick] {
            let fault = run(id, ready(json!(5))).await.unwrap_err();
            assert!(fault.message.contains("already done"), "{}", fault.message);
        }
        assert_eq!(count.load(Ordering::Relaxed), ran);
    }
}
