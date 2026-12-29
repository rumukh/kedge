//! The task that owns everything the app knows.
//!
//! It takes what the user wants and what the hosts say, one after the other, and never waits for
//! anything in between. Work that takes a while happens in other tasks, and comes back as an event
//! with what follows from it.

use std::{
    fs, io,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use ahp_types::{
    errors::ahp_error_codes::{NOT_FOUND, SESSION_NOT_FOUND},
    state::{ChatState, ModelSelection, PendingMessageKind},
};
use kedge_desktop::{
    host::{self, Device, Host, News},
    key::{HostId, SessionKey},
    link::{Connector, Engine, Update},
    memory::Notebook,
    message as prompts,
    note::Note,
    outbox::{self, Destination, Ended, Outcome},
    sessions::{Moment, State as SessionState},
    store::{self, State, Store},
    work::When,
};
use kedge_link::{
    client::{Failure, Options, Patience, Target},
    remote::{
        address::Address,
        code::Code,
        known::{self, Known},
        pairing::pair,
        reach::Way,
    },
};
use kedge_transcript::want::Want;
use serde::{Deserialize, Serialize};
use tokio::{
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    task::spawn_blocking,
    time::{sleep, sleep_until, timeout},
};

use crate::{
    desk::Desk,
    list::{self, Wanted},
    message::{self, Connection, Notice, NoticeKind, Order, Pairing, Show},
    pace::Pace,
    talk::{Talk, Trouble},
};

/// How many turns come at first. Older ones follow when the user gets there.
const TURNS: u32 = 10;

/// So many conversations stay as they are, so that going back to one takes no time.
const KEPT: usize = 3;

const HOSTS_PAUSE: Duration = Duration::from_millis(100);
const LIST_PAUSE: Duration = Duration::from_millis(250);

/// A prompt goes out after this, even if it isn't on the disk yet. If that's full, waiting doesn't
/// help.
const LONGEST_SAVE: Duration = Duration::from_secs(1);

/// Where the user is in a conversation is saved this often at most.
const SAVE_PAUSE: Duration = Duration::from_secs(1);

/// Only what's still so after this time is worth a notification. The next prompt may have been
/// waiting, so the agent goes on.
const NOTICE_PAUSE: Duration = Duration::from_secs(1);

/// So many events are taken before something is shown again.
const AT_ONCE: usize = 200;

/// What Kotlin says at the start.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {
    /// Everything that the app saves is in here.
    pub folder: PathBuf,
    /// What this phone is called.
    pub name: String,
    pub version: String,
}

/// The half of the app that decides, for the one that draws. It ends when this is gone.
pub struct Phone {
    events: UnboundedSender<Event>,
    engine: Option<Engine>,
}

impl Phone {
    /// `show` is called on another thread, and never twice at the same time. It mustn't wait.
    pub fn start(start: Start, show: impl Fn(Show) + Send + Sync + 'static) -> io::Result<Self> {
        let show: Arc<dyn Fn(Show) + Send + Sync> = Arc::new(show);
        let last_word = show.clone();
        let engine = Engine::start()?;
        let app = start.folder.join("app");
        let store = Store::new(app)?;
        let (events, queue) = unbounded_channel();
        let core = Core {
            known: Known::new(&start.folder),
            start,
            show,
            events: events.clone(),
            connector: engine.connector(),
            store,
            state: State::default(),
            desks: Vec::new(),
            hosts: Vec::new(),
            talks: Vec::new(),
            is_visible: false,
            wanted: Wanted::default(),
            notices: Vec::new(),
            hosts_news: Pace::new(HOSTS_PAUSE),
            list_news: Pace::new(LIST_PAUSE),
            state_news: Pace::new(SAVE_PAUSE),
            told_hosts: None,
            told_list: None,
        };
        let task = engine.handle().spawn(core.run(queue));
        engine.handle().spawn(async move {
            // Without this, the app would look alive, and nothing in it would do anything.
            if let Err(error) = task.await
                && error.is_panic()
            {
                last_word(Show::Crashed);
            }
        });
        Ok(Self {
            events,
            engine: Some(engine),
        })
    }

    /// Returns at once. What follows from it comes back through `show`.
    pub fn order(&self, order: Order) {
        let _ = self.events.send(Event::Order(order));
    }
}

impl Drop for Phone {
    fn drop(&mut self) {
        if let Some(engine) = self.engine.take() {
            engine.stop();
        }
    }
}

enum Event {
    Order(Order),
    Host(HostId, Box<Update>),
    /// Some work is done, and this is what follows from it.
    Then(Box<dyn FnOnce(&mut Core) + Send>),
}

struct Core {
    start: Start,
    show: Arc<dyn Fn(Show) + Send + Sync>,
    events: UnboundedSender<Event>,
    connector: Connector,
    store: Store,
    /// Where the user was in each conversation.
    state: State,
    desks: Vec<Desk>,
    known: Known,
    hosts: Vec<Host>,
    /// The ones that were open lately. The last one comes first.
    talks: Vec<Talk>,
    is_visible: bool,
    wanted: Wanted,
    /// The sessions about which the user got a notification that's still true.
    notices: Vec<SessionKey>,
    hosts_news: Pace,
    list_news: Pace,
    state_news: Pace,
    told_hosts: Option<Vec<message::Host>>,
    told_list: Option<message::List>,
}

impl Core {
    async fn run(mut self, mut queue: UnboundedReceiver<Event>) {
        self.load();
        loop {
            let now = Instant::now();
            let due = self.show_news(now);
            let first = tokio::select! {
                biased;
                event = queue.recv() => match event {
                    Some(event) => Some(event),
                    None => return,
                },
                () = at(due) => None,
            };
            let rest = std::iter::from_fn(|| queue.try_recv().ok());
            for event in first.into_iter().chain(rest).take(AT_ONCE) {
                self.take(event);
            }
        }
    }

    fn take(&mut self, event: Event) {
        match event {
            Event::Order(order) => self.obey(order),
            Event::Host(id, update) => self.hear(&id, *update),
            Event::Then(then) => then(self),
        }
    }

    fn tell(&self, show: Show) {
        (self.show)(show);
    }

    /// Does something elsewhere that takes a while. `then` is called with the result.
    fn spawn<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        then: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        let events = self.events.clone();
        self.connector.spawn(async move {
            let result = work.await;
            let _ = events.send(Event::Then(Box::new(move |core| then(core, result))));
        });
    }

    /// Shows everything that's new and due. Returns when something is due the next time.
    fn show_news(&mut self, now: Instant) -> Option<Instant> {
        if self.hosts_news.take(now) {
            let hosts: Vec<_> = self.hosts.iter().map(|host| show_host(host, now)).collect();
            if self.told_hosts.as_ref() != Some(&hosts) {
                self.told_hosts = Some(hosts.clone());
                self.tell(Show::Hosts { hosts });
            }
        }
        if self.list_news.take(now) {
            let list = list::arrange(&self.hosts, &self.wanted, now);
            if self.told_list.as_ref() != Some(&list) {
                self.told_list = Some(list.clone());
                self.tell(Show::List { list });
            }
        }
        if self.state_news.take(now) {
            self.store.save_state(self.state.clone());
        }
        let mut due = [&self.hosts_news, &self.list_news, &self.state_news]
            .iter()
            .filter_map(|news| news.due(now))
            .min();
        for index in 0..self.talks.len() {
            let next = self.show_talk(index, now);
            due = [due, next].into_iter().flatten().min();
        }
        due
    }

    fn show_talk(&mut self, index: usize, now: Instant) -> Option<Instant> {
        let session = self.talks[index].key.clone();
        let host = self.hosts.iter().find(|host| host.id == session.host);
        let desk = self.desks.iter().find(|desk| desk.session == session);
        let talk = &mut self.talks[index];
        let chat = host.and_then(|host| host.chat(&talk.chat));
        let rows = talk.take_rows(chat, now);
        let wants = talk.take_wants();
        let (ready, next_look) = talk.look_at_questions(now);
        let is_open = talk.is_open;
        let mut shows = Vec::new();
        if is_open && talk.about.take(now) {
            let about = about(host, talk, desk, now);
            if talk.told.as_ref() != Some(&about) {
                talk.told = Some(about.clone());
                shows.push(Show::Talk {
                    session: session.clone(),
                    talk: about,
                });
            }
        }
        if let Some(rows) = rows {
            shows.push(Show::Rows {
                session: session.clone(),
                is_new: rows.is_new,
                changes: rows.changes,
                place: rows.place,
            });
        }
        let ready = ready.into_iter().map(|(question, ready)| Show::Ready {
            session: session.clone(),
            question,
            ready,
        });
        shows.extend(ready);
        let about_due = talk.about.due(now).filter(|_| is_open);
        let due = [talk.due(now), about_due, next_look];
        let due = due.into_iter().flatten().min();
        shows.into_iter().for_each(|show| self.tell(show));
        for want in wants {
            self.carry_out(&session, want);
        }
        due
    }

    // What the user wants.

    fn obey(&mut self, order: Order) {
        match order {
            Order::Look { is_visible } => {
                self.is_visible = is_visible;
                self.mark_open_as_read();
            }
            Order::NetworkChanged => self.hosts.iter().for_each(|host| host.link.look_again()),
            Order::Pair { address, code } => self.pair(&address, &code),
            Order::Forget { host } => self.change_known(move |known| {
                let device = host.device().ok_or("There's no such device.")?;
                known.forget(&device).map_err(|error| error.to_string())
            }),
            Order::Rename { host, name } => self.change_known(move |known| {
                let device = host.device().ok_or("There's no such device.")?;
                known.rename(&device, &name).map(drop)
            }),
            Order::List { search, most } => {
                self.wanted = Wanted { search, most };
                self.list_news.note();
            }
            Order::Open { session } => self.open(session),
            Order::Close { session } => {
                if let Some(talk) = self.talk(&session) {
                    talk.is_open = false;
                }
                self.tidy_up();
            }
            Order::See {
                session,
                first,
                share,
                is_end,
                is_moved,
                ..
            } => {
                let Some(talk) = self.talk(&session) else {
                    return;
                };
                if talk.see(first, share, is_end, is_moved) {
                    let (chat, place) = (talk.chat.clone(), talk.place().cloned());
                    self.state.remember_place(&session, &chat, place);
                    self.state_news.note();
                }
            }
            Order::Toggle { session, row } => {
                if let Some(talk) = self.talk(&session) {
                    talk.toggle(row);
                }
            }
            Order::TryAgain { session, row } => {
                if let Some(talk) = self.talk(&session) {
                    talk.try_again(row);
                }
            }
            Order::Watch {
                session,
                question,
                buttons,
                rows,
                is_watched,
            } => {
                if let Some(talk) = self.talk(&session) {
                    talk.watch(question, buttons, &rows, is_watched, Instant::now());
                }
            }
            Order::Answer {
                session,
                question,
                ticket,
                allow,
            } => {
                let Some(talk) = self.looked_at(&session) else {
                    return;
                };
                if !talk.answer(question, ticket, allow, Instant::now()) {
                    let text = "The question has changed, so your answer didn't count. Have a \
                                look at it again.";
                    self.tell(Show::Problem { text: text.into() });
                }
            }
            Order::Stop { session } => {
                if let Some(talk) = self.looked_at(&session) {
                    talk.stop();
                }
            }
            Order::Resume { session, turn } => {
                if let Some(talk) = self.looked_at(&session) {
                    talk.resume(turn);
                }
            }
            Order::Write { session, text } => self.write(&session, &text),
            Order::Send {
                session,
                text,
                when,
            } => self.send(&session, &text, when),
            Order::TakeBack { session, prompt } => self.take_back(&session, &prompt),
        }
    }

    fn talk(&mut self, session: &SessionKey) -> Option<&mut Talk> {
        self.talks.iter_mut().find(|talk| talk.key == *session)
    }

    /// The same, with everything that has happened until now.
    fn looked_at(&mut self, session: &SessionKey) -> Option<&mut Talk> {
        let host = self.hosts.iter().find(|host| host.id == session.host)?;
        let talk = self.talks.iter_mut().find(|talk| talk.key == *session)?;
        if let Some(chat) = host.chat(&talk.chat) {
            talk.look(chat);
        }
        Some(talk)
    }

    fn host(&self, id: &HostId) -> Option<&Host> {
        self.hosts.iter().find(|host| host.id == *id)
    }

    fn host_mut(&mut self, id: &HostId) -> Option<&mut Host> {
        self.hosts.iter_mut().find(|host| host.id == *id)
    }

    // Devices.

    /// Reads what was there the last time.
    fn load(&mut self) {
        let loaded = store::load(self.store.folder());
        self.state = loaded.state;
        self.desks = loaded.drafts.into_iter().map(Desk::unpack).collect();
        self.store.started_well();
        match self.known.list() {
            Ok(devices) => self.set_devices(&devices),
            Err(error) => {
                tracing::error!("can't read the list of devices: {error}");
                self.tell(Show::Problem {
                    text: format!("Can't read the list of your devices. {error}."),
                });
            }
        }
        self.hosts_news.note();
        self.list_news.note();
    }

    /// Changes the list of devices, and shows that. Every error is for the user.
    fn change_known(&self, change: impl FnOnce(&Known) -> Result<(), String> + Send + 'static) {
        let known = self.known.clone();
        let work = blocking(move || (change(&known), known.list()));
        self.spawn(work, |core, done| {
            let Some((done, list)) = done else { return };
            if let Ok(list) = list {
                core.set_devices(&list);
            }
            if let Err(text) = done {
                core.tell(Show::Problem { text });
            }
        });
    }

    fn set_devices(&mut self, devices: &[known::Device]) {
        let is_there = |id: &HostId| devices.iter().any(|it| HostId::of(&it.id()) == *id);
        let gone = self.hosts.extract_if(.., |host| !is_there(&host.id));
        let gone: Vec<HostId> = gone.map(|host| host.id).collect();
        for id in gone {
            self.has_forgotten(&id);
        }
        for device in devices {
            let id = HostId::of(&device.id());
            let device = Device::from(device);
            if let Some(host) = self.host_mut(&id) {
                if host.set_device(device) {
                    self.hear_news(&id, vec![News::Device, News::List]);
                }
                continue;
            }
            self.connect(id, device);
        }
        self.hosts_news.note();
        self.list_news.note();
    }

    /// The user doesn't want anything from this device any more, so nothing of it stays here.
    fn has_forgotten(&mut self, id: &HostId) {
        for talk in self.talks.iter_mut().filter(|talk| talk.key.host == *id) {
            talk.trouble = Some(Trouble::Gone);
            talk.about.note();
        }
        for mut desk in self.desks.extract_if(.., |it| it.session.host == *id) {
            // Otherwise, prompts from long ago would go out if the two are paired again.
            desk.outbox.give_back();
            self.store.remove_draft(&desk.session, &desk.chat);
        }
        let memory = self.memory(id);
        self.spawn(blocking(move || fs::remove_file(memory)), |_, _| {});
        for session in self.notices.extract_if(.., |it| it.host == *id) {
            (self.show)(Show::NoticeOver { session });
        }
    }

    /// Where the app remembers which sessions a device has.
    fn memory(&self, id: &HostId) -> PathBuf {
        let name = format!("{}.json", id.file_name());
        self.store.folder().join("devices").join(name)
    }

    fn connect(&mut self, id: HostId, device: Device) {
        let Some(there) = id.device() else { return };
        let options = Options {
            to: Target::There(Way {
                folder: self.start.folder.clone(),
                device: there,
            }),
            name: "kedge-android".into(),
            version: self.start.version.clone(),
            patience: Patience::THERE,
        };
        let notebook = Notebook::new(self.memory(&id), self.store.clone());
        let (link, mut updates) = self.connector.connect(options, Some(notebook));
        self.hosts.push(Host::there(id.clone(), link, device));
        let events = self.events.clone();
        self.connector.spawn(async move {
            while let Some(update) = updates.recv().await {
                if events.send(Event::Host(id.clone(), update.into())).is_err() {
                    return;
                }
            }
        });
        self.look_again();
    }

    fn pair(&self, address: &str, code: &str) {
        let read = || Ok::<_, String>((address.parse::<Address>()?, code.parse::<Code>()?));
        let (address, code) = match read() {
            Ok(read) => read,
            Err(problem) => {
                let state = Pairing::Failed { problem };
                return self.tell(Show::Pairing { state });
            }
        };
        self.tell(Show::Pairing {
            state: Pairing::Trying,
        });
        let (folder, name) = (self.start.folder.clone(), self.start.name.clone());
        let known = self.known.clone();
        let work = async move {
            let device = pair(&folder, &[address], &code, &name).await?;
            let list = spawn_blocking(move || known.list()).await;
            let list = list.map_err(io::Error::other).flatten();
            Ok::<_, String>((device, list.map_err(|error| error.to_string())?))
        };
        self.spawn(work, |core, done| {
            let state = match done {
                Ok((device, list)) => {
                    core.set_devices(&list);
                    Pairing::Done {
                        host: HostId::of(&device.id()),
                        name: device.name,
                    }
                }
                Err(problem) => Pairing::Failed { problem },
            };
            core.tell(Show::Pairing { state });
        });
    }

    // What the hosts say.

    fn hear(&mut self, id: &HostId, update: Update) {
        if let Update::Arrived(arrived) = update {
            let _ = arrived.send(());
            return;
        }
        let is_welcome = matches!(update, Update::Welcome(_));
        let Some(host) = self.host_mut(id) else {
            return;
        };
        let news = host.take(update);
        self.hear_news(id, news);
        if is_welcome {
            self.tell_seen(id);
            self.deliver_all(id);
        }
    }

    fn hear_news(&mut self, id: &HostId, news: Vec<News>) {
        for news in news {
            match news {
                News::Connection => {
                    self.hosts_news.note();
                    self.list_news.note();
                    self.note_talks(id);
                    // A short break isn't worth a word, and a longer one is.
                    self.look_again();
                    if self.host(id).is_some_and(Host::is_connected) {
                        self.follow_again(id);
                    }
                }
                News::Device => {
                    self.hosts_news.note();
                    self.list_news.note();
                    self.tell_around(id);
                    self.note_talks(id);
                }
                News::About => {
                    self.hosts_news.note();
                    self.note_talks(id);
                }
                News::Models => {
                    self.tell_around(id);
                    self.note_talks(id);
                }
                News::Guests => {}
                News::List => {
                    self.list_news.note();
                    self.note_talks(id);
                    self.mark_open_as_read();
                }
                News::Moment(session, moment) => {
                    self.heard_of(SessionKey::new(id, &session), moment);
                }
                News::Session(session) => {
                    if let Some(talk) = self.talk(&SessionKey::new(id, &session)) {
                        talk.about.note();
                    }
                }
                News::Chat(chat) => {
                    if let Some(talk) = self.talk_of(id, &chat) {
                        talk.changed();
                        talk.about.note();
                    }
                }
                News::Opened(chat) => self.arrived(id, &chat),
                News::Gone(channel) => {
                    let mut talks = self.talks.iter_mut();
                    let is_it = |talk: &&mut Talk| {
                        talk.key.host == *id
                            && (talk.chat == channel || talk.key.session == channel)
                    };
                    if let Some(talk) = talks.find(is_it) {
                        talk.trouble = Some(Trouble::Gone);
                        talk.about.note();
                    }
                }
            }
        }
    }

    fn talk_of(&mut self, id: &HostId, chat: &str) -> Option<&mut Talk> {
        let mut talks = self.talks.iter_mut();
        talks.find(|talk| talk.key.host == *id && talk.chat == chat)
    }

    /// Something that everything about the conversations of a host depends on has changed.
    fn note_talks(&mut self, id: &HostId) {
        for talk in self.talks.iter_mut().filter(|talk| talk.key.host == *id) {
            talk.about.note();
        }
    }

    /// Whether a device is there also depends on the time since something has happened.
    fn look_again(&self) {
        let pause = host::PATIENCE + Duration::from_millis(20);
        self.spawn(async move { sleep(pause).await }, |core, ()| {
            core.hosts_news.note();
            core.list_news.note();
            for talk in &mut core.talks {
                talk.about.note();
            }
        });
    }

    fn tell_around(&mut self, id: &HostId) {
        let Some(host) = self.hosts.iter().find(|host| host.id == *id) else {
            return;
        };
        for talk in self.talks.iter_mut().filter(|talk| talk.key.host == *id) {
            set_around(talk, host);
        }
    }

    // Conversations.

    fn open(&mut self, session: SessionKey) {
        let index = self.talks.iter().position(|talk| talk.key == session);
        let talk = match index {
            Some(index) => self.talks.remove(index),
            None => {
                let chat = session.chat();
                let place = self.state.place_in(&session, &chat);
                Talk::new(session.clone(), chat, place)
            }
        };
        self.talks.insert(0, talk);
        let talk = &mut self.talks[0];
        talk.is_open = true;
        talk.told = None;
        talk.about.note();
        talk.show_from_start();
        let desk = self.desks.iter().find(|desk| desk.session == session);
        let text = desk.map(|desk| desk.draft.plain_text());
        self.tell(Show::Draft {
            session: session.clone(),
            text: text.unwrap_or_default(),
        });
        self.follow(&session);
        self.mark_open_as_read();
        self.tidy_up();
    }

    /// Asks the host for everything about a session, and for what changes in it.
    fn follow(&mut self, session: &SessionKey) {
        let Some(host) = self.hosts.iter().find(|host| host.id == session.host) else {
            if let Some(talk) = self.talk(session) {
                talk.trouble = Some(Trouble::Gone);
            }
            return;
        };
        let mut talks = self.talks.iter_mut();
        let Some(talk) = talks.find(|talk| talk.key == *session) else {
            return;
        };
        if talk.is_followed {
            return;
        }
        talk.is_followed = true;
        talk.trouble = None;
        set_around(talk, host);
        let (link, chat) = (host.link.clone(), talk.chat.clone());
        let channel = session.session.clone();
        let session = session.clone();
        let work = async move {
            link.subscribe(&channel, None).await?;
            link.subscribe(&chat, Some(TURNS)).await
        };
        self.spawn(work, move |core, done: Result<(), Failure>| {
            let Err(problem) = done else { return };
            let Some(talk) = core.talk(&session) else {
                return;
            };
            talk.is_followed = false;
            let is_gone = matches!(problem.code(), Some(NOT_FOUND | SESSION_NOT_FOUND));
            talk.trouble = Some(match is_gone {
                true => Trouble::Gone,
                false => Trouble::NotShown(problem.to_string()),
            });
            talk.about.note();
        });
    }

    /// Asks once more for what a host couldn't show.
    fn follow_again(&mut self, id: &HostId) {
        let talks = self.talks.iter();
        let talks = talks.filter(|talk| talk.key.host == *id && talk.is_open && !talk.is_followed);
        let sessions: Vec<SessionKey> = talks.map(|talk| talk.key.clone()).collect();
        sessions.iter().for_each(|session| self.follow(session));
    }

    fn arrived(&mut self, id: &HostId, chat: &str) {
        let Some(host) = self.hosts.iter_mut().find(|host| host.id == *id) else {
            return;
        };
        let document = host.take_document(chat);
        let mut talks = self.talks.iter_mut();
        let talk = talks.find(|talk| talk.key.host == *id && talk.chat == chat);
        if let (Some(talk), Some(state)) = (talk, host.chat(chat)) {
            talk.arrived(document, state);
            set_around(talk, host);
            talk.about.note();
        }
    }

    /// Lets go of conversations that nobody has looked at for a while.
    fn tidy_up(&mut self) {
        while self.talks.len() > KEPT {
            let last = self.talks.iter().rposition(|talk| !talk.is_open);
            let Some(last) = last else { return };
            let talk = self.talks.remove(last);
            if let Some(host) = self.host_mut(&talk.key.host) {
                host.close(&talk.chat);
                host.close(&talk.key.session);
            }
        }
    }

    /// Does what a conversation needs, or what the user wants in it.
    fn carry_out(&mut self, session: &SessionKey, want: Want) {
        let Some(host) = self.hosts.iter().find(|host| host.id == session.host) else {
            return;
        };
        let mut talks = self.talks.iter_mut();
        let Some(talk) = talks.find(|talk| talk.key == *session) else {
            return;
        };
        let (link, chat) = (host.link.clone(), talk.chat.clone());
        let session = session.clone();
        match want {
            Want::Read(read) => {
                let params = read.params(chat);
                let work = async move { link.read(params).await };
                self.spawn(work, move |core, content| {
                    if let Some(talk) = core.talk(&session) {
                        talk.loaded(&read, content.map_err(|problem| problem.to_string()));
                    }
                });
            }
            // Extensions and links have nothing to do with the host here.
            Want::Draw(_) | Want::Open(_) => {}
            want => {
                let action = want.action();
                let refusal = host.refusal(Instant::now());
                if let Some(refusal) = refusal.filter(|_| action.is_some()) {
                    return talk.failed(&want, refusal);
                }
                let cursor = match &want {
                    Want::LoadOlder { cursor } => Some(cursor.clone()),
                    _ => None,
                };
                let work = async move {
                    match (action, cursor) {
                        (Some(action), _) => link.dispatch(&chat, &action).await.map(drop),
                        (None, Some(cursor)) => link.load_older(&chat, &cursor).await,
                        (None, None) => link.sign_in(None).await,
                    }
                };
                self.spawn(work, move |core, done| {
                    if let (Err(problem), Some(talk)) = (done, core.talk(&session)) {
                        talk.failed(&want, problem.to_string());
                    }
                });
            }
        }
    }

    // Prompts.

    fn desk(&mut self, session: &SessionKey) -> &mut Desk {
        let index = self.desks.iter().position(|desk| desk.session == *session);
        let index = index.unwrap_or_else(|| {
            self.desks.push(Desk::new(session.clone()));
            self.desks.len() - 1
        });
        &mut self.desks[index]
    }

    /// Saves what the user has written in a conversation, and brings what they have sent to the host.
    fn desk_changed(&mut self, session: &SessionKey) {
        let saved = self.desk(session).pack();
        self.store.save_draft(saved);
        self.deliver(session);
        if let Some(talk) = self.talk(session) {
            talk.about.note();
        }
    }

    fn write(&mut self, session: &SessionKey, text: &str) {
        let desk = self.desk(session);
        desk.write(text);
        let saved = desk.pack();
        self.store.save_draft(saved);
    }

    fn send(&mut self, session: &SessionKey, text: &str, when: When) {
        let chat = self.host(&session.host);
        let chat = chat.and_then(|host| host.chat(&session.chat())).cloned();
        self.desk(session).send(text, when, chat.as_ref());
        self.desk_changed(session);
        // It only gets a word if it takes a while.
        let (session, pause) = (
            session.clone(),
            outbox::PATIENCE + Duration::from_millis(20),
        );
        self.spawn(async move { sleep(pause).await }, move |core, ()| {
            if let Some(talk) = core.talk(&session) {
                talk.about.note();
            }
        });
    }

    fn take_back(&mut self, session: &SessionKey, prompt: &str) {
        let Some(host) = self.host(&session.host) else {
            return;
        };
        let (link, name) = (host.link.clone(), session.chat());
        let chat = host.chat(&name).cloned();
        if let Some(desk) = self.desks.iter_mut().find(|it| it.session == *session)
            && desk.outbox.take_back(prompt, chat.as_ref()).is_some()
        {
            return self.desk_changed(session);
        }
        let waiting = chat.as_ref();
        let waiting = waiting.and_then(|chat| outbox::find_waiting(chat, prompt));
        let Some(when) = waiting.map(|waiting| When::of(waiting.kind)) else {
            // The agent has just got it.
            return;
        };
        let prompt = prompt.to_owned();
        let work = async move { link.remove_waiting(&name, &prompt, when).await };
        self.spawn(work, |core, done| {
            if let Err(problem) = done {
                core.tell(Show::Problem {
                    text: problem.to_string(),
                });
            }
        });
    }

    /// Takes the next prompt to the host, unless there's one on its way already.
    fn deliver(&mut self, session: &SessionKey) {
        let Some(host) = self.hosts.iter().find(|host| host.id == session.host) else {
            return;
        };
        let mut desks = self.desks.iter_mut();
        let Some(desk) = desks.find(|desk| desk.session == *session) else {
            return;
        };
        let Some(delivery) = desk.outbox.deliver(None, host.is_connected()) else {
            return;
        };
        let to = Destination {
            link: host.link.clone(),
            place: host.place().map(str::to_owned),
            session: session.session.clone(),
            chat: desk.chat.clone(),
            start: None,
            turns: TURNS,
        };
        let written = self.store.written();
        let saved = async move { drop(timeout(LONGEST_SAVE, written).await) };
        let (events, late) = (self.events.clone(), session.clone());
        let tell = move |delay| {
            let session = late.clone();
            let _ = events.send(Event::Then(Box::new(move |core| {
                core.desk(&session).outbox.delayed(delay);
                if let Some(talk) = core.talk(&session) {
                    talk.about.note();
                }
            })));
        };
        let session = session.clone();
        self.spawn(delivery.run(to, saved, tell), move |core, outcome| {
            if let Some(outcome) = outcome {
                core.delivered(&session, outcome);
            }
        });
    }

    fn delivered(&mut self, session: &SessionKey, outcome: Outcome) {
        let mut desks = self.desks.iter_mut();
        let Some(desk) = desks.find(|desk| desk.session == *session) else {
            return;
        };
        match desk.outbox.ended(outcome) {
            None => return,
            Some(Ended::Stuck | Ended::Arrived(_) | Ended::Ready(_)) => {}
            Some(Ended::Refused(sending, _)) if sending.is_removal() => {}
            Some(Ended::Refused(sending, problem)) => {
                // It's nowhere else any more.
                let text = desk.put_back(&sending.prompt);
                self.tell(Show::Returned {
                    session: session.clone(),
                    text,
                });
                self.tell(Show::Problem { text: problem });
            }
        }
        self.desk_changed(session);
    }

    /// There's a connection again, so everything that waited goes out.
    fn deliver_all(&mut self, id: &HostId) {
        let desks = self.desks.iter_mut();
        let desks = desks.filter(|desk| desk.session.host == *id && !desk.outbox.is_empty());
        let waiting: Vec<SessionKey> = desks
            .map(|desk| {
                desk.outbox.connected();
                desk.session.clone()
            })
            .collect();
        waiting.iter().for_each(|session| self.deliver(session));
    }
    // What the user has seen, and what they should know.

    /// Somebody who looks at a conversation has seen what's new in it.
    fn mark_open_as_read(&mut self) {
        if !self.is_visible {
            return;
        }
        let open = self.talks.iter().filter(|talk| talk.is_open);
        let open: Vec<SessionKey> = open.map(|talk| talk.key.clone()).collect();
        for key in open {
            self.end_notice(&key);
            let Some(host) = self.host_mut(&key.host) else {
                continue;
            };
            let entry = host.sessions.get(&key.session);
            if entry.is_none_or(|entry| entry.is_read || entry.is_busy()) {
                continue;
            }
            let news = host.mark_read(&key.session);
            // It isn't news for whoever has done it.
            for news in news {
                if let News::List = news {
                    self.list_news.note();
                }
            }
            self.tell_seen(&key.host);
        }
    }

    /// Lets a host know what the user has seen there, unless they may only watch.
    fn tell_seen(&mut self, id: &HostId) {
        let Some(host) = self.host_mut(id) else {
            return;
        };
        let link = host.link.clone();
        for session in host.take_seen() {
            let (link, id) = (link.clone(), id.clone());
            let mark = {
                let session = session.clone();
                async move { link.mark_read(&session, true).await }
            };
            self.spawn(mark, move |core, done| {
                if let Err(problem) = done {
                    tracing::warn!("can't mark a session as read: {problem}");
                    // It may be that the user has just lost the right to do that.
                    if let Some(host) = core.host_mut(&id) {
                        host.keep_seen(session);
                    }
                }
            });
        }
    }

    fn heard_of(&mut self, key: SessionKey, moment: Moment) {
        if moment == Moment::Over {
            return self.end_notice(&key);
        }
        self.spawn(async { sleep(NOTICE_PAUSE).await }, move |core, ()| {
            core.give_notice(key, moment);
        });
    }

    fn end_notice(&mut self, key: &SessionKey) {
        for session in self.notices.extract_if(.., |it| it == key) {
            (self.show)(Show::NoticeOver { session });
        }
    }

    fn give_notice(&mut self, key: SessionKey, moment: Moment) {
        let is_open = self.talks.iter().any(|it| it.is_open && it.key == key);
        if self.is_visible && is_open {
            return;
        }
        let Some(host) = self.host(&key.host) else {
            return;
        };
        let Some(entry) = host.sessions.get(&key.session) else {
            return;
        };
        let (kind, text) = match (moment, entry.state) {
            (Moment::Asks, SessionState::Asks) if host.can_change() => {
                (NoticeKind::Asks, "The agent needs your answer.".to_owned())
            }
            (Moment::Asks, SessionState::Asks) => {
                (NoticeKind::Asks, "The agent needs an answer.".to_owned())
            }
            (Moment::Failed, SessionState::Failed) if !entry.is_read => {
                (NoticeKind::Failed, "The agent couldn't go on.".to_owned())
            }
            (Moment::Done, SessionState::New) => {
                let words = host.chat(&key.chat()).and_then(prompts::last_words);
                let words = words.unwrap_or_else(|| "The agent is done.".into());
                (NoticeKind::Done, words)
            }
            // It isn't like that any more, or somebody has seen it.
            _ => return,
        };
        let notice = Notice {
            session: key.clone(),
            kind,
            title: entry.title.clone(),
            place: host.place().unwrap_or_default().to_owned(),
            text,
        };
        if !self.notices.contains(&key) {
            self.notices.push(key);
        }
        self.tell(Show::Notice { notice });
    }
}

async fn at(time: Option<Instant>) {
    match time {
        Some(time) => sleep_until(time.into()).await,
        None => std::future::pending().await,
    }
}

/// Runs something that waits for the disk. `None` if it has crashed.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    spawn_blocking(work).await.ok()
}

fn set_around(talk: &mut Talk, host: &Host) {
    let models = host.models.iter();
    let models = models.map(|model| (model.id.clone(), model.name.clone()));
    talk.set_around(host.place(), !host.can_change(), models.collect());
}

fn show_host(host: &Host, now: Instant) -> message::Host {
    use kedge_desktop::link::Connection as State;
    let device = host.device.as_ref();
    let (connection, problem) = match &host.connection {
        State::Connected { .. } => (Connection::There, None),
        State::NoHost(why) if host.is_locked_out() => (Connection::LockedOut, Some(why.clone())),
        State::NoHost(why) => (Connection::Away, Some(why.clone())),
        State::Starting => (Connection::Connecting, None),
        State::Lost { .. } if host.is_there(now) => (Connection::Connecting, None),
        State::Lost { .. } => (Connection::Away, None),
    };
    let seen = device.and_then(|device| device.seen);
    let about = host.about.as_ref();
    message::Host {
        id: host.id.clone(),
        name: host.place().unwrap_or_default().to_owned(),
        address: device.and_then(|device| device.address.clone()),
        can_change: host.can_change(),
        connection,
        problem,
        seen: seen.map(|seen| seen.as_millisecond()),
        version: about.map(|about| about.identity.version.clone()),
    }
}

/// Everything about a conversation, except for its rows.
fn about(host: Option<&Host>, talk: &Talk, desk: Option<&Desk>, now: Instant) -> message::Talk {
    let trouble = talk.trouble.as_ref();
    let is_gone = host.is_none() || trouble == Some(&Trouble::Gone);
    let trouble = match trouble {
        _ if is_gone => Some("This session doesn't exist any more.".to_owned()),
        Some(Trouble::NotShown(why)) => Some(format!("This session can't be opened. {why}")),
        _ => None,
    };
    let Some(host) = host else {
        return message::Talk {
            trouble,
            is_gone,
            ..message::Talk::default()
        };
    };
    let session = talk.key.session.as_str();
    let entry = host.sessions.get(session);
    let state = host.session(session);
    let chat = host.chat(&talk.chat);
    let extra = state.map(host::extra).unwrap_or_default();
    let title = entry.map(|entry| &entry.title);
    let title = title.or_else(|| Some(&state?.title));
    let folder = entry.and_then(|entry| entry.folder.as_ref());
    let project = entry.map(|entry| entry.project.name.clone());
    let turn = chat.and_then(|chat| Some(chat.active_turn.as_ref()?.id.clone()));
    let notes = Note::all(host, session, &talk.chat).into_iter();
    let notes = notes.map(|note| message::Note {
        text: note.text(host.place()),
        is_obstacle: note.obstacle().is_some(),
    });
    message::Talk {
        title: title.cloned().unwrap_or_default(),
        project: project.filter(|name| !name.is_empty()),
        place: host.place().unwrap_or_default().to_owned(),
        folder: folder.map(|folder| host.paths.show(folder)),
        is_trusted: extra.trusted,
        model: extra.model.map(|choice| describe(&choice, host)),
        is_stopping: talk.stopping.is_some() && talk.stopping == turn,
        turn,
        is_asking: chat.is_some_and(host::is_asking),
        is_there: host.is_there(now),
        only_watched: host.only_watched(),
        trouble,
        is_gone,
        is_coming: !talk.is_there(),
        notes: notes.collect(),
        waiting: waiting(chat, desk),
    }
}

/// A model and how hard it thinks, in words.
fn describe(choice: &ModelSelection, host: &Host) -> String {
    let name = host.model(&choice.id).map(|model| &model.name);
    let name = name.unwrap_or(&choice.id);
    match host::level(choice) {
        Some(level) => format!("{name} · {level}"),
        None => name.clone(),
    }
}

/// The prompts that the agent doesn't have yet, in the order in which it gets them.
fn waiting(chat: Option<&ChatState>, desk: Option<&Desk>) -> Vec<message::Waiting> {
    let there = chat.and_then(|chat| chat.queued_messages.as_ref());
    let mut there: Vec<_> = there.into_iter().flatten().collect();
    there.sort_by_key(|it| it.kind != Some(PendingMessageKind::Steering));
    let there = there.into_iter().map(|waiting| message::Waiting {
        id: waiting.id.clone(),
        line: prompts::line(&prompts::prompt(&waiting.message)),
        when: When::of(waiting.kind),
        is_there: true,
        problem: None,
    });
    let here = desk.into_iter().flat_map(|desk| desk.outbox.slow(chat));
    let here = here.map(|sending| message::Waiting {
        id: sending.name.clone(),
        line: sending.line.clone(),
        when: sending.when,
        is_there: false,
        problem: sending.problem.clone(),
    });
    there.chain(here).collect()
}
