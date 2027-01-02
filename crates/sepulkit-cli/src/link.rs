//! The connection to the host, and a copy of what it shows.

use std::{
    collections::VecDeque,
    future::pending,
    mem,
    pin::pin,
    sync::OnceLock,
    time::{Duration, Instant},
};

use ahp_types::{
    actions::{SessionIsReadChangedAction, StateAction},
    commands::ListSessionsResult,
    common::{ROOT_RESOURCE_URI, Uri},
    errors::ahp_error_codes::{CONFLICT, NOT_FOUND, SESSION_ALREADY_EXISTS, SESSION_NOT_FOUND},
    state::{ChatState, SessionModelInfo, SessionState, SessionSummary, ToolInput, Turn},
};
use sepulkit_link::{
    client::{Client, Event, Failure, HostProgram, NOT_WELCOME, Options, Patience, Target},
    devices::{DEVICES, DevicesState},
    extension::{
        self, DeleteSession, Dispatched, FromAgent, HOST, HostState, ListExtra, NewSession,
        STOP_HOST, StopHost, Welcome,
    },
    extensions::{Confirmation, confirmation},
    files,
    mirror::Mirror,
    place::Place,
    remote::{
        known::{Device, Known},
        reach::Way,
    },
};
use sepulkit_supervisor::{run::own_folder, start::host_program};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::{
    sync::mpsc::UnboundedReceiver,
    task::JoinHandle,
    time::{sleep, sleep_until},
};

use crate::{screen, transcript, work};

/// After this long, the user wants to know why there's no answer yet.
const MOMENT: Duration = Duration::from_millis(700);

pub const IMPORTING: &str = "Importing this session from Copilot.";

const DELETED: &str = "The session was deleted.";

pub const LOOKING: &str = "Sepulkit is still looking for sessions of Copilot.";

/// After a list.
pub const NOT_ALL: &str = "That's not all. Sepulkit is still looking for sessions of Copilot.";

/// If the host can't open a session for this long, a script gives up.
const LONGEST_TROUBLE: Duration = Duration::from_secs(30);

/// The same if another device can't be reached any more. The agent there goes on, and most networks
/// come back.
const LONGEST_OUTAGE: Duration = Duration::from_secs(300);

/// How long to wait until the host has found all sessions. It usually takes less than a second, but
/// that depends on the disk.
const LONGEST_LOOK: Duration = Duration::from_secs(30);

/// Why something didn't work, for the user.
pub type Result<T> = std::result::Result<T, String>;

/// What came of something, or what the user has to say yes to first.
pub type OrAsk<T> = std::result::Result<T, Confirmation>;

pub struct Link {
    client: Client,
    mirror: Mirror,
    events: UnboundedReceiver<Event>,
    /// What happened while we were waiting for an answer.
    missed: VecDeque<Event>,
    /// How many of the newest turns of a chat we want at first.
    turns: u32,
    /// What the host has said about itself.
    welcome: Box<Welcome>,
    /// The other device, if the host isn't on this one.
    there: Option<Device>,
    /// If no host can be reached, a script gives up. A person can do something about it, and then it
    /// goes on.
    pub is_patient: bool,
    /// Why there's no host at the moment, and since when.
    no_host: Option<(Instant, String)>,
    /// Somebody has looked for it since then, and there's none.
    is_gone: bool,
    /// The user knows that there's no connection.
    is_lost: bool,
    /// Since when the host can't show something that we follow, and why.
    trouble: Option<(Instant, String)>,
    loading: Option<Loading>,
}

/// What a call would do, if that's so long that the host has only named it.
struct Loading {
    chat: String,
    uri: String,
    answer: JoinHandle<std::result::Result<Value, Failure>>,
}

/// All sessions that the host knows, the latest first.
pub struct Sessions {
    pub items: Vec<SessionSummary>,
    /// There may be more, because the host is still looking for those of Copilot.
    pub is_looking: bool,
}

/// A session and one of its chats, usually the one with its agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Talk {
    pub session: String,
    pub chat: String,
}

impl Talk {
    /// The chat with the agent has the same name as the session.
    pub fn new(session: &str) -> Self {
        let name = session.split_once(":/").map_or(session, |(_, name)| name);
        Self {
            session: format!("ahp-session:/{name}"),
            chat: format!("ahp-chat:/{name}"),
        }
    }

    pub fn id(&self) -> &str {
        self.session.split_once(":/").map_or("", |(_, name)| name)
    }
}

/// Whether every shell takes this for one word and nothing else. Users copy the commands that this
/// program suggests, and a part of them can come from another device, which may be in the wrong hands
/// by now.
pub fn is_word(text: &str) -> bool {
    let is_fine = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
    !text.is_empty() && !text.starts_with('-') && text.chars().all(is_fine)
}

/// The same for a path in double quotes.
pub fn is_quotable(path: &str) -> bool {
    let is_fine = |c: char| c.is_alphanumeric() || r" -_.,+=@()/\:~".contains(c);
    path.chars().all(is_fine) && !path.ends_with('\\')
}

/// How the user has called this program, for hints that they can copy. Without `--on`, they would
/// stop or change something on the wrong device.
static PROGRAM: OnceLock<String> = OnceLock::new();

/// The same as [`Link::program`] where there's no link.
pub fn program() -> &'static str {
    PROGRAM.get().map_or("sepulkit", String::as_str)
}

/// The user has named this device.
pub fn work_on(device: &str) {
    let device = if is_word(device) { device } else { "DEVICE" };
    let _ = PROGRAM.set(format!("sepulkit --on {device}"));
}

/// How this program introduces itself.
pub fn options(to: Target) -> Options {
    let patience = match &to {
        Target::Here { .. } => Patience::HERE,
        Target::There(_) => Patience::THERE,
    };
    Options {
        to,
        name: "sepulkit-cli".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        patience,
    }
}

impl Link {
    /// Without the name of a device, it's this one. If there's no host here, this starts one.
    pub async fn connect(on: Option<&str>) -> Result<Self> {
        let place = Place::from_env().map_err(|error| error.to_string())?;
        if let Some(name) = on {
            let device = Known::new(&place.folder).find(name)?;
            return Self::connect_there(place, device).await;
        }
        let own = own_folder().map_err(|error| error.to_string())?;
        let host = host_program(&place, &own);
        Self::connect_here(place, Some(host)).await
    }

    pub async fn connect_here(place: Place, host: Option<HostProgram>) -> Result<Self> {
        Self::connect_to(Target::Here { place, host }, None).await
    }

    pub async fn connect_there(place: Place, device: Device) -> Result<Self> {
        let way = Way {
            folder: place.folder,
            device: device.id(),
        };
        Self::connect_to(Target::There(way), Some(device)).await
    }

    async fn connect_to(to: Target, there: Option<Device>) -> Result<Self> {
        let (client, mut events) = Client::connect(options(to)).await?;
        let Some(Event::Connected { host: welcome, .. }) = events.recv().await else {
            return Err(CLOSED.into());
        };
        let mut link = Self {
            client,
            mirror: Mirror::default(),
            events,
            missed: VecDeque::new(),
            turns: 1,
            welcome,
            there,
            is_patient: false,
            no_host: None,
            is_gone: false,
            is_lost: false,
            trouble: None,
            loading: None,
        };
        // Both come with the connection.
        while link.mirror.root.is_none() || link.mirror.host.is_none() {
            if let Some(Event::Gone(channel)) = link.next().await? {
                return Err(format!(
                    "This host doesn't have {channel}, so it isn't Sepulkit's."
                ));
            }
        }
        Ok(link)
    }

    /// Follows a channel that isn't about a session or a chat.
    pub async fn follow(&mut self, channel: &str) -> Result<()> {
        let client = self.client.clone();
        let followed = self.hear(client.subscribe(channel, None)).await?;
        followed.map_err(|failure| failure.to_string())
    }

    /// The same for one that earlier versions of the host don't have. Returns whether this one has it.
    pub async fn follow_if_there(&mut self, channel: &str) -> Result<bool> {
        let client = self.client.clone();
        match self.hear(client.subscribe(channel, None)).await? {
            Ok(()) => Ok(true),
            Err(failure) if failure.code() == Some(NOT_FOUND) => Ok(false),
            Err(failure) => Err(failure.to_string()),
        }
    }

    pub fn leave(&mut self, channel: &str) {
        self.client.unsubscribe(channel);
        self.mirror.panels.remove(channel);
    }

    pub fn mirror(&self) -> &Mirror {
        &self.mirror
    }

    // Which host it is.

    /// The name of the device, if it's another one.
    pub fn there(&self) -> Option<&str> {
        self.there.as_ref().map(|device| &*device.name)
    }

    /// How the user can do something with the same host, for hints.
    pub fn program(&self) -> String {
        let Some(device) = &self.there else {
            return "sepulkit".into();
        };
        match is_word(&device.name) {
            true => format!("sepulkit --on {}", device.name),
            false => format!("sepulkit --on {}", device.id()),
        }
    }

    pub fn welcome(&self) -> &Welcome {
        &self.welcome
    }

    /// For requests that take long, so that something else can happen in the meantime.
    pub fn client(&self) -> Client {
        self.client.clone()
    }

    /// A file or folder, the way it's written where the host is.
    pub fn path(&self, uri: &str) -> String {
        let style = self.welcome.path_style.unwrap_or(files::STYLE);
        files::path_there(uri, style).unwrap_or_else(|| uri.to_owned())
    }

    // What happens.

    /// The next thing that happens. It's already in the mirror. `None` if it's something that
    /// [`Link::load_question`] has loaded.
    pub async fn next(&mut self) -> Result<Option<Event>> {
        if let Some(event) = self.missed.pop_front() {
            return Ok(Some(event));
        }
        self.check()?;
        let end = self.end_of_patience();
        let loading = &mut self.loading;
        let loaded = async {
            match loading {
                Some(loading) => (&mut loading.answer).await,
                None => pending().await,
            }
        };
        let event = tokio::select! {
            event = self.events.recv() => event,
            answer = loaded => {
                self.take_in_question(answer.ok().and_then(std::result::Result::ok));
                return Ok(None);
            }
            problem = give_up(end) => return Err(problem),
        };
        let event = self.take_in(event)?;
        self.take_in_the_rest();
        // If there's no host any more, whoever called this still sees what came before that.
        Ok(Some(event))
    }

    /// What has arrived together is shown together.
    fn take_in_the_rest(&mut self) {
        // Not until there's nothing left, because the host may be faster.
        for _ in 0..self.events.len() {
            if let Ok(event) = self.events.try_recv() {
                self.mirror_event(&event);
                self.missed.push_back(event);
            }
        }
    }

    /// When it makes no sense any more to wait for the host, and why.
    fn end_of_patience(&self) -> Option<(Instant, String)> {
        if self.is_patient {
            return None;
        }
        let is_locked_out = |(_, problem): &(Instant, String)| problem == NOT_WELCOME;
        let outage = match self.there {
            Some(_) if !self.no_host.as_ref().is_some_and(is_locked_out) => LONGEST_OUTAGE,
            // It couldn't be started, or the other device doesn't want this one any more.
            _ => Duration::ZERO,
        };
        let end = |problem: &Option<(Instant, String)>, patience| {
            let (since, problem) = problem.as_ref()?;
            Some((*since + patience, problem.clone()))
        };
        let ends = [
            end(&self.no_host, outage),
            end(&self.trouble, LONGEST_TROUBLE),
        ];
        ends.into_iter().flatten().min_by_key(|(at, _)| *at)
    }

    /// Fails if it makes no sense to wait for the host.
    fn check(&self) -> Result<()> {
        match self.end_of_patience() {
            Some((at, problem)) if at <= Instant::now() => Err(problem),
            _ => Ok(()),
        }
    }

    /// Whether there's no host at the moment, so nobody knows what has become of a request.
    pub fn has_no_host(&self) -> bool {
        self.no_host.is_some()
    }

    /// The same if it's not only the connection that has just ended.
    pub fn is_gone(&self) -> bool {
        self.is_gone
    }

    fn take_in(&mut self, event: Option<Event>) -> Result<Event> {
        let event = event.ok_or(CLOSED)?;
        self.mirror_event(&event);
        Ok(event)
    }

    fn mirror_event(&mut self, event: &Event) {
        self.mirror.apply(event);
        match event {
            // The reason comes a moment later.
            Event::Lost { .. } => {
                if let (Some(name), None) = (self.there(), &self.no_host) {
                    let problem = format!("There's no connection to {name}.");
                    self.no_host = Some((Instant::now(), problem));
                }
            }
            Event::NoHost(problem) => {
                let since = self.no_host.take().map(|(since, _)| since);
                self.no_host = Some((since.unwrap_or_else(Instant::now), problem.clone()));
                self.is_gone = true;
            }
            Event::Connected { host, .. } => {
                self.welcome.clone_from(host);
                self.no_host = None;
                self.is_gone = false;
            }
            Event::Unavailable { problem, .. } => {
                let since = self.trouble.take().map(|(since, _)| since);
                self.trouble = Some((since.unwrap_or_else(Instant::now), problem.clone()));
            }
            Event::State(_) | Event::Gone(_) => self.trouble = None,
            _ => {}
        }
    }

    /// What the user should know about the connection after this. If it makes no sense to go on, whoever
    /// gives up says why.
    pub fn describe_connection(&mut self, event: &Event) -> Option<String> {
        let text = match event {
            Event::Lost { since } => match self.there() {
                None => "The connection to the host is lost.".into(),
                Some(name) => format!("No connection to {name} since {}.", work::clock(*since)),
            },
            Event::NoHost(_) if self.check().is_err() => return None,
            Event::NoHost(problem) => format!("! {problem}"),
            Event::Connected {
                restarted: true, ..
            } => "The host was restarted.".into(),
            Event::Connected { .. } if self.is_lost => "Connected again.".into(),
            _ => return None,
        };
        self.is_lost = !matches!(event, Event::Connected { .. });
        Some(text)
    }

    /// Somebody is waiting for an answer, and should know at once why there's none.
    fn tell_connection(&mut self) {
        for event in mem::take(&mut self.missed) {
            let is_new_host = matches!(
                event,
                Event::Connected {
                    restarted: true,
                    ..
                }
            );
            // Others need to know this, too, and then they tell the user.
            let text = match is_new_host {
                true => None,
                false => self.describe_connection(&event),
            };
            match text {
                Some(text) => screen::note(&text),
                None => self.missed.push_back(event),
            }
        }
    }

    /// Waits until another host has answered than before.
    pub async fn restart(&mut self) {
        while let Ok(event) = self.next().await {
            if let Some(Event::Connected {
                restarted: true, ..
            }) = event
            {
                return;
            }
        }
        std::future::pending().await
    }

    pub async fn until<T>(&mut self, look: impl Fn(&Mirror) -> Option<T>) -> Result<T> {
        loop {
            if let Some(found) = look(&self.mirror) {
                return Ok(found);
            }
            self.next().await?;
        }
    }

    /// Waits for an answer. Everything that led to it is in the mirror when this returns.
    async fn hear<T>(
        &mut self,
        answer: impl Future<Output = std::result::Result<T, Failure>>,
    ) -> Result<std::result::Result<T, Failure>> {
        self.check()?;
        let mut answer = pin!(answer);
        let mut patience = pin!(sleep(MOMENT));
        let answer = loop {
            let end = self.end_of_patience();
            tokio::select! {
                // If the host ends right after it, the answer still counts.
                biased;
                answer = &mut answer => break answer,
                () = &mut patience => {
                    let preparing = self.mirror.host.as_ref();
                    if let Some(why) = preparing.and_then(|host| host.preparing.as_ref()) {
                        screen::note(why);
                    }
                    // Once is enough.
                    patience.set(sleep(Duration::from_secs(3600)));
                }
                event = self.events.recv() => {
                    let event = self.take_in(event)?;
                    self.missed.push_back(event);
                    if self.is_patient || self.there.is_some() {
                        self.tell_connection();
                    }
                }
                problem = give_up(end) => return Err(problem),
            }
        };
        self.take_in_the_rest();
        Ok(answer)
    }

    pub async fn request<R: DeserializeOwned>(
        &mut self,
        method: &str,
        params: impl Serialize,
    ) -> Result<R> {
        let answer = self.try_to(method, params).await?;
        answer.map_err(|failure| failure.to_string())
    }

    /// See [`Client::request_now`].
    pub async fn request_now<R: DeserializeOwned>(
        &mut self,
        method: &str,
        params: impl Serialize,
    ) -> Result<R> {
        let answer = self.try_now(method, params).await?;
        answer.map_err(|failure| failure.to_string())
    }

    /// The same if it matters why there's no answer.
    pub async fn try_now<R: DeserializeOwned>(
        &mut self,
        method: &str,
        params: impl Serialize,
    ) -> Result<std::result::Result<R, Failure>> {
        let client = self.client.clone();
        self.hear(client.request_now(method, params)).await
    }

    /// What to say if the host doesn't know a request yet.
    pub fn too_old(&self) -> String {
        let device = self.there().unwrap_or("this computer");
        let program = self.program();
        format!("The Sepulkit on {device} is too old for that. `{program} update` helps.")
    }

    /// The same if it matters why the host refuses it.
    pub async fn try_to<R: DeserializeOwned>(
        &mut self,
        method: &str,
        params: impl Serialize,
    ) -> Result<std::result::Result<R, Failure>> {
        let client = self.client.clone();
        self.hear(client.request(method, params)).await
    }

    /// The same for something that may not exist.
    pub async fn find<R: DeserializeOwned>(
        &mut self,
        method: &str,
        params: impl Serialize,
    ) -> Result<Option<R>> {
        let client = self.client.clone();
        match self.hear(client.request(method, params)).await? {
            Err(failure) if failure.code() == Some(NOT_FOUND) => Ok(None),
            done => done.map(Some).map_err(|failure| failure.to_string()),
        }
    }

    /// The same for the last thing that this device may do there. Then there may be no answer, but
    /// if the other one doesn't let it in any more, it has worked.
    pub async fn request_last(&mut self, method: &str, params: impl Serialize) -> Result<()> {
        let client = self.client.clone();
        let mut answer = pin!(client.request::<Value>(method, params));
        loop {
            let end = self.end_of_patience();
            tokio::select! {
                biased;
                answer = &mut answer => {
                    return answer.map(drop).map_err(|failure| failure.to_string());
                }
                event = self.events.recv() => match self.take_in(event)? {
                    Event::NoHost(problem) if problem == NOT_WELCOME => return Ok(()),
                    event => {
                        self.missed.push_back(event);
                        self.tell_connection();
                    }
                },
                problem = give_up(end) => return Err(problem),
            }
        }
    }

    /// Returns when the host is about to end. The next one can stay.
    pub async fn stop_host(&mut self) -> Result<()> {
        let params = StopHost {
            channel: HOST.into(),
            instance: Some(self.host().identity.instance),
        };
        let stopped = self.request::<Value>(STOP_HOST, params);
        stopped.await.map(drop)
    }

    /// The same for something in an extension that the user may have to say yes to first.
    pub async fn request_or_ask<R: DeserializeOwned>(
        &mut self,
        method: &str,
        params: impl Serialize,
    ) -> Result<OrAsk<R>> {
        let client = self.client.clone();
        match self.hear(client.request(method, params)).await? {
            Ok(done) => Ok(Ok(done)),
            Err(failure) => match confirmation(&failure) {
                Some(asked) => Ok(Err(asked)),
                None => Err(failure.to_string()),
            },
        }
    }

    /// Asks something about the host itself.
    pub async fn ask_host(&mut self, method: &str) -> Result<Value> {
        self.request(method, json!({ "channel": HOST })).await
    }

    pub async fn act(&mut self, channel: &str, action: Value) -> Result<Dispatched> {
        let action: StateAction =
            serde_json::from_value(action).map_err(|error| error.to_string())?;
        let client = self.client.clone();
        let done = self.hear(client.dispatch(channel, &action)).await?;
        done.map_err(|failure| failure.to_string())
    }

    /// Returns false if there's a session with this name already. Maybe this has created it before
    /// the connection broke. `from` is the agent that wants it, if it's not the user.
    pub async fn create(
        &mut self,
        talk: &Talk,
        folder: Option<&str>,
        from: Option<FromAgent>,
    ) -> Result<bool> {
        let mut params = json!({ "channel": talk.session });
        if let Some(folder) = folder {
            params["workingDirectories"] = json!([folder]);
        }
        if from.is_some() {
            params["_meta"] = json!(extension::to_meta(&NewSession { from }));
        }
        let client = self.client.clone();
        match self.hear(client.request("createSession", params)).await? {
            Err(failure) if failure.code() == Some(SESSION_ALREADY_EXISTS) => Ok(false),
            done => done
                .map(|_: Value| true)
                .map_err(|failure| failure.to_string()),
        }
    }

    /// `with_folders` are the ones of chats that go along with everything in them, because the user knows that.
    pub async fn delete(&mut self, talk: &Talk, with_folders: &[Uri]) -> Result<()> {
        let extra = DeleteSession {
            with_folders: with_folders.to_vec(),
        };
        let params = json!({ "channel": talk.session, "_meta": extension::to_meta(&extra) });
        let client = self.client.clone();
        match self.hear(client.request("disposeSession", params)).await? {
            // It was there a moment ago. The connection may have broken after it was deleted.
            Err(failure) if failure.code() == Some(SESSION_NOT_FOUND) => Ok(()),
            done => done
                .map(|_: Value| ())
                .map_err(|failure| failure.to_string()),
        }
    }

    /// Follows a session with its latest turns.
    pub async fn open(&mut self, talk: &Talk, turns: u32) -> Result<()> {
        self.follow_session(talk).await?;
        self.open_chat(talk, turns).await
    }

    /// The same without its chats.
    pub async fn follow_session(&mut self, talk: &Talk) -> Result<()> {
        self.subscribe(&talk.session, None).await
    }

    /// Follows another chat of an open session.
    pub async fn open_chat(&mut self, talk: &Talk, turns: u32) -> Result<()> {
        self.turns = turns;
        self.subscribe(&talk.chat, Some(turns)).await?;
        self.chat(talk).map(drop)
    }

    /// Asks the host how an open chat looks now.
    pub async fn look_again(&mut self, talk: &Talk) -> Result<()> {
        let client = self.client.clone();
        let look = client.subscribe(&talk.chat, Some(self.turns));
        match self.hear(look).await? {
            Err(failure) if failure.code() == Some(SESSION_NOT_FOUND) => Err(DELETED.into()),
            Err(failure) => Err(failure.to_string()),
            Ok(()) => self.chat(talk).map(drop),
        }
    }

    async fn subscribe(&mut self, channel: &str, turns: Option<u32>) -> Result<()> {
        let client = self.client.clone();
        let open = self.hear(client.subscribe(channel, turns)).await?;
        open.map(drop).map_err(|failure| failure.to_string())
    }

    /// Waits until all of a session is here. If it was never opened before, the host has to import
    /// it first, and only shows its end until then.
    pub async fn wait_for_import(&mut self, talk: &Talk) -> Result<()> {
        let mut patience = Some(Instant::now() + MOMENT);
        loop {
            match self.missing(talk)? {
                None => return Ok(()),
                Some(Some(problem)) => return Err(problem),
                Some(None) => {}
            }
            if patience.take_if(|until| *until <= Instant::now()).is_some() {
                screen::note(IMPORTING);
            }
            // The host says how it goes about once a second.
            self.next().await?;
        }
    }

    /// Whether some of the session isn't here yet. If it isn't coming, this also says why.
    pub fn missing(&self, talk: &Talk) -> Result<Option<Option<String>>> {
        self.session(talk)?;
        let import = work::import_of(self, talk).filter(|import| import.is_coming);
        Ok(import.map(|import| import.problem))
    }

    /// Says that the user has seen all of the session. Nobody has to wait for that.
    pub fn mark_read(&self, talk: &Talk) -> JoinHandle<()> {
        let (client, session) = (self.client.clone(), talk.session.clone());
        let read = SessionIsReadChangedAction { is_read: true };
        tokio::spawn(async move {
            let read = StateAction::SessionIsReadChanged(read);
            let _ = client.dispatch(&session, &read).await;
        })
    }

    pub fn close(&mut self, talk: &Talk) {
        self.client.unsubscribe(&talk.session);
        self.mirror.sessions.remove(&talk.session);
        self.close_chat(talk);
    }

    pub fn close_chat(&mut self, talk: &Talk) {
        self.client.unsubscribe(&talk.chat);
        self.mirror.chats.remove(&talk.chat);
    }

    /// Loads older turns of an open chat. Returns false if there are none. If the host was
    /// restarted, there may be fewer turns than before.
    pub async fn load_more(&mut self, talk: &Talk) -> Result<bool> {
        let Some(cursor) = self.chat(talk)?.turns_next_cursor.clone() else {
            return Ok(false);
        };
        let params = json!({ "channel": talk.chat, "cursor": cursor });
        let client = self.client.clone();
        let loaded = client.request::<Value>("fetchTurns", params);
        let Err(failure) = self.hear(loaded).await? else {
            return Ok(true);
        };
        // The connection broke, and the next one has brought other turns. They may already be the
        // ones that this has asked for.
        let has_others = self.chat(talk)?.turns_next_cursor.as_ref() != Some(&cursor);
        match failure.code() {
            Some(CONFLICT) if has_others => Ok(true),
            _ => Err(failure.to_string()),
        }
    }

    /// The host only names the input of a call if it's very long. But a user who's asked for
    /// approval has to see it. This begins to load it, if necessary, and [`Link::next`] returns
    /// when it's there.
    pub fn load_question(&mut self, talk: &Talk) {
        let Some(uri) = self.missing_input(&talk.chat) else {
            return;
        };
        if self.loading.as_ref().is_some_and(|it| it.uri == uri) {
            return;
        }
        let params = json!({ "channel": ROOT_RESOURCE_URI, "uri": uri });
        let client = self.client.clone();
        let answer = async move { client.request("resourceRead", params).await };
        self.loading = Some(Loading {
            chat: talk.chat.clone(),
            uri,
            answer: tokio::spawn(answer),
        });
    }

    /// The same, but waits for it.
    pub async fn complete_question(&mut self, talk: &Talk) -> Result<()> {
        loop {
            // It may be another one by now.
            self.load_question(talk);
            if self.missing_input(&talk.chat).is_none() {
                return Ok(());
            }
            self.next().await?;
        }
    }

    /// The name of what the agent asks for, if that's all we have.
    fn missing_input(&mut self, chat: &str) -> Option<String> {
        let chat = self.mirror.chats.get_mut(chat)?;
        match transcript::question_input(chat)? {
            Some(ToolInput::ContentRef(input)) => Some(input.uri.clone()),
            _ => None,
        }
    }

    fn take_in_question(&mut self, answer: Option<Value>) {
        let Some(Loading { chat, uri, .. }) = self.loading.take() else {
            return;
        };
        // In the meantime, the agent may have gone on to something else.
        if self.missing_input(&chat) == Some(uri)
            && let Some(chat) = self.mirror.chats.get_mut(&chat)
            && let Some(input) = transcript::question_input(chat)
        {
            let text = answer.and_then(|answer| Some(answer["data"].as_str()?.to_owned()));
            // Without it, nobody can approve the call.
            *input = text.map(ToolInput::Inline);
        }
    }

    /// Looks for a turn, however old it is.
    pub async fn find_turn(&mut self, talk: &Talk, id: &str) -> Result<Option<Turn>> {
        loop {
            let turns = &self.chat(talk)?.turns;
            if let Some(turn) = turns.iter().find(|turn| turn.id == id) {
                return Ok(Some(turn.clone()));
            }
            if !self.load_more(talk).await? {
                return Ok(None);
            }
        }
    }

    pub fn chat(&self, talk: &Talk) -> Result<&ChatState> {
        let chat = self.mirror.chats.get(&talk.chat);
        chat.ok_or_else(|| DELETED.into())
    }

    pub fn session(&self, talk: &Talk) -> Result<&SessionState> {
        let session = self.mirror.sessions.get(&talk.session);
        session.ok_or_else(|| DELETED.into())
    }

    pub fn host(&self) -> &HostState {
        self.mirror
            .host
            .as_ref()
            .expect("it came with the connection")
    }

    /// The devices that may connect to the host.
    pub async fn devices(&mut self) -> Result<DevicesState> {
        if self.mirror.devices.is_none() {
            let client = self.client.clone();
            let open = self.hear(client.subscribe(DEVICES, None)).await?;
            open.map_err(|failure| failure.to_string())?;
        }
        let devices = self.mirror.devices.clone();
        devices.ok_or_else(|| "This host doesn't know any other devices.".into())
    }

    pub fn models(&self) -> &[SessionModelInfo] {
        let root = self.mirror.root.as_ref();
        let agent = root.and_then(|root| root.agents.first());
        agent.map_or(&[], |agent| &agent.models)
    }

    pub async fn list(&mut self) -> Result<Sessions> {
        let params = json!({ "channel": ROOT_RESOURCE_URI });
        let answer: Value = self.request("listSessions", params).await?;
        let extra: Option<ListExtra> = extension::from_meta(answer["_meta"].as_object());
        let list = ListSessionsResult::deserialize(answer);
        Ok(Sessions {
            items: list.map_err(|error| error.to_string())?.items,
            is_looking: extra.unwrap_or_default().is_looking,
        })
    }

    /// The same, but waits until the host has found all of them. If that takes too long, some are
    /// still missing.
    pub async fn complete_list(&mut self) -> Result<Sessions> {
        const PAUSE: Duration = Duration::from_millis(300);
        let start = Instant::now();
        let mut has_said = false;
        loop {
            let sessions = self.list().await?;
            if !sessions.is_looking || start.elapsed() > LONGEST_LOOK {
                return Ok(sessions);
            }
            if !mem::replace(&mut has_said, true) {
                screen::note(LOOKING);
            }
            sleep(PAUSE).await;
        }
    }
}

const CLOSED: &str = "The connection to the host was closed.";

/// Returns why it makes no sense to go on, but not before the time has come.
async fn give_up(end: Option<(Instant, String)>) -> String {
    match end {
        Some((at, problem)) => {
            sleep_until(at.into()).await;
            problem
        }
        None => pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_users_copy_into_a_shell_does_nothing_else() {
        for fine in ["server", "mein-süßer_server.2", "7F3A"] {
            assert!(is_word(fine), "{fine}");
        }
        for (path, is_fine) in [
            ("/home/me/My project (2)", true),
            (r"C:\Users\me\sepulkit", true),
            (r"C:\Users\me\", false),
        ] {
            assert_eq!(is_quotable(path), is_fine, "{path}");
        }
        // PowerShell takes the curly quotes for straight ones.
        for evil in [
            "a\"; rm -rf ~; \"",
            "a”; calc; “",
            "$(id)",
            "`id`",
            "%PATH%",
            "a\nid",
            "a & calc",
            "a | sh",
            "a\u{202e}b",
        ] {
            assert!(!is_word(evil) && !is_quotable(evil), "{evil:?}");
        }
        assert!(!is_word("--on") && !is_word("two words") && !is_word(""));
    }
}
