//! The host's side of the connection to its supervisor.
//!
//! It has a thread of its own, so the supervisor gets an answer whatever the rest of the host is
//! doing. The answer says when the rest was free for the last time, and so the supervisor knows
//! whether the host is slow or stuck.

use std::{
    env, io,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use sepulkit_link::place::Place;
use tokio::{
    runtime::Builder,
    sync::watch,
    time::{sleep, timeout},
};
use uuid::Uuid;

use crate::{
    client,
    message::{self, INSTANCE, Order, Phase, ToHost, ToSupervisor},
    platform,
    run::own_folder,
    start::Caretaker,
    state::{Process, Request},
};

/// How often to look for a supervisor that isn't there.
const PAUSE: Duration = Duration::from_millis(100);

/// The supervisor asks more often than that. So if nothing comes for this long, it's stuck or the
/// connection is broken.
const SILENCE: Duration = Duration::from_secs(60);

/// The same for the first message. The supervisor sends it as soon as a host has connected.
const FIRST_SILENCE: Duration = Duration::from_secs(15);

/// What the host tells its supervisor. All of it stays true until it changes, so the next supervisor
/// can hear it as well.
#[derive(Clone, Debug, PartialEq)]
struct Said {
    phase: Phase,
    is_proven: bool,
    is_leaving: bool,
    requests: Vec<Request>,
    called_off: Vec<Uuid>,
}

#[derive(Debug)]
struct Work {
    free: Instant,
    doing: Option<String>,
}

/// Cheap to clone.
#[derive(Clone, Debug)]
pub struct Link {
    said: Arc<watch::Sender<Said>>,
    /// What was sent of that over this connection. The supervisor may have gone before it read it.
    told: Arc<watch::Sender<Option<Said>>>,
    /// The supervisor wants this host to end.
    is_dismissed: Arc<AtomicBool>,
    work: Arc<Mutex<Work>>,
}

/// How long a host that has worked waits for the next supervisor, before it starts one. If systemd
/// looks after it, that's not needed.
const PATIENCE: Duration = Duration::from_millis(300);

/// How long a host waits that never got its turn. It isn't needed without a supervisor.
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// How long a host tries to say its last words.
const LAST_WORDS: Duration = Duration::from_secs(1);

/// The same if the user wants it to end. If nobody hears that, another host starts. This is enough
/// for the next supervisor to come, also on a busy computer.
const FAREWELL: Duration = Duration::from_secs(15);

/// What the host does with a message, on the thread of the connection. So it has to be quick.
///
/// - For [`ToHost::Ping`], somebody should call [`Link::beat`] on the threads for clients.
/// - For [`ToHost::Do`], the supervisor hears the phase that the host is in afterwards.
/// - If the supervisor is gone before the host got its turn, that's an [`Order::End`], too.
pub trait Listen: FnMut(ToHost) + Send + 'static {}
impl<T: FnMut(ToHost) + Send + 'static> Listen for T {}

/// The name of this run of the host. `None` if no supervisor has started it.
pub fn instance() -> Option<Uuid> {
    env::var(INSTANCE).ok()?.parse().ok()
}

impl Link {
    /// Connects to the supervisor, again and again if necessary. `takes_commands` as in
    /// [`ToSupervisor::Hello`].
    pub fn start(
        place: &Place,
        instance: Uuid,
        takes_commands: Option<PathBuf>,
        listener: impl Listen,
    ) -> io::Result<Self> {
        let said = Said {
            phase: Phase::Starting,
            is_proven: false,
            is_leaving: false,
            requests: Vec::new(),
            called_off: Vec::new(),
        };
        let link = Self {
            said: Arc::new(watch::channel(said).0),
            told: Arc::new(watch::channel(None).0),
            is_dismissed: Arc::default(),
            work: Arc::new(Mutex::new(Work {
                free: Instant::now(),
                doing: None,
            })),
        };
        let runtime = Builder::new_current_thread().enable_all().build()?;
        let folder = own_folder()?;
        let end = End {
            pipe: message::pipe(&place.pipe),
            instance,
            process: platform::this()?,
            takes_commands,
            link: link.clone(),
            caretaker: Caretaker::new(place.clone(), folder.clone()),
            folder,
            is_service: false,
        };
        let run = move || runtime.block_on(end.run(listener));
        thread::Builder::new()
            .name("supervisor".into())
            .spawn(run)?;
        Ok(link)
    }

    pub fn set_phase(&self, phase: Phase) {
        self.say(|said| said.phase = phase);
    }

    pub fn phase(&self) -> Phase {
        self.said.borrow().phase.clone()
    }

    /// Everything that a new version has to prove works.
    pub fn set_proven(&self) {
        self.say(|said| said.is_proven = true);
    }

    /// The user wants this host to end, and no other one to start.
    pub fn leave(&self) {
        self.say(|said| said.is_leaving = true);
    }

    /// Wants another version, until [`Self::forget`] is called with the ID.
    pub fn want(&self, request: Request) {
        self.say(|said| {
            said.requests.retain(|known| known.id != request.id);
            said.requests.push(request);
        });
    }

    /// Doesn't want it after all.
    pub fn call_off(&self, request: Uuid) {
        self.say(|said| {
            if !said.called_off.contains(&request) {
                said.called_off.push(request);
            }
        });
    }

    pub fn forget(&self, request: Uuid) {
        self.say(|said| {
            said.requests.retain(|known| known.id != request);
            said.called_off.retain(|id| *id != request);
        });
    }

    /// Blocks until the supervisor knows everything. For a host that's about to end.
    pub fn say_goodbye(&self) {
        let start = Instant::now();
        let is_told = || self.told.borrow().as_ref() == Some(&*self.said.borrow());
        // A supervisor that has heard it answers with this order. One that's just handing over to
        // the next one doesn't, and then the next one hears it, too.
        let is_heard =
            || !self.said.borrow().is_leaving || self.is_dismissed.load(Ordering::SeqCst);
        while !is_told() && start.elapsed() < LAST_WORDS
            || !is_heard() && start.elapsed() < FAREWELL
        {
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn say(&self, change: impl FnOnce(&mut Said)) {
        self.said.send_if_modified(|said| {
            let before = said.clone();
            change(said);
            *said != before
        });
    }

    /// The threads for clients are free. It doesn't count during a [step](Self::begin).
    pub fn beat(&self) {
        let mut work = self.work();
        if work.doing.is_none() {
            work.free = Instant::now();
        }
    }

    /// The next step while the host starts. If it gets stuck, the user hears what it was.
    pub fn begin(&self, what: impl Into<String>) {
        *self.work() = Work {
            free: Instant::now(),
            doing: Some(what.into()),
        };
    }

    /// The last step is done.
    pub fn finish(&self) {
        *self.work() = Work {
            free: Instant::now(),
            doing: None,
        };
    }

    fn work(&self) -> MutexGuard<'_, Work> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct End {
    /// The one of the supervisor.
    pipe: PathBuf,
    instance: Uuid,
    folder: PathBuf,
    process: Process,
    takes_commands: Option<PathBuf>,
    link: Link,
    caretaker: Caretaker,
    is_service: bool,
}

impl End {
    async fn run(mut self, mut listener: impl Listen) {
        let mut missing = Instant::now();
        loop {
            // Without the time limit, a pipe that nobody serves could keep us waiting.
            let stream = timeout(SILENCE, sepulkit_link::pipe::connect(&self.pipe)).await;
            match stream {
                Ok(Ok(stream)) => {
                    let mut has_said_something = false;
                    let talk = self.talk(stream, &mut listener, &mut has_said_something);
                    if let Err(error) = talk.await {
                        tracing::info!(%error, "the connection to the supervisor is gone");
                    }
                    // One that says nothing is no better than none: another thread of it only takes
                    // the calls.
                    match has_said_something {
                        true => {
                            missing = Instant::now();
                            self.caretaker.rest();
                        }
                        false => self.miss(missing.elapsed(), &mut listener),
                    }
                }
                _ => self.miss(missing.elapsed(), &mut listener),
            }
            sleep(PAUSE).await;
        }
    }

    fn miss(&mut self, since: Duration, listener: &mut impl Listen) {
        let is_needed = match self.link.phase() {
            // One that has failed still has something to hand over.
            Phase::Serving | Phase::Pausing | Phase::Paused | Phase::Failed(_) => true,
            Phase::Starting | Phase::Ready | Phase::TakingOver => false,
        };
        if is_needed && since > PATIENCE && !self.is_service {
            self.caretaker.look();
        } else if !is_needed && since > LONGEST_WAIT {
            listener(ToHost::Do {
                order: Order::End,
                heir: None,
            });
        }
    }

    async fn talk(
        &mut self,
        stream: sepulkit_link::pipe::Stream,
        listener: &mut impl Listen,
        has_said_something: &mut bool,
    ) -> io::Result<()> {
        let (read, mut write) = tokio::io::split(stream);
        let mut lines = client::lines(read);
        let mut said = self.link.said.subscribe();
        let mut told = said.borrow_and_update().clone();
        let hello = ToSupervisor::Hello {
            instance: self.instance,
            folder: self.folder.clone(),
            process: self.process,
            phase: told.phase.clone(),
            is_proven: told.is_proven,
            takes_commands: self.takes_commands.clone(),
        };
        client::write(&mut write, &hello).await?;
        told.is_leaving = false;
        told.requests.clear();
        told.called_off.clear();
        loop {
            let now = said.borrow_and_update().clone();
            for message in news(&told, &now) {
                client::write(&mut write, &message).await?;
            }
            told = now;
            self.link.told.send_replace(Some(told.clone()));
            let silence = match has_said_something {
                true => SILENCE,
                false => FIRST_SILENCE,
            };
            let message = tokio::select! {
                message = timeout(silence, client::read(&mut lines)) => message,
                _ = said.changed() => continue,
            };
            let message = message.map_err(|_| io::Error::other("nobody asks any more"))??;
            *has_said_something |= message.is_some();
            match message {
                None => return Err(io::Error::other("the supervisor has closed it")),
                Some(ToHost::Ping { number }) => {
                    let pong = {
                        let work = self.link.work();
                        ToSupervisor::Pong {
                            number,
                            free: work.free.elapsed().as_millis() as u64,
                            doing: work.doing.clone(),
                        }
                    };
                    client::write(&mut write, &pong).await?;
                    listener(ToHost::Ping { number });
                }
                Some(ToHost::Welcome { is_service }) => self.is_service = is_service,
                Some(message) => {
                    let is_order = matches!(message, ToHost::Do { .. });
                    match message {
                        ToHost::Do {
                            order: Order::End, ..
                        } => {
                            self.link.is_dismissed.store(true, Ordering::SeqCst);
                        }
                        // The main thread only does it in a moment. If this supervisor is gone
                        // then, the next one has to know it.
                        ToHost::Do {
                            order: Order::TakeOver,
                            ..
                        } if self.link.phase() == Phase::Ready => {
                            self.link.set_phase(Phase::TakingOver);
                        }
                        _ => {}
                    }
                    listener(message);
                    if is_order {
                        // Also if nothing has changed, or the supervisor would wait for it.
                        let phase = self.link.phase();
                        client::write(&mut write, &ToSupervisor::Now { phase }).await?;
                    }
                }
            }
        }
    }
}

/// What to say when something has changed.
fn news(told: &Said, now: &Said) -> Vec<ToSupervisor> {
    let mut news = Vec::new();
    for request in &now.requests {
        if !told.requests.contains(request) {
            let request = request.clone();
            news.push(ToSupervisor::Change { request });
        }
    }
    let called_off = now.called_off.iter();
    let called_off = called_off.filter(|id| !told.called_off.contains(id));
    news.extend(called_off.map(|id| ToSupervisor::CallOff { id: *id }));
    if now.phase != told.phase {
        let phase = now.phase.clone();
        news.push(ToSupervisor::Now { phase });
    }
    if now.is_proven && !told.is_proven {
        news.push(ToSupervisor::Proven);
    }
    if now.is_leaving && !told.is_leaving {
        news.push(ToSupervisor::Leaving);
    }
    news
}

#[cfg(test)]
mod tests {
    use sepulkit_link::pipe::Listener;
    use tokio::{io::split, task::spawn_blocking};

    use super::*;

    #[tokio::test]
    async fn a_host_only_leaves_when_a_supervisor_has_heard_it() {
        let folder = tempfile::tempdir().unwrap();
        let place = Place::new(&folder.path().join("k")).unwrap();
        let mut supervisor = Listener::bind(&message::pipe(&place.pipe)).await.unwrap();
        let link = Link::start(&place, Uuid::new_v4(), None, |_| {}).unwrap();
        let last = supervisor.accept().await.unwrap();
        link.leave();
        let goodbye = spawn_blocking(move || link.say_goodbye());
        // The host has sent it, but this supervisor is just handing over and doesn't read it.
        sleep(Duration::from_millis(300)).await;
        assert!(!goodbye.is_finished());
        drop(last);

        let (read, mut write) = split(supervisor.accept().await.unwrap());
        let mut lines = client::lines(read);
        while client::read(&mut lines).await.unwrap() != Some(ToSupervisor::Leaving) {}
        assert!(!goodbye.is_finished());
        let order = ToHost::Do {
            order: Order::End,
            heir: None,
        };
        client::write(&mut write, &order).await.unwrap();
        timeout(LAST_WORDS, goodbye).await.unwrap().unwrap();
    }
}
