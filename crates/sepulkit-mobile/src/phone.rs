//! The task that owns everything the app knows.
//!
//! It takes what the user wants and what the hosts say, one after the other, and never waits for
//! anything in between. Work that takes a while happens in other tasks, and comes back as an event
//! with what follows from it.

mod background;
mod commands;
mod ears;
mod files;
mod images;
mod manage;
mod panels;
mod shelf;
mod start;

use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use ahp_types::{
    common::Uri,
    errors::ahp_error_codes::{NOT_FOUND, SESSION_NOT_FOUND},
    state::{ChatOrigin, ChatState, ModelSelection, PendingMessageKind},
};
use jiff::Timestamp;
use sepulkit_desktop::{
    automations::own_choice,
    host::{self, Device, Host, News},
    key::{HostId, SessionKey},
    link::{Connector, Engine, Update},
    memory::Notebook,
    mentions::Mentions,
    message as prompts,
    notice::{self, Notice as Hurdle},
    outbox::{self, Destination, Ended, NewSession, Outcome},
    sessions::{Entry, Wish},
    several,
    store::{self, Start as NewStart, State, Store},
    waiting::{usual, waits_for},
    words,
    work::When,
};
use sepulkit_link::{
    automations::AUTOMATIONS,
    client::{Failure, NOT_WELCOME, Options, Patience, Target, Watched},
    extension::SessionExtra,
    remote::{
        invitation::Invitation,
        known::{self, Known},
        pairing::pair,
        reach::Way,
    },
};
use sepulkit_text::find::Words;
use sepulkit_transcript::{document::Mention, want::Want};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    task::spawn_blocking,
    time::{sleep, sleep_until, timeout},
};

use self::{
    commands::Unsure,
    ears::{Ear, last_seen},
    images::Added,
    panels::Offers,
    shelf::{Files, Reason, Shelf, is_forgotten},
};
use crate::{
    desk::{Desk, files_in},
    list::{self, Wanted},
    message::{self, Alerts, AllowsAll, Connection, Notice, Order, Pairing, Scope, Show, Spot},
    pace::Pace,
    panel::Panel,
    talk::{Talk, Trouble},
};

/// What the app is called when it says hello to a host.
const NAME: &str = "sepulkit-android";

/// How many turns come at first. Older ones follow when the user gets there.
const TURNS: u32 = 10;

/// So many conversations stay as they are, so that going back to one takes no time.
const KEPT: usize = 3;

const HOSTS_PAUSE: Duration = Duration::from_millis(100);
const LIST_PAUSE: Duration = Duration::from_millis(250);

/// The same while the user looks for something, because then they wait for it.
const SEARCH_PAUSE: Duration = Duration::from_millis(80);

/// So many conversations with the same words are enough for a phone. Each answer has to get here, often over a
/// mobile network.
const MOST_MENTIONS: u32 = 50;

/// A prompt goes out after this, even if it isn't on the disk yet. If that's full, waiting doesn't
/// help.
const LONGEST_SAVE: Duration = Duration::from_secs(1);

/// Where the user is in a conversation is saved this often at most.
const SAVE_PAUSE: Duration = Duration::from_secs(1);

/// So many events are taken before something is shown again.
const AT_ONCE: usize = 200;

/// What Kotlin says at the start.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {
    /// Everything that the app saves is in here.
    pub folder: PathBuf,
    /// Images that can be loaded again are in here. Android may delete them.
    pub pictures: PathBuf,
    /// What this phone is called.
    pub name: String,
    pub version: String,
}

/// The half of the app that decides, for the one that draws. It ends when this is gone.
pub struct Phone {
    events: UnboundedSender<Event>,
    engine: Option<Engine>,
    turns: Arc<AtomicU64>,
}

impl Phone {
    /// `show` is called on another thread, and never twice at the same time. It mustn't wait.
    pub fn start(start: Start, show: impl Fn(Show) + Send + Sync + 'static) -> io::Result<Self> {
        let show: Arc<dyn Fn(Show) + Send + Sync> = Arc::new(show);
        let last_word = show.clone();
        let engine = Engine::start()?;
        let app = start.folder.join("app");
        let files = Files::new(&engine.connector());
        let shelf = Shelf::new(app.join("talks"), files.clone());
        let store = Store::new(app)?;
        let (events, queue) = unbounded_channel();
        let turns = Arc::<AtomicU64>::default();
        let core = Core {
            turns: turns.clone(),
            known: Known::new(&start.folder),
            start,
            show,
            events: events.clone(),
            connector: engine.connector(),
            store,
            files,
            shelf,
            state: State::default(),
            desks: Vec::new(),
            has_list: false,
            hosts: Vec::new(),
            ears: Vec::new(),
            talks: Vec::new(),
            is_visible: false,
            is_in_front: false,
            rows: Vec::new(),
            at: None,
            leaves: None,
            touched: None,
            listens: false,
            works: None,
            checks: 0,
            has_checked: false,
            is_awake: false,
            connections: 0,
            looks: 0,
            loading: HashSet::new(),
            loaded: 0,
            with_extensions: HashSet::new(),
            offers: HashMap::new(),
            unsure: HashMap::new(),
            questions: 0,
            goes_along: several::Files::default(),
            emptied: HashSet::new(),
            locked_out: HashSet::new(),
            panels: Vec::new(),
            wanted: Wanted::default(),
            mentions: Mentions::default(),
            going_to: None,
            notices: HashMap::new(),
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
            turns,
        })
    }

    /// How often it has looked for something to do. While nothing happens, that stays the same, or the
    /// battery would soon be empty.
    pub fn turns(&self) -> u64 {
        self.turns.load(Ordering::Relaxed)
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
    /// What a device says. The number says over which connection.
    Host(HostId, u64, Box<Update>),
    /// What a device needs the user for. The number says who has heard it.
    Watched(HostId, u64, Watched),
    /// Some work is done, and this is what follows from it.
    Then(Box<dyn FnOnce(&mut Core) + Send>),
}

struct Core {
    /// See [`Phone::turns`].
    turns: Arc<AtomicU64>,
    start: Start,
    show: Arc<dyn Fn(Show) + Send + Sync>,
    events: UnboundedSender<Event>,
    connector: Connector,
    store: Store,
    /// For everything that's from a device. What the user has written is in the `store`.
    files: Files,
    shelf: Shelf,
    /// Where the user was in each conversation.
    state: State,
    desks: Vec<Desk>,
    known: Known,
    /// Whether the list of devices could be read. Before that, nobody has forgotten one.
    has_list: bool,
    hosts: Vec<Host>,
    /// One for each of them.
    ears: Vec<Ear>,
    /// The ones that were open lately. The last one comes first.
    talks: Vec<Talk>,
    is_visible: bool,
    is_in_front: bool,
    /// The list on the screen says that these need somebody.
    rows: Vec<SessionKey>,
    /// This conversation is on the screen. The ones before it can still be open.
    at: Option<SessionKey>,
    /// Whoever has left the app a moment ago may be back until then.
    leaves: Option<Instant>,
    /// When somebody has touched the phone for the last time.
    touched: Option<Instant>,
    /// Whether the user wants to hear from their agents while the app is closed.
    listens: bool,
    /// Until then, the phone works for what has to get to a device, although nobody looks.
    works: Option<Instant>,
    /// So many times, it's finding out whether the devices are still there.
    checks: usize,
    /// It has done that, and Kotlin doesn't know it yet.
    has_checked: bool,
    /// Whether the phone has to stay awake, as far as Kotlin knows.
    is_awake: bool,
    /// How many connections there were since the start.
    connections: u64,
    /// How often the user has asked for folders, and how often they've got an answer.
    looks: u64,
    /// The images that are on their way here.
    loading: HashSet<(String, Option<u32>)>,
    /// How many have arrived since the app has looked last whether they need too much space.
    loaded: usize,
    /// The devices whose extensions this follows, and what those have for the user.
    with_extensions: HashSet<HostId>,
    offers: HashMap<HostId, Offers>,
    /// The commands of extensions that need a yes first, by the numbers of the questions.
    unsure: HashMap<u64, Unsure>,
    /// How many of these questions there were since the start.
    questions: u64,
    /// What else goes, if the user says yes to the last question before something is deleted.
    goes_along: several::Files,
    /// Nothing of what's on these stays here, because the phone may be lost, see [`Core::empty`].
    emptied: HashSet<HostId>,
    /// These didn't let the phone in the last time, see [`Core::lock_out`].
    locked_out: HashSet<HostId>,
    /// The panels that were open lately. The last one comes first.
    panels: Vec<Panel>,
    wanted: Wanted,
    /// What was said about what the user looks for.
    mentions: Mentions,
    /// A place that the user wants to see as soon as they open this conversation.
    going_to: Option<(SessionKey, Spot)>,
    /// The notifications that are there, as Kotlin knows them.
    notices: HashMap<SessionKey, Notice>,
    hosts_news: Pace,
    list_news: Pace,
    state_news: Pace,
    told_hosts: Option<Vec<message::Host>>,
    told_list: Option<message::List>,
}

impl Core {
    async fn run(mut self, mut queue: UnboundedReceiver<Event>) {
        self.load();
        let mut trouble = self.store.problem();
        loop {
            self.turns.fetch_add(1, Ordering::Relaxed);
            let now = Instant::now();
            let due = [self.rest(now), self.show_news(now)];
            let due = due.into_iter().flatten().min();
            self.tell_awake(now);
            let first = tokio::select! {
                biased;
                event = queue.recv() => match event {
                    Some(event) => Some(event),
                    None => return,
                },
                () = at(due) => None,
                Ok(()) = trouble.changed() => {
                    let problem = trouble.borrow_and_update().clone();
                    self.tell(Show::NotSaved { problem });
                    None
                }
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
            Event::Host(id, number, update) => {
                let mut ears = self.ears.iter();
                // What's from an earlier one can still have been on its way.
                if ears.any(|ear| ear.host == id && ear.number == number) {
                    self.hear(&id, *update);
                }
            }
            Event::Watched(id, number, news) => self.hear_watched(&id, number, news),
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

    /// The same, but it begins now. So what begins one after the other gets to a host in this order. As tasks
    /// of their own, the second one could be faster.
    fn begin<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        then: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        let mut work = Box::pin(work);
        let begun = work.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        let rest = async move {
            match begun {
                Poll::Ready(result) => result,
                Poll::Pending => work.await,
            }
        };
        self.spawn(rest, then);
    }

    /// Shows everything that's new and due. Returns when something is due the next time.
    fn show_news(&mut self, now: Instant) -> Option<Instant> {
        let next_answer = self.search(now);
        if self.hosts_news.take(now) {
            let hosts = self.hosts.iter().map(|host| {
                let is_locked_out = self.locked_out.contains(&host.id);
                show_host(host, self.ear(&host.id), is_locked_out, now)
            });
            let hosts: Vec<_> = hosts.collect();
            if self.told_hosts.as_ref() != Some(&hosts) {
                self.told_hosts = Some(hosts.clone());
                self.tell(Show::Hosts { hosts });
            }
        }
        if self.list_news.take(now) {
            let hosts = self.hosts.iter();
            let old = hosts.filter(|host| is_forgotten(host, self.ear(&host.id)));
            let old: Vec<&HostId> = old.map(|host| &host.id).collect();
            // Whoever has found a phone that was locked out can't read what its owner has written. That's
            // there again as soon as the two are paired again.
            let desks = self.desks.iter();
            let desks = desks.filter(|desk| !self.locked_out.contains(&desk.session.host));
            let desks: Vec<&Desk> = desks.collect();
            let (wanted, mentions) = (&self.wanted, &self.mentions);
            let list = list::arrange(&self.hosts, &desks, wanted, mentions, &old, now);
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
            .chain(next_answer)
            .min();
        for index in 0..self.talks.len() {
            let next = self.show_talk(index, now);
            due = [due, next].into_iter().flatten().min();
        }
        let next = self.show_panels(now);
        [due, next].into_iter().flatten().min()
    }

    /// Asks all devices that are there what was said about what the user looks for. Returns when to look at it
    /// again, if nothing happens until then.
    fn search(&mut self, now: Instant) -> Option<Instant> {
        if !self.is_visible {
            return None;
        }
        let step = self.mentions.step(self.hosts.iter(), now);
        for (host, text) in step.questions {
            let Some(link) = self.host(&host).map(|host| host.link.clone()) else {
                continue;
            };
            let asked = text.clone();
            let work = async move { link.find_text(&asked, MOST_MENTIONS).await };
            self.spawn(work, move |core, found| {
                core.mentions.take(&host, &text, found, Instant::now());
            });
        }
        if step.has_news {
            self.list_news.note();
        }
        step.due
    }

    fn show_talk(&mut self, index: usize, now: Instant) -> Option<Instant> {
        let session = self.talks[index].key.clone();
        let host = self.hosts.iter().find(|host| host.id == session.host);
        let desk = self.desks.iter().find(|desk| desk.session == session);
        let ear = self.ears.iter().find(|ear| ear.host == session.host);
        let silent_since = ear.and_then(|ear| ear.silent_since);
        let talk = &mut self.talks[index];
        let chat = host.and_then(|host| host.chat(&talk.chat));
        let rows = talk.take_rows(chat, now);
        let wants = talk.take_wants();
        let (ready, next_look) = talk.look_at_questions(now);
        let is_open = talk.is_open;
        let mut shows = Vec::new();
        if is_open && talk.about.take(now) {
            let about = about(host, silent_since, talk, desk, now);
            if talk.told.as_ref() != Some(&about) {
                talk.told = Some(about.clone());
                shows.push(Show::Talk {
                    session: session.clone(),
                    talk: about.into(),
                });
            }
        }
        if let Some(rows) = rows {
            shows.push(Show::Rows {
                session: session.clone(),
                is_new: rows.is_new,
                changes: rows.changes,
                place: rows.place,
                opened: rows.opened,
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
        // Some of them don't work, and that has to be shown, too.
        let due = if wants.is_empty() { due } else { Some(now) };
        for want in wants {
            self.carry_out(&session, want);
        }
        due
    }

    // What the user wants.

    fn obey(&mut self, order: Order) {
        match order {
            Order::Look { is_visible } => self.look(is_visible),
            Order::Front { is_in_front } => self.come_to_front(is_in_front),
            Order::At { rows, session } => {
                (self.rows, self.at) = (rows, session);
                self.has_seen();
            }
            Order::Touched => self.touch(),
            Order::Listen { always } => self.listens = always,
            Order::Check => self.check(),
            Order::PutAway { session } => drop(self.put_away(&session)),
            Order::NetworkChanged => {
                self.hosts.iter().for_each(|host| host.link.look_again());
                self.ears.iter().for_each(Ear::look_again);
            }
            Order::Pair { address, code } => {
                let read = || Ok(Invitation::new(code.parse()?, [address.parse()?]));
                self.pair(read());
            }
            Order::PairWith { invitation } => self.pair(invitation.parse()),
            Order::Forget { host } => self.change_known(move |known| {
                let device = host.device().ok_or("There's no such device.")?;
                known.forget(&device).map_err(|error| error.to_string())
            }),
            Order::Rename { host, name } => self.change_known(move |known| {
                let device = host.device().ok_or("There's no such device.")?;
                known.rename(&device, &name).map(drop)
            }),
            Order::Settle { host, way } => {
                let Some(host) = self.host(&host) else { return };
                match host.refusal(Instant::now()) {
                    Some(text) => self.tell(Show::Problem { text }),
                    None => self.try_to(way.go(host.link.clone())),
                }
            }
            Order::Retitle { session, title } => self.retitle(&session, &title),
            Order::Archive {
                session,
                is_archived,
            } => self.archive(&session, is_archived),
            Order::ArchiveAll {
                host,
                sessions,
                is_archived,
            } => self.archive_all(&host, sessions, is_archived),
            Order::MarkRead { session, is_read } => self.mark_read(&session, is_read),
            Order::ReadAll { host, sessions } => self.read_all(&host, sessions),
            Order::Ask { fate, sessions } => self.ask(fate, &sessions),
            Order::Decide { fate, sessions } => self.decide(fate, &sessions),
            Order::Delete { session, is_unsent } => self.delete(&session, is_unsent),
            Order::List {
                search,
                most,
                is_archive,
                open_runs,
                has_mentions,
                full,
                open,
            } => {
                let text = if has_mentions { &*search } else { "" };
                // Kotlin knows which parts the user wants to see all of.
                self.mentions.look_for(text, &mut Wish::default());
                let is_searching = !search.trim().is_empty();
                self.list_news.set_pause(match is_searching {
                    true => SEARCH_PAUSE,
                    false => LIST_PAUSE,
                });
                self.wanted = Wanted {
                    search,
                    most,
                    is_archive,
                    open_runs,
                    full,
                    open: open.into_iter().collect(),
                };
                self.list_news.note();
            }
            Order::LookInto { host, folder } => self.look_into(host, folder),
            Order::WorkIn {
                host,
                folder,
                session,
            } => self.work_in(host, &folder, session),
            Order::Open {
                session,
                folder,
                chat,
            } => {
                if let Some(folder) = folder {
                    self.start_again(&session, folder);
                }
                let chat = chat.unwrap_or_else(|| session.chat());
                self.open(session, chat);
            }
            Order::GoTo { session, spot } => self.going_to = Some((session, spot)),
            Order::Close { session } => {
                if let Some(talk) = self.talk(&session) {
                    talk.is_open = false;
                }
                self.keep(&session);
                self.forget_if_empty(&session);
                self.has_seen();
                self.tidy_up();
            }
            Order::Trust {
                session,
                is_trusted,
            } => self.trust(&session, is_trusted),
            Order::UseModel { session, choice } => self.use_model(&session, &choice),
            Order::HideNote { session, text } => {
                if let Some(talk) = self.talk(&session) {
                    talk.hidden.push(text);
                    talk.about.note();
                }
            }
            Order::StopBackground { session, command } => self.stop_background(&session, command),
            Order::ShowOutput { session, command } => self.show_output(&session, command),
            Order::HideEnd { session, command } => {
                if let Some(talk) = self.talk(&session) {
                    talk.hidden.push(command);
                    talk.about.note();
                }
            }
            Order::Again { session } => {
                if let Some(talk) = self.talk(&session) {
                    talk.is_followed = false;
                }
                self.follow(&session);
            }
            Order::See {
                session,
                first,
                last,
                share,
                is_end,
                is_moved,
            } => {
                let Some(talk) = self.talk(&session) else {
                    return;
                };
                if talk.see((first, last), share, is_end, is_moved) {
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
            Order::Undo {
                session,
                row,
                answer,
            } => {
                if let Some(talk) = self.looked_at(&session) {
                    talk.undo(row, answer, Instant::now());
                }
                self.carry_out_all(&session);
            }
            Order::Copy { session, row } => {
                let text = self.talk(&session).and_then(|talk| talk.copy(row));
                self.tell(match text {
                    Some(text) => Show::Copied { text },
                    None => Show::Problem {
                        text: "There's nothing to copy.".into(),
                    },
                });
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
                answer,
            } => {
                let Some(talk) = self.looked_at(&session) else {
                    return;
                };
                if !talk.answer(question, ticket, answer, Instant::now()) {
                    let text = "The question has changed, so your answer didn't count. Have a \
                                look at it again.";
                    self.tell(Show::Problem { text: text.into() });
                }
                self.carry_out_all(&session);
            }
            Order::AskAgain { session } => self.ask_again(&session),
            Order::Stop { session } => {
                if let Some(talk) = self.looked_at(&session) {
                    talk.stop();
                }
                self.carry_out_all(&session);
            }
            Order::Resume { session, turn } => {
                if let Some(talk) = self.looked_at(&session) {
                    talk.resume(turn);
                }
                self.carry_out_all(&session);
            }
            Order::LoadImage {
                session,
                image,
                most,
            } => self.load_image(&session, image, most),
            Order::Attach {
                session,
                file,
                name,
                media_type,
                width,
                height,
            } => {
                let added = Added {
                    file,
                    name,
                    media_type,
                    width,
                    height,
                };
                self.attach(session, added);
            }
            Order::AttachFile {
                session,
                file,
                name,
            } => self.attach_file(session, file, name),
            Order::Detach { session, id } => self.detach(&session, &id),
            Order::Write { session, text } => {
                // The keyboard is another window, so Android doesn't say that they've touched the phone.
                self.touch();
                self.write(&session, &text);
            }
            Order::MoveDraft { from, to } => self.move_draft(&from, &to),
            Order::Send {
                session,
                text,
                when,
            } => self.send(&session, &text, when),
            Order::TakeBack { session, prompt } => self.take_back(&session, &prompt),
            Order::OpenPanel { panel } => self.open_panel(panel),
            Order::ClosePanel { panel } => self.close_panel(&panel),
            Order::InPanel { panel, what } => self.in_panel(&panel, what),
            Order::Confirm { number, is_yes } => self.confirm(number, is_yes),
        }
    }

    /// Does something that the user wants. If it doesn't work, they hear why.
    fn try_to(&self, work: impl Future<Output = Result<(), Failure>> + Send + 'static) {
        self.begin(work, |core, done| match done {
            // They know why there's no connection any more, see `clear_out`.
            Ok(()) | Err(Failure::Closed) => {}
            Err(problem) => core.tell(Show::Problem {
                text: problem.to_string(),
            }),
        });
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
        files::tidy_up(self.store.folder());
        self.state = loaded.state;
        for mut saved in loaded.drafts {
            store::load_images(self.store.folder(), &mut saved.draft);
            self.find_files(&mut saved.draft);
            self.desks.push(Desk::unpack(saved));
        }
        self.store.started_well();
        self.make_room();
        match self.known.list() {
            Ok(devices) => {
                self.set_devices(&devices);
                self.forget_strangers();
                self.find_locked_out();
                self.forget_old();
            }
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
        self.has_list = true;
        let is_there = |id: &HostId| devices.iter().any(|it| HostId::of(&it.id()) == *id);
        let gone = self.hosts.extract_if(.., |host| !is_there(&host.id));
        let gone: Vec<Host> = gone.collect();
        for host in gone {
            self.has_forgotten(&host);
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
            self.connect(self.hosts.len(), id, device);
        }
        self.hosts_news.note();
        self.list_news.note();
    }

    /// The user doesn't want anything from this device any more, so nothing of it stays here.
    fn has_forgotten(&mut self, host: &Host) {
        for mut desk in self.desks.extract_if(.., |it| it.session.host == host.id) {
            // Otherwise, prompts from long ago would go out if the two are paired again.
            desk.outbox.give_back();
            self.store.remove_draft(&desk.session, &desk.chat);
        }
        self.emptied.remove(&host.id);
        self.locked_out.remove(&host.id);
        let rest = self.clear_out(&host.id, &host.link, Reason::Forgotten);
        self.spawn(rest, |_, ()| {});
    }

    /// Where the app remembers something about a device: in `devices` which sessions it has, and in
    /// `heard` what the user knows of them.
    fn memory(&self, id: &HostId, kind: &str) -> PathBuf {
        let name = format!("{}.json", id.file_name());
        self.store.folder().join(kind).join(name)
    }

    /// Looks for this device from now on. It gets this place among the others.
    fn connect(&mut self, place: usize, id: HostId, device: Device) {
        let Some(there) = id.device() else { return };
        let options = Options {
            to: Target::There(Way {
                folder: self.start.folder.clone(),
                device: there,
            }),
            name: NAME.into(),
            version: self.start.version.clone(),
            patience: Patience::THERE,
        };
        let notebook = Notebook::new(self.memory(&id, "devices"), self.store.clone());
        let (link, mut updates) = self.connector.connect(options, Some(notebook));
        // Android may only have started the app to find out whether somebody is needed.
        let rests = !self.is_here(Instant::now());
        link.pause(rests);
        self.connections += 1;
        let number = self.connections;
        let heard = self.memory(&id, "heard");
        self.ears.push(Ear::new(id.clone(), number, heard, rests));
        let host = Host::there(id.clone(), link, device);
        self.hosts.insert(place, host);
        let events = self.events.clone();
        self.connector.spawn(async move {
            while let Some(update) = updates.recv().await {
                let event = Event::Host(id.clone(), number, update.into());
                if events.send(event).is_err() {
                    return;
                }
            }
        });
        self.look_again();
    }

    fn pair(&self, invitation: Result<Invitation, String>) {
        let Invitation { code, addresses } = match invitation {
            Ok(invitation) => invitation,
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
            let device = pair(&folder, &addresses, &code, &name).await?;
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
        if let Update::Extensions(update) = update {
            return self.hear_extensions(id, update);
        }
        let is_welcome = matches!(update, Update::Welcome(_));
        let is_list = matches!(update, Update::Sessions(_));
        if let Update::SessionRemoved(session) = &update {
            self.shelf.remove(&SessionKey::new(id, session));
        }
        let Some(host) = self.host_mut(id) else {
            return;
        };
        let news = host.take(update);
        if is_list {
            let all = host.sessions.iter().map(|entry| entry.key.clone());
            let all = all.collect();
            self.shelf.keep_only(id, all);
        }
        self.hear_news(id, news);
        if is_welcome {
            self.let_in(id);
            self.tell_seen(id);
            self.deliver_all(id);
            self.follow_automations(id);
            self.has_seen();
        }
    }

    fn hear_news(&mut self, id: &HostId, news: Vec<News>) {
        for news in news {
            match news {
                News::Connection => {
                    match self.host(id) {
                        Some(host) if host.is_locked_out() => self.lock_out(id),
                        Some(host) if !host.is_connected() => self.forget_old(),
                        _ => {}
                    }
                    self.note_silence(id);
                    self.hosts_news.note();
                    self.list_news.note();
                    self.note_talks(id);
                    // A short break isn't worth a word, and a longer one is.
                    self.look_again();
                    if self.host(id).is_some_and(Host::is_connected) {
                        self.follow_again(id);
                        self.listen_again(id);
                    }
                }
                News::Device => {
                    self.hosts_news.note();
                    self.list_news.note();
                    self.tell_around(id);
                    self.note_talks(id);
                    self.look_at_extensions(id);
                }
                News::About => {
                    self.hosts_news.note();
                    if self.host(id).is_some_and(Host::has_several_sources) {
                        // Only now it's certain what their names are.
                        self.tell_models(id);
                    }
                    self.tell_around(id);
                    self.note_talks(id);
                    self.settle(id);
                    if self.host(id).is_some_and(|host| host.waiting.is_some()) {
                        // Another version is ready. It's only worth a word if that takes a while.
                        self.look_again();
                    }
                }
                News::Models => {
                    self.tell_models(id);
                    self.tell_around(id);
                    self.note_talks(id);
                }
                News::Guests => {}
                // The list says what has come of their runs.
                News::Automations => self.list_news.note(),
                News::List => {
                    self.list_news.note();
                    self.tell_scopes(id);
                    self.note_talks(id);
                    self.settle(id);
                    self.has_seen();
                }
                // The device says that in another way, see `ears`.
                News::Moment(..) => {}
                News::Session(session) => {
                    self.tell_scopes(id);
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
                        self.shelf.remove(&talk.key);
                    }
                }
            }
        }
    }

    /// After each start, a device can have another version of Sepulkit. An older one doesn't know what an
    /// automation is, so nobody waits for this.
    fn follow_automations(&self, id: &HostId) {
        let Some(host) = self.host(id) else { return };
        let (link, id) = (host.link.clone(), id.clone());
        let follow = async move { link.subscribe(AUTOMATIONS, None).await };
        self.spawn(follow, move |core, done| {
            let Err(problem) = done else { return };
            tracing::info!("a device doesn't show its automations: {problem}");
            let is_unknown = problem.code() == Some(NOT_FOUND);
            if let Some(host) = core.host_mut(&id).filter(|_| is_unknown) {
                host.lack_automations();
            }
        });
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

    fn tell_around(&mut self, id: &HostId) {
        let Some(host) = self.hosts.iter().find(|host| host.id == *id) else {
            return;
        };
        for talk in self.talks.iter_mut().filter(|talk| talk.key.host == *id) {
            set_around(talk, host);
        }
    }

    /// Whether one of the conversations is a run of an automation can be news, too.
    fn tell_scopes(&mut self, id: &HostId) {
        let Some(host) = self.hosts.iter().find(|host| host.id == *id) else {
            return;
        };
        for talk in self.talks.iter_mut().filter(|talk| talk.key.host == *id) {
            talk.set_scope(start::scope(host, &talk.key.session));
        }
    }

    // Conversations.

    fn open(&mut self, session: SessionKey, chat: Uri) {
        if self.locked_out.contains(&session.host) {
            // Android has brought somebody back to where they were before that.
            return self.tell(Show::Forgotten { host: session.host });
        }
        self.leave_other_chat(&session, &chat);
        let spot = self.going_to.take().filter(|(to, _)| *to == session);
        let mention = spot.and_then(|(_, spot)| {
            Some(Mention {
                words: Words::new(&spot.words)?,
                turn: spot.turn,
                part: spot.part,
            })
        });
        let index = self.talks.iter().position(|talk| talk.key == session);
        let talk = match index {
            Some(index) => self.talks.remove(index),
            None => {
                let place = self.state.place_in(&session, &chat);
                Talk::new(session.clone(), chat, place)
            }
        };
        self.talks.insert(0, talk);
        let offers = self.offers.get(&session.host);
        let painters = offers.map(|offers| offers.painters.clone());
        let talk = &mut self.talks[0];
        if index.is_none() {
            talk.set_painters(painters.unwrap_or_default());
        }
        talk.is_open = true;
        talk.stays_new = false;
        talk.told = None;
        talk.about.note();
        talk.show_from_start();
        if let Some(mention) = mention {
            talk.go_to(mention);
        }
        self.tell_draft(&session);
        self.tell_attached(&session, None);
        self.follow_extensions(&session.host);
        self.follow(&session);
        if index.is_none() && self.talks[0].is_main() {
            self.remember(&session);
        }
        self.has_seen();
        self.tidy_up();
    }

    /// Only one chat of a session is here at a time, and now it's this one.
    fn leave_other_chat(&mut self, session: &SessionKey, chat: &str) {
        let is_other = |talk: &Talk| talk.key == *session && talk.chat != chat;
        let Some(other) = self.talks.iter().position(is_other) else {
            return;
        };
        self.keep(session);
        let other = self.talks.remove(other);
        if let Some(host) = self.host_mut(&session.host) {
            host.close(&other.chat);
        }
    }

    /// Says what the user was writing there the last time.
    fn tell_draft(&mut self, session: &SessionKey) {
        let desk = self.desks.iter_mut().find(|desk| desk.session == *session);
        let (lost, text) = desk.map_or_else(Default::default, |desk| {
            (desk.find_lost(), desk.text.clone())
        });
        self.tell(Show::Draft {
            session: session.clone(),
            text,
        });
        if lost.is_empty() {
            return;
        }
        // They hear it here and not at the start: that's often in a pocket, and nobody is there to hear it.
        self.draft_changed(session);
        let lost = lost.join("\", \"");
        self.tell(Show::Problem {
            text: format!(
                "The app was closed before an extension was done with this: \"{lost}\". It's in the \
                 prompt again, so send it once more if that's necessary."
            ),
        });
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
        // The host hears of a new session with its first prompt, and then it says everything.
        let mut desks = self.desks.iter();
        if talk.is_followed || desks.any(|it| it.session == *session && it.start.is_some()) {
            return;
        }
        talk.is_followed = true;
        talk.trouble = None;
        set_around(talk, host);
        let (link, chat) = (host.link.clone(), talk.chat.clone());
        let channel = session.session.clone();
        let (session, wanted) = (session.clone(), chat.clone());
        let work = async move {
            link.subscribe(&channel, None).await?;
            link.subscribe(&chat, Some(TURNS)).await
        };
        self.spawn(work, move |core, done: Result<(), Failure>| {
            let talk = core.talk(&session);
            let is_open = talk.is_some();
            let Some(talk) = talk.filter(|talk| talk.chat == wanted) else {
                // It was let go in the meantime. Without a connection, that can take long.
                if let Some(host) = core.host_mut(&session.host) {
                    host.close(&wanted);
                    if !is_open {
                        host.close(&session.session);
                    }
                }
                return;
            };
            let Err(problem) = done else { return };
            talk.is_followed = false;
            let is_gone = matches!(problem.code(), Some(NOT_FOUND | SESSION_NOT_FOUND));
            talk.trouble = Some(match is_gone {
                true => Trouble::Gone,
                false => Trouble::NotShown(problem.to_string()),
            });
            talk.about.note();
            core.has_seen();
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
            talk.is_followed = true;
            set_around(talk, host);
            talk.about.note();
        }
        self.settle(id);
        self.has_seen();
    }

    /// Lets go of conversations that nobody has looked at for a while.
    fn tidy_up(&mut self) {
        while self.talks.len() > KEPT {
            let last = self.talks.iter().rposition(|talk| !talk.is_open);
            let Some(last) = last else { return };
            let session = self.talks[last].key.clone();
            self.keep(&session);
            let talk = self.talks.remove(last);
            if let Some(host) = self.host_mut(&talk.key.host) {
                host.close(&talk.chat);
                host.close(&talk.key.session);
            }
        }
    }

    /// What the user has just decided begins at once. So it's in order with everything else that they do, and
    /// it's about what they've read, not about what came right after that.
    fn carry_out_all(&mut self, session: &SessionKey) {
        let wants = self.talk(session).map(Talk::take_wants);
        for want in wants.unwrap_or_default() {
            self.carry_out(session, want);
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
            Want::Draw(order) => self.draw(&session, order),
            Want::Undo(order) => {
                let work = {
                    let (order, name) = (order.clone(), session.session.clone());
                    async move { link.undo(&order, &name).await }
                };
                self.begin(work, move |core, answer| {
                    // By now, the chat may say where the new list is.
                    if let Some(talk) = core.looked_at(&session) {
                        let answer = answer.map_err(|problem| problem.to_string());
                        talk.undone(&order, answer, Instant::now());
                    }
                });
            }
            // Kotlin asks for images, and it opens links by itself.
            // It can't look for anything yet, and it can't play anything.
            Want::ReadForSearch(_)
            | Want::Image(_)
            | Want::Open(_)
            | Want::Look(_)
            | Want::Play { .. }
            | Want::Pause => {}
            want => {
                let action = want.action();
                let all = match &want {
                    Want::ApproveAll { call, .. } => Some(call.clone()),
                    _ => None,
                };
                let is_change = action.is_some() || all.is_some();
                let refusal = host.refusal(Instant::now());
                if let Some(refusal) = refusal.filter(|_| is_change) {
                    return talk.failed(&want, refusal);
                }
                let cursor = match &want {
                    Want::LoadOlder { cursor } => Some(cursor.clone()),
                    _ => None,
                };
                let name = session.session.clone();
                // A yes only counts for as much as the button has said.
                let for_all_runs = talk.scope() == Scope::AllRuns;
                let said = own_choice(host, &name, true, for_all_runs);
                let work = async move {
                    match (action, cursor, all) {
                        (Some(action), ..) => link.dispatch(&chat, &action).await.map(drop),
                        (None, Some(cursor), _) => link.load_older(&chat, &cursor).await,
                        (None, None, Some(call)) => link.answer_allow_all(&name, call, said).await,
                        (None, None, None) => link.sign_in(None).await,
                    }
                };
                if is_change {
                    self.begin_work(&session, &want);
                }
                self.begin(work, move |core, done| {
                    if is_change {
                        core.end_work(&session, &want, done.is_ok());
                    }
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

    /// Saves what the user has written in a conversation, unless they have just forgotten its device.
    fn save_desk(&mut self, session: &SessionKey) {
        if self.has_list && self.host(&session.host).is_none() {
            return self.desks.retain(|desk| desk.session != *session);
        }
        let saved = self.desk(session).pack();
        self.store.save_draft(saved);
    }

    /// The same, and brings what they have sent to the host.
    fn desk_changed(&mut self, session: &SessionKey) {
        self.save_desk(session);
        self.list_news.note();
        self.deliver(session);
        if let Some(talk) = self.talk(session) {
            talk.about.note();
        }
    }

    fn write(&mut self, session: &SessionKey, text: &str) {
        text.clone_into(&mut self.desk(session).text);
        self.draft_changed(session);
    }

    fn draft_changed(&mut self, session: &SessionKey) {
        self.save_desk(session);
        // A new session is in the list as soon as there's something in it.
        self.list_news.note();
    }

    fn send(&mut self, session: &SessionKey, text: &str, when: Option<When>) {
        if let Some(command) = self.read_command(session, text) {
            self.desk(session).order(command.id, text);
            self.draft_changed(session);
            return self.run_command(command, None);
        }
        let host = self.host(&session.host);
        let chat = host.and_then(|host| host.chat(&session.chat())).cloned();
        let usual = host.map(|host| usual(host, &session.session, chat.as_ref()));
        let desk = self.desk(session);
        desk.send(text, when, usual.unwrap_or_default(), chat.as_ref());
        if let Some(talk) = self.talk(session) {
            talk.moved_to = None;
        }
        self.desk_changed(session);
        self.tell_attached(session, None);
        // It only gets a word if it takes a while.
        let (session, pause) = (
            session.clone(),
            outbox::PATIENCE + Duration::from_millis(20),
        );
        self.spawn(async move { sleep(pause).await }, move |core, ()| {
            core.list_news.note();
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
        // Its last link has ended, and the next one isn't here yet, see `empty`.
        if self.ear(&session.host).is_none() {
            return;
        }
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
        let start = desk.start.as_ref().and_then(|start| {
            Some(NewSession {
                place: start.place()?,
                is_trusted: start.has_trusted,
            })
        });
        let to = Destination {
            link: host.link.clone(),
            place: host.place().map(str::to_owned),
            session: session.session.clone(),
            chat: desk.chat.clone(),
            start,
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
        let mut arrived = Vec::new();
        match desk.outbox.ended(outcome) {
            None => return,
            Some(Ended::Stuck | Ended::Ready(_)) => {}
            Some(Ended::Arrived(sending)) => arrived.extend(files_in(&sending.prompt).cloned()),
            Some(Ended::Refused(sending, _)) if sending.is_removal() => {}
            Some(Ended::Refused(sending, problem)) => {
                // It's nowhere else any more.
                let text = desk.put_back(&sending.prompt);
                self.tell(Show::Returned {
                    session: session.clone(),
                    text,
                });
                self.tell_attached(session, None);
                self.tell(Show::Problem { text: problem });
            }
        }
        self.desk_changed(session);
        self.forget_files(&arrived);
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
    let is_view_only = !host.can_change() || !talk.is_main();
    let offers_all = host.can_allow_all();
    let models = host.model_names().collect();
    talk.set_around(host.place(), is_view_only, offers_all, models);
    talk.set_scope(start::scope(host, &talk.key.session));
}

fn show_host(host: &Host, ear: Option<&Ear>, is_locked_out: bool, now: Instant) -> message::Host {
    use sepulkit_desktop::link::Connection as State;
    let device = host.device.as_ref();
    let (connection, problem) = match &host.connection {
        State::Connected { .. } => (Connection::There, None),
        State::Starting => (Connection::Connecting, None),
        State::Lost { .. } if host.is_there(now) => (Connection::Connecting, None),
        // By now, it may not even answer.
        State::NoHost(_) | State::Lost { .. } if is_locked_out => {
            (Connection::LockedOut, Some(NOT_WELCOME.into()))
        }
        State::NoHost(why) => (Connection::Away, Some(why.clone())),
        State::Lost { .. } => (Connection::Away, None),
    };
    let seen = last_seen(host, ear);
    let about = host.about.as_ref();
    message::Host {
        id: host.id.clone(),
        name: host.place().unwrap_or_default().to_owned(),
        address: device.and_then(|device| device.address.clone()),
        can_change: host.can_change(),
        has_chats: host.has_chats() == Some(true),
        connection,
        problem,
        seen: seen.map(|seen| seen.as_millisecond()),
        is_forgotten: is_forgotten(host, ear),
        version: about.map(|about| about.identity.version.clone()),
        alerts: ear.map_or(Alerts::Off, Ear::alerts),
        need: need(host, now),
    }
}

/// `None` if it's about the connection, because that's said in another way.
fn need(host: &Host, now: Instant) -> Option<message::Need> {
    let hurdle = Hurdle::of(host, now)?;
    let (code, page) = match &hurdle {
        Hurdle::Connecting { .. } | Hurdle::NoHost(_) | Hurdle::NotPaired => return None,
        Hurdle::EnterCode { address, code } => (Some(code.clone()), notice::page(address)),
        _ => (None, None),
    };
    let (title, text) = hurdle.text(host);
    let ways = hurdle.ways(host).into_iter();
    let ways = ways.map(|way| message::WayOut {
        label: way.label().into(),
        way,
    });
    Some(message::Need {
        title,
        text,
        is_urgent: hurdle.is_urgent(),
        code,
        page: page.map(|page| message::Page {
            address: page.address,
            name: page.name,
        }),
        ways: ways.collect(),
    })
}

/// Everything about a conversation, except for its rows.
fn about(
    host: Option<&Host>,
    silent_since: Option<Timestamp>,
    talk: &Talk,
    desk: Option<&Desk>,
    now: Instant,
) -> message::Talk {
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
    let start = desk.and_then(|desk| Some((desk, desk.start.as_ref()?)));
    if let Some((desk, start)) = start {
        return about_new(host, desk, start, now);
    }
    let session = talk.key.session.as_str();
    let entry = host.sessions.get(session);
    let state = host.session(session);
    let chat = host.chat(&talk.chat);
    let extra = state.map(host::extra).unwrap_or_default();
    let title = entry.map(|entry| &entry.title);
    let title = title.or_else(|| Some(&state?.title));
    // If somebody has just deleted it, the user still knows what it was.
    let title = title.or_else(|| Some(&talk.told.as_ref()?.title));
    let folder = entry.and_then(|entry| entry.folder.as_ref());
    let project = entry.map(|entry| entry.about().to_owned());
    if !talk.is_main() {
        // Everything else is about the agent.
        return message::Talk {
            title: title.cloned().unwrap_or_default(),
            project,
            is_chat: entry.is_some_and(Entry::is_chat),
            place: host.place().unwrap_or_default().to_owned(),
            folder: folder.map(|folder| host.paths.show(folder)),
            branch: Some(describe_branch(chat)),
            is_archived: entry.is_some_and(|entry| entry.is_archived),
            is_there: host.is_there(now),
            only_watched: host.only_watched(),
            trouble,
            is_gone,
            is_coming: !talk.is_there(),
            ..message::Talk::default()
        };
    }
    let turn = chat.and_then(|chat| Some(chat.active_turn.as_ref()?.id.clone()));
    let can_change = host.can_change();
    // This one can be different from all others, so before it's there, nobody knows.
    let allows_all = state.map_or(AllowsAll::No, |_| start::allows_all(host, &extra));
    let notes = start::notes(host, talk).into_iter();
    let notes = notes.filter(|note| can_change || !note.is_a_question());
    let notes = notes.filter(|note| !talk.hidden.contains(&note.text(host.place())));
    let notes = notes.map(|note| message::Note {
        text: start::text(&note, host.place(), allows_all),
        is_obstacle: note.obstacle().is_some(),
        way: start::way(&note),
    });
    let choice = extra.model.as_ref();
    message::Talk {
        title: title.cloned().unwrap_or_default(),
        project,
        is_chat: entry.is_some_and(Entry::is_chat),
        lacks_folder: extra.folder_missing,
        place: host.place().unwrap_or_default().to_owned(),
        folder: folder.map(|folder| host.paths.show(folder)),
        is_trusted: extra.trusted,
        is_locked: extra.locked,
        allows_all,
        scope: start::scope(host, session),
        is_new: false,
        branch: None,
        is_archived: entry.is_some_and(|entry| entry.is_archived),
        has_below: host.sessions.has_below(session),
        model: choice.map(|choice| describe(choice, host)),
        price: host::about_new_level(&extra),
        moves: start::moves(host, &extra),
        choice: choice.map(|choice| start::describe_choice(choice, host)),
        is_stopping: talk.stopping.is_some() && talk.stopping == turn,
        usual: usual(host, session, chat),
        turn,
        is_asking: chat.is_some_and(host::is_asking),
        is_there: host.is_there(now),
        only_watched: host.only_watched(),
        trouble,
        is_gone,
        is_coming: !talk.is_there(),
        since: talk.since.or(silent_since.map(Timestamp::as_millisecond)),
        notes: notes.collect(),
        background: background::show(&extra, chat, talk),
        waiting: waiting(chat, &extra, desk),
    }
}

/// What the user sees there instead of the conversation with the agent.
fn describe_branch(chat: Option<&ChatState>) -> String {
    let title = chat.map(|chat| &*chat.title).unwrap_or_default();
    match chat.and_then(|chat| chat.origin.as_ref()) {
        Some(ChatOrigin::Fork { .. }) => {
            "This is from before you went back to an earlier prompt.".into()
        }
        Some(ChatOrigin::Tool { .. }) => format!("A sub-agent has done this: {title}"),
        _ => "This isn't your conversation with the agent.".into(),
    }
}

/// The same for a session that the device doesn't know yet.
fn about_new(host: &Host, desk: &Desk, start: &NewStart, now: Instant) -> message::Talk {
    let folder = start.folder.as_ref();
    let choice = start.model.clone().or_else(|| host.chosen(None));
    let note = start::before_start(host, start).filter(|_| host.can_change());
    message::Talk {
        title: match start.is_chat {
            true => "New chat".into(),
            false => "New session".into(),
        },
        project: folder.map(|folder| folder.name().to_owned()),
        is_chat: start.is_chat,
        place: host.place().unwrap_or_default().to_owned(),
        folder: folder.map(|folder| host.paths.show(folder)),
        is_trusted: folder.map(|folder| start.has_trusted || host.trusts(folder)),
        is_locked: host.locks_strangers(),
        allows_all: start::allows_all(host, &SessionExtra::default()),
        is_new: true,
        model: choice.as_ref().map(|choice| describe(choice, host)),
        choice: choice.map(|choice| start::describe_choice(&choice, host)),
        is_there: host.is_there(now),
        only_watched: host.only_watched(),
        notes: note.into_iter().collect(),
        waiting: waiting(None, &SessionExtra::default(), Some(desk)),
        ..message::Talk::default()
    }
}

/// A model and how hard it thinks, in words.
fn describe(choice: &ModelSelection, host: &Host) -> String {
    let name = host.model(&choice.id).map(|model| host.name_of(model));
    let name = name.unwrap_or_else(|| choice.id.clone());
    match host::level(choice) {
        Some(level) => format!("{name} · {level}"),
        None => name,
    }
}

/// The prompts that the agent doesn't have yet, in the order in which it gets them.
fn waiting(
    chat: Option<&ChatState>,
    extra: &SessionExtra,
    desk: Option<&Desk>,
) -> Vec<message::Waiting> {
    let there = chat.into_iter().flat_map(|chat| {
        let mut there: Vec<_> = chat.queued_messages.iter().flatten().collect();
        there.sort_by_key(|it| it.kind != Some(PendingMessageKind::Steering));
        there.into_iter().map(move |waiting| {
            let prompt = prompts::prompt(&waiting.message);
            let note = waits_for(waiting, When::of(waiting.kind), chat, extra);
            message::Waiting {
                id: waiting.id.clone(),
                line: prompts::line(&prompt),
                pictures: prompt.images().count(),
                note: words::at_the_start(note),
            }
        })
    });
    let here = desk.into_iter().flat_map(|desk| desk.outbox.slow(chat));
    let here = here.map(|sending| message::Waiting {
        id: sending.name.clone(),
        line: sending.line.clone(),
        pictures: sending.prompt.images().count(),
        note: match &sending.problem {
            Some(problem) => problem.clone(),
            None => "Waits for the connection".into(),
        },
    });
    there.chain(here).collect()
}

#[cfg(test)]
mod tests {
    use sepulkit_desktop::link::Link;
    use sepulkit_link::devices::Rights;
    use serde_json::{Value, json};

    use super::*;
    use crate::rows::Content;

    /// A computer says this about "Allow all", for all sessions and for the one on the screen, unless
    /// that hasn't arrived yet. Returns whether a question there offers it, and what the conversation
    /// says.
    fn shown(
        rights: Rights,
        for_all: Option<bool>,
        session: Option<Option<bool>>,
    ) -> (bool, AllowsAll) {
        let key = SessionKey::new(&HostId::nobody(), "ahp-session:/a");
        let device = Device {
            name: "server".into(),
            rights,
            seen: None,
            is_paired: true,
            address: None,
        };
        let mut host = Host::there(key.host.clone(), Link::to_nowhere(), device);
        let mut state = json!({
            "instance": "018f0000-0000-7000-8000-000000000000", "version": "1", "process": 1,
            "signIn": { "state": "unknown" }, "trustedFolders": [],
        });
        let mut extra = json!({ "trusted": false });
        // Whoever doesn't know it doesn't say anything about it.
        for (about, said) in [(&mut state, for_all), (&mut extra, session.flatten())] {
            if let Some(is_on) = said {
                about["allowsAll"] = is_on.into();
            }
        }
        host.take(Update::About(serde_json::from_value(state).unwrap()));
        let at = "2026-06-10T12:00:00Z";
        if session.is_some() {
            let session: Value = json!({
                "provider": "sepulkit", "title": "A", "status": 1, "lifecycle": "ready",
                "activeClients": [], "chats": [], "_meta": { "sepulkit": extra },
            });
            host.take(Update::Session {
                session: key.session.clone(),
                state: serde_json::from_value(session).unwrap(),
            });
        }
        let call = json!({
            "status": "pending-confirmation", "toolCallId": "1", "toolName": "shell",
            "displayName": "shell", "invocationMessage": "Run x", "confirmationTitle": "Why",
            "toolInput": json!({ "command": "x" }).to_string(),
        });
        let chat: ChatState = serde_json::from_value(json!({
            "resource": key.chat(), "title": "Chat", "status": 1, "modifiedAt": at, "turns": [],
            "activeTurn": {
                "id": "t", "startedAt": at,
                "message": { "text": "Go", "origin": { "kind": "user" } },
                "responseParts": [{ "kind": "toolCall", "toolCall": call }],
            },
        }))
        .unwrap();
        let mut talk = Talk::new(key.clone(), key.chat(), None);
        talk.is_open = true;
        talk.arrived(None, &chat);
        set_around(&mut talk, &host);
        let now = Instant::now();
        let rows = talk.take_rows(Some(&chat), now).unwrap().changes;
        let mut rows = rows.iter().flat_map(|change| &change.rows);
        let offers = rows.find_map(|row| match row.content {
            Content::Choice { offers_all, .. } => Some(offers_all),
            _ => None,
        });
        let about = about(Some(&host), None, &talk, None, now);
        (offers.unwrap().is_some(), about.allows_all)
    }

    /// In the same words as the window. Only keys are another matter: nobody enters one on a phone.
    #[test]
    fn a_conversation_says_whose_model_it_has_and_where_it_could_go() {
        let key = SessionKey::new(&HostId::nobody(), "ahp-session:/a");
        let device = Device {
            name: "server".into(),
            rights: Rights::Full,
            seen: None,
            is_paired: true,
            address: None,
        };
        let look = |model: &str, new_level: Value| {
            let mut host = Host::there(key.host.clone(), Link::to_nowhere(), device.clone());
            let models = ["opus", "anthropic/opus", "openrouter/opus"].map(|id| {
                let prices = json!({ "input": 5.0, "output": 25.0 });
                let meta = id
                    .contains('/')
                    .then(|| json!({ "sepulkit": { "prices": prices } }));
                json!({ "id": id, "provider": "sepulkit", "name": "Opus", "_meta": meta })
            });
            host.take(Update::Models(
                serde_json::from_value(json!(models)).unwrap(),
            ));
            let refused = "Anthropic doesn't accept the key any more.";
            let state = json!({
                "instance": "018f0000-0000-7000-8000-000000000000", "version": "1", "process": 1,
                "signIn": { "state": "unknown" }, "trustedFolders": [],
                "sources": [
                    { "id": "anthropic", "name": "Anthropic", "problem": refused, "needsKey": true },
                    { "id": "openrouter", "name": "OpenRouter" },
                ],
            });
            host.take(Update::About(serde_json::from_value(state).unwrap()));
            let extra = json!({
                "trusted": true, "costOfNewLevel": new_level,
                "model": { "id": model, "config": { "thinkingLevel": "high" } },
            });
            let session = json!({
                "provider": "sepulkit", "title": "A", "status": 1, "lifecycle": "ready",
                "activeClients": [], "chats": [], "_meta": { "sepulkit": extra },
            });
            host.take(Update::Session {
                session: key.session.clone(),
                state: serde_json::from_value(session).unwrap(),
            });
            let talk = Talk::new(key.clone(), key.chat(), None);
            (about(Some(&host), None, &talk, None, Instant::now()), host)
        };
        let moves = |about: &message::Talk| {
            let moves = about.moves.iter();
            let moves = moves.map(|it| (it.source.clone().unwrap_or_default(), it.about.clone()));
            moves.collect::<Vec<_>>()
        };
        let expected = |moves: &[(&str, &str)]| {
            let moves = moves.iter();
            let moves = moves.map(|(source, about)| ((*source).to_owned(), (*about).to_owned()));
            moves.collect::<Vec<_>>()
        };

        let credit = json!({ "nanos": 1_000_000_000, "unit": "copilot_ai_credit" });
        let (about, host) = look("opus", credit);
        assert_eq!(about.model.as_deref(), Some("Opus · high"));
        assert_eq!(
            moves(&about),
            expected(&[
                ("", "This model would have to read everything first, too."),
                (
                    "anthropic",
                    "This conversation would go to Anthropic, which reads all of it first."
                ),
                (
                    "openrouter",
                    "This conversation would go to OpenRouter, which reads all of it first."
                ),
            ])
        );
        assert_eq!(about.notes, []);
        let models = host
            .models
            .iter()
            .map(|it| start::describe_model(it, &host));
        let models: Vec<_> = models.map(|it| (it.name, it.source, it.price)).collect();
        let price = Some("A million tokens cost $5 in and $25 out.".to_owned());
        let of = |id: &str| Some(id.to_owned());
        assert_eq!(
            models,
            [
                ("Opus".to_owned(), None, None),
                (
                    "Opus · Anthropic".to_owned(),
                    of("anthropic"),
                    price.clone()
                ),
                ("Opus · OpenRouter".to_owned(), of("openrouter"), price),
            ]
        );

        // Here, nobody knows what it costs to read it again.
        let (about, _) = look("anthropic/opus", Value::Null);
        assert_eq!(about.model.as_deref(), Some("Opus · Anthropic · high"));
        assert_eq!(
            moves(&about),
            expected(&[
                ("", "This conversation would go to GitHub Copilot."),
                ("openrouter", "This conversation would go to OpenRouter."),
            ])
        );
        let [note] = &about.notes[..] else {
            panic!("{:?}", about.notes);
        };
        assert_eq!(
            note.text,
            "Anthropic doesn't accept the key any more. A new one is entered on server: in the settings of Sepulkit, \
             or with `sepulkit source add anthropic`."
        );
        assert_eq!((note.is_obstacle, note.way), (false, message::Way::Model));
    }

    #[test]
    fn a_question_only_offers_what_its_computer_can_do() {
        use AllowsAll::{Everywhere, Here, No};
        use Rights::{Full, ViewOnly};
        for (rights, for_all, session, expected) in [
            // It has an older version of Sepulkit.
            (Full, None, Some(None), (false, No)),
            (Full, Some(false), Some(None), (true, No)),
            (Full, Some(false), Some(Some(true)), (true, Here)),
            (Full, Some(true), Some(None), (true, Everywhere)),
            (Full, Some(true), Some(Some(true)), (true, Everywhere)),
            (Full, Some(true), Some(Some(false)), (true, No)),
            // Maybe it's an exception.
            (Full, Some(true), None, (true, No)),
            (ViewOnly, Some(false), Some(Some(true)), (false, Here)),
        ] {
            let shown = shown(rights, for_all, session);
            assert_eq!(shown, expected, "{rights:?} {for_all:?} {session:?}");
        }
    }
}
