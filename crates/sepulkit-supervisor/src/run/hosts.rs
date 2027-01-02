//! Starts hosts, and notices when they end.

use std::{
    collections::HashMap,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    pin::pin,
    process::{self, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use sepulkit_link::{AGENT_MARK, SESSION_MARK, UPDATE_MARK, client::IN_USE, place::Place};
use tokio::{
    process::{Child, Command},
    sync::{Notify, mpsc::UnboundedSender},
    task::{JoinSet, spawn_blocking},
};
use uuid::Uuid;

use super::Event;
use crate::{
    files::retry,
    machine::{End, Input},
    message::{BY_HOST, CANT_RUN_HERE, INSTANCE, NEW, VERSION_FOLDER, start_problem},
    platform::{self, Groups, Leftovers},
    state::{Process, Version},
    version::{Versions, program},
};

pub type Variables = Vec<(OsString, OsString)>;

pub struct Hosts {
    pub place: Place,
    pub versions: Versions,
    pub groups: Groups,
    /// The environment for hosts.
    pub variables: Arc<Variables>,
    pub inbox: UnboundedSender<Event>,
    watched: HashMap<Uuid, Arc<Watched>>,
    /// They watch the hosts that somebody else has started, until this is dropped.
    watching: JoinSet<()>,
}

/// What the one has to know that watches a host.
#[derive(Default)]
struct Watched {
    /// Wakes it up, to kill the host.
    kill: Notify,
    /// The host was told to end. So if it does, that's in order.
    may_end: AtomicBool,
}

impl Hosts {
    /// `is_service` says whether systemd has started this.
    pub fn new(
        place: Place,
        versions: Versions,
        variables: Arc<Variables>,
        is_service: bool,
        inbox: UnboundedSender<Event>,
    ) -> Self {
        Self {
            place,
            versions,
            groups: Groups::prepare(is_service),
            variables,
            inbox,
            watched: HashMap::new(),
            watching: JoinSet::new(),
        }
    }

    pub fn start(&mut self, instance: Uuid, version: &Version, is_new: bool) {
        let watched = Arc::<Watched>::default();
        self.watched.insert(instance, watched.clone());
        let start = Start {
            program: self.versions.program(version, program::HOST),
            place: self.place.clone(),
            groups: self.groups.clone(),
            variables: self.variables.clone(),
            instance,
            is_new,
        };
        let inbox = self.inbox.clone();
        tokio::spawn(async move {
            let problem = start_problem(&start.place.logs(), instance);
            let groups = start.groups.clone();
            // A virus scanner may want to look at the program first.
            let started = spawn_blocking(move || start.run()).await;
            let started = started.unwrap_or_else(|error| Err(io::Error::other(error)));
            let (mut child, process) = match started {
                Ok(started) => started,
                Err(error) => {
                    groups.tidy_up(instance, true);
                    let not = Input::NotStarted(instance, error.to_string());
                    let _ = inbox.send(Event::Input(not));
                    return;
                }
            };
            let left = Leftovers::of(&process);
            let _ = inbox.send(Event::Input(Input::Started(instance, process)));
            let end = tokio::select! {
                end = child.wait() => end,
                () = watched.kill.notified() => {
                    let _ = child.start_kill();
                    child.wait().await
                }
            };
            let end = match end {
                Ok(status) => meaning(status, &problem),
                Err(error) => End::Crashed(format!("Nobody knows how it has ended: {error}.")),
            };
            gone(instance, end, groups, left, &inbox).await;
        });
    }

    /// For a host that somebody else has started. `may_end` as in [`Self::may_end`].
    pub fn watch(&mut self, instance: Uuid, process: Process, may_end: bool) {
        if self.watched.contains_key(&instance) {
            return;
        }
        let watched = Arc::new(Watched {
            may_end: may_end.into(),
            ..Watched::default()
        });
        self.watched.insert(instance, watched.clone());
        let (inbox, groups) = (self.inbox.clone(), self.groups.clone());
        let left = Leftovers::of(&process);
        // This forgets those that are done.
        while self.watching.try_join_next().is_some() {}
        self.watching.spawn(async move {
            let mut is_killed = false;
            let mut end = pin!(platform::end_of(process));
            loop {
                tokio::select! {
                    () = &mut end => break,
                    () = watched.kill.notified() => {
                        is_killed = true;
                        platform::kill(&process);
                    }
                }
            }
            // Only its parent gets to know its exit code.
            let end = match watched.may_end.load(Ordering::Relaxed) && !is_killed {
                true => End::Fine,
                false => End::Crashed("It's gone, and nobody saw why.".into()),
            };
            gone(instance, end, groups, left, &inbox).await;
        });
    }

    /// From now on, it's in order if this host ends.
    pub fn may_end(&self, instance: Uuid) {
        if let Some(watched) = self.watched.get(&instance) {
            watched.may_end.store(true, Ordering::Relaxed);
        }
    }

    /// Ends it at once. If it's just being started, as soon as that's done.
    pub fn kill(&self, instance: Uuid) {
        if let Some(watched) = self.watched.get(&instance) {
            watched.kill.notify_one();
        }
    }

    pub fn forget(&mut self, instance: Uuid) {
        self.watched.remove(&instance);
    }
}

async fn gone(
    instance: Uuid,
    end: End,
    groups: Groups,
    left: Leftovers,
    inbox: &UnboundedSender<Event>,
) {
    let was_in_order = end == End::Fine;
    // The next host tells the agents that their commands were interrupted. So that has to be true.
    let tidy_up = move || {
        groups.tidy_up(instance, was_in_order);
        left.end();
    };
    let _ = spawn_blocking(tidy_up).await;
    let _ = inbox.send(Event::Input(Input::Exited(instance, end)));
}

struct Start {
    program: PathBuf,
    place: Place,
    groups: Groups,
    variables: Arc<Variables>,
    instance: Uuid,
    is_new: bool,
}

impl Start {
    fn run(self) -> io::Result<(Child, Process)> {
        if !self.program.is_file() {
            let problem = format!("there's no {}", self.program.display());
            return Err(io::Error::new(io::ErrorKind::NotFound, problem));
        }
        #[cfg(windows)]
        return super::doorway::start_from(&self.place.folder, &self.program, |program| {
            self.run_from(program)
        });
        #[cfg(unix)]
        self.run_from(&self.program)
    }

    fn run_from(&self, program: &Path) -> io::Result<(Child, Process)> {
        let prepare = |command: &mut process::Command| {
            command
                .env_clear()
                .envs(self.groups.variables().iter().cloned())
                .envs(self.variables.iter().map(|(name, value)| (name, value)))
                // An agent may have started everything, or an update for another device.
                .env_remove(AGENT_MARK)
                .env_remove(SESSION_MARK)
                .env_remove(UPDATE_MARK)
                .env_remove(BY_HOST)
                .current_dir(&self.place.folder)
                .stdin(Stdio::null());
        };
        let mut command = match self.groups.try_out(prepare) {
            Ok(()) => self.groups.command(program, self.instance),
            Err(problem) => {
                // It works all the same.
                tracing::warn!("this host gets no group of its own. {problem}");
                process::Command::new(program)
            }
        };
        prepare(&mut command);
        if self.is_new {
            command.arg(NEW);
        }
        command
            .env("SEPULKIT_FOLDER", &self.place.folder)
            .env("SEPULKIT_PIPE", &self.place.pipe)
            .env(INSTANCE, self.instance.to_string())
            .envs(self.program.parent().map(|own| (VERSION_FOLDER, own)))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut command = Command::from(command);
        let child = retry(|| command.spawn())?;
        let number = child.id().unwrap_or(0);
        // If it has ended already, whoever waits for it notices.
        let nobody = Process { number, started: 0 };
        Ok((child, platform::identify(number).unwrap_or(nobody)))
    }
}

/// `problem` is where a host writes why it can't start.
fn meaning(status: ExitStatus, problem: &Path) -> End {
    let words = fs::read_to_string(problem).unwrap_or_default();
    let _ = fs::remove_file(problem);
    let words = || Some(words.trim().to_owned()).filter(|words| !words.is_empty());
    match status.code() {
        Some(0) => End::Fine,
        Some(IN_USE) => End::InUse,
        Some(CANT_RUN_HERE) => {
            End::CantRunHere(words().unwrap_or_else(|| "It can't run here.".into()))
        }
        _ => End::Crashed(words().unwrap_or_else(|| format!("It crashed with {status}."))),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::{
        sync::mpsc::{UnboundedReceiver, unbounded_channel},
        time::{sleep, timeout},
    };

    use super::*;
    use crate::platform::tests::{idler, looks_at};

    /// They only watch, so there's no such folder.
    fn hosts() -> (Hosts, UnboundedReceiver<Event>) {
        let (folder, pipe) = ("nowhere".into(), "nobody".into());
        let place = Place { folder, pipe };
        let versions = Versions::of(&place.folder);
        let (inbox, events) = unbounded_channel();
        let hosts = Hosts::new(place, versions, Arc::default(), false, inbox);
        (hosts, events)
    }

    async fn next(events: &mut UnboundedReceiver<Event>) -> Option<Event> {
        let next = timeout(Duration::from_secs(30), events.recv()).await;
        next.expect("nothing happens")
    }

    /// After an update, the supervisor has such a host for days.
    #[tokio::test]
    async fn nobody_looks_again_and_again_whether_a_host_has_ended() {
        let (mut hosts, mut events) = hosts();
        let (mut host, process) = idler();
        let instance = Uuid::new_v4();
        hosts.watch(instance, process, false);
        sleep(Duration::from_secs(1)).await;
        let looks = looks_at(&process);
        assert!(looks <= 1, "{looks} looks in a second");

        hosts.kill(instance);
        let event = next(&mut events).await;
        let is_end = |event| match event {
            Event::Input(Input::Exited(it, End::Crashed(_))) => it == instance,
            _ => false,
        };
        assert!(event.is_some_and(is_end));
        host.wait().unwrap();
    }

    /// The last supervisor may have told it to end. If this one took that for a crash, it would also
    /// end the commands that have just moved to the next host.
    #[tokio::test]
    async fn a_host_that_may_end_has_ended_in_order() {
        for may_end in [true, false] {
            let (mut hosts, mut events) = hosts();
            let (mut host, process) = idler();
            hosts.watch(Uuid::new_v4(), process, may_end);
            host.kill().unwrap();
            host.wait().unwrap();
            let was_in_order = match next(&mut events).await {
                Some(Event::Input(Input::Exited(_, end))) => end == End::Fine,
                _ => panic!("it has heard something else"),
            };
            assert_eq!(was_in_order, may_end);
        }
    }

    /// If the next supervisor doesn't work, this one starts afresh, and watches all of them anew. The
    /// last one wouldn't know what they were told since then.
    #[tokio::test]
    async fn nobody_watches_a_host_twice() {
        let (mut hosts, mut events) = hosts();
        let (mut host, process) = idler();
        hosts.watch(Uuid::new_v4(), process, false);
        sleep(Duration::from_millis(100)).await;
        drop(hosts);
        assert!(next(&mut events).await.is_none());
        assert!(platform::lives(&process));
        host.kill().unwrap();
        host.wait().unwrap();
    }
}
