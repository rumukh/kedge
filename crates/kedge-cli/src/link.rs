//! The connection to the host, and a copy of what it shows.

use std::{
    collections::VecDeque,
    env,
    path::PathBuf,
    pin::pin,
    time::{Duration, Instant},
};

use ahp_types::{
    actions::StateAction,
    commands::ListSessionsResult,
    common::ROOT_RESOURCE_URI,
    errors::ahp_error_codes::{CONFLICT, SESSION_ALREADY_EXISTS, SESSION_NOT_FOUND},
    state::{ChatState, SessionModelInfo, SessionState, SessionSummary, ToolInput, Turn},
};
use kedge_link::{
    client::{Client, Event, Failure, HostProgram, LONGEST_SILENCE, Options},
    extension::{Dispatched, HOST, HostState},
    extensions::{Confirmation, confirmation},
    mirror::Mirror,
    place::Place,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::{sync::mpsc::UnboundedReceiver, task::JoinHandle, time::sleep};

use crate::{screen, transcript, work};

/// After this long, the user wants to know why there's no answer yet.
const MOMENT: Duration = Duration::from_millis(700);

pub const IMPORTING: &str = "Importing this session from Copilot.";

const DELETED: &str = "The session was deleted.";

/// If the host can't open a session for this long, a script gives up.
const LONGEST_TROUBLE: Duration = Duration::from_secs(30);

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
    /// If no host can be reached, a script wants to know at once. A person can do something about
    /// it, and then it goes on.
    pub is_patient: bool,
    /// Why there's no host at the moment.
    no_host: Option<String>,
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

impl Link {
    /// If there's no host, this starts one.
    pub async fn connect() -> Result<Self> {
        let place = Place::from_env().map_err(|error| error.to_string())?;
        let host = HostProgram {
            path: host_program()?,
            arguments: Vec::new(),
        };
        Self::connect_to(place, Some(host)).await
    }

    pub async fn connect_to(place: Place, host: Option<HostProgram>) -> Result<Self> {
        let options = Options {
            place,
            name: "kedge-cli".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            host,
            longest_silence: LONGEST_SILENCE,
        };
        let (client, events) = Client::connect(options).await?;
        let mut link = Self {
            client,
            mirror: Mirror::default(),
            events,
            missed: VecDeque::new(),
            turns: 1,
            is_patient: false,
            no_host: None,
            trouble: None,
            loading: None,
        };
        // Both come with the connection.
        while link.mirror.root.is_none() || link.mirror.host.is_none() {
            if let Some(Event::Gone(channel)) = link.next().await? {
                return Err(format!(
                    "This host doesn't have {channel}, so it isn't Kedge's."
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

    pub fn leave(&mut self, channel: &str) {
        self.client.unsubscribe(channel);
        self.mirror.panels.remove(channel);
    }

    pub fn mirror(&self) -> &Mirror {
        &self.mirror
    }

    /// For requests that take long, so that something else can happen in the meantime.
    pub fn client(&self) -> Client {
        self.client.clone()
    }

    /// The next thing that happens. It's already in the mirror. `None` if it's something that
    /// [`Link::load_question`] has loaded.
    pub async fn next(&mut self) -> Result<Option<Event>> {
        if let Some(event) = self.missed.pop_front() {
            return Ok(Some(event));
        }
        self.check()?;
        let loading = &mut self.loading;
        let loaded = async {
            match loading {
                Some(loading) => (&mut loading.answer).await,
                None => std::future::pending().await,
            }
        };
        let event = tokio::select! {
            event = self.events.recv() => event,
            answer = loaded => {
                self.take_in_question(answer.ok().and_then(std::result::Result::ok));
                return Ok(None);
            }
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

    /// Fails if it makes no sense to wait for the host.
    fn check(&self) -> Result<()> {
        let is_long = |(since, _): &&(Instant, String)| since.elapsed() > LONGEST_TROUBLE;
        let trouble = self.trouble.as_ref().filter(is_long);
        match self
            .no_host
            .as_ref()
            .or(trouble.map(|(_, problem)| problem))
        {
            Some(problem) if !self.is_patient => Err(problem.clone()),
            _ => Ok(()),
        }
    }

    fn take_in(&mut self, event: Option<Event>) -> Result<Event> {
        let event = event.ok_or("The connection to the host was closed.")?;
        self.mirror_event(&event);
        Ok(event)
    }

    fn mirror_event(&mut self, event: &Event) {
        self.mirror.apply(event);
        match event {
            Event::NoHost(problem) => self.no_host = Some(problem.clone()),
            Event::Connected { .. } => self.no_host = None,
            Event::Unavailable { problem, .. } => {
                let since = self.trouble.take().map(|(since, _)| since);
                self.trouble = Some((since.unwrap_or_else(Instant::now), problem.clone()));
            }
            Event::State(_) | Event::Gone(_) => self.trouble = None,
            _ => {}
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
                event = self.events.recv() => match self.take_in(event)? {
                    // The user is waiting for the answer, too, and should know why there's none.
                    Event::NoHost(problem) if self.is_patient => {
                        screen::note(&format!("! {problem}"));
                    }
                    Event::NoHost(problem) => return Err(problem),
                    event => self.missed.push_back(event),
                }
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
        let client = self.client.clone();
        let answer = self.hear(client.request(method, params)).await?;
        answer.map_err(|failure| failure.to_string())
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
    /// the connection broke.
    pub async fn create(&mut self, talk: &Talk, folder: &str) -> Result<bool> {
        let params = json!({ "channel": talk.session, "workingDirectories": [folder] });
        let client = self.client.clone();
        match self.hear(client.request("createSession", params)).await? {
            Err(failure) if failure.code() == Some(SESSION_ALREADY_EXISTS) => Ok(false),
            done => done
                .map(|_: Value| true)
                .map_err(|failure| failure.to_string()),
        }
    }

    pub async fn delete(&mut self, talk: &Talk) -> Result<()> {
        let params = json!({ "channel": talk.session });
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
        self.subscribe(&talk.session, None).await?;
        self.open_chat(talk, turns).await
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
        loop {
            let Some(cursor) = self.chat(talk)?.turns_next_cursor.clone() else {
                return Ok(false);
            };
            let params = json!({ "channel": talk.chat, "cursor": cursor });
            let client = self.client.clone();
            let loaded = client.request::<Value>("fetchTurns", params);
            let Err(failure) = self.hear(loaded).await? else {
                return Ok(true);
            };
            let is_old = self.chat(talk)?.turns_next_cursor.as_ref() != Some(&cursor);
            if failure.code() != Some(CONFLICT) || !is_old {
                return Err(failure.to_string());
            }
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

    pub fn models(&self) -> &[SessionModelInfo] {
        let root = self.mirror.root.as_ref();
        let agent = root.and_then(|root| root.agents.first());
        agent.map_or(&[], |agent| &agent.models)
    }

    pub async fn list(&mut self) -> Result<Vec<SessionSummary>> {
        let params = json!({ "channel": ROOT_RESOURCE_URI });
        let list: ListSessionsResult = self.request("listSessions", params).await?;
        Ok(list.items)
    }
}

/// The host is installed next to this program.
fn host_program() -> Result<PathBuf> {
    if let Some(path) = env::var_os("KEDGE_HOST").filter(|path| !path.is_empty()) {
        return Ok(path.into());
    }
    let program = env::current_exe().map_err(|error| error.to_string())?;
    Ok(program.with_file_name(format!("kedge-host{}", env::consts::EXE_SUFFIX)))
}
