//! Starts hosts, and notices when they end.

use std::{
    collections::HashMap,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::Arc,
    time::Duration,
};

use kedge_link::{AGENT_MARK, SESSION_MARK, client::IN_USE, place::Place};
use tokio::{
    process::{Child, Command},
    sync::{Notify, mpsc::UnboundedSender},
    task::spawn_blocking,
    time::sleep,
};
use uuid::Uuid;

use super::Event;
use crate::{
    machine::{End, Input},
    message::{CANT_RUN_HERE, INSTANCE, NEW, start_problem},
    platform::{self, Groups},
    state::{Process, Version},
    version::{Versions, program},
};

/// How often to look at a process that somebody else has started.
const LOOK_EVERY: Duration = Duration::from_millis(100);

pub type Variables = Vec<(OsString, OsString)>;

pub struct Hosts {
    pub place: Place,
    pub versions: Versions,
    pub groups: Groups,
    /// The environment for hosts.
    pub variables: Arc<Variables>,
    pub inbox: UnboundedSender<Event>,
    /// Wakes up whoever watches this host, to kill it.
    watched: HashMap<Uuid, Arc<Notify>>,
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
        }
    }

    pub fn start(&mut self, instance: Uuid, version: &Version, is_new: bool) {
        let kill = Arc::new(Notify::new());
        self.watched.insert(instance, kill.clone());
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
            let _ = inbox.send(Event::Input(Input::Started(instance, process)));
            let end = tokio::select! {
                end = child.wait() => end,
                () = kill.notified() => {
                    let _ = child.start_kill();
                    child.wait().await
                }
            };
            let end = match end {
                Ok(status) => meaning(status, &problem),
                Err(error) => End::Crashed(format!("Nobody knows how it has ended: {error}.")),
            };
            gone(instance, end, groups, &inbox).await;
        });
    }

    /// For a host that somebody else has started.
    pub fn watch(&mut self, instance: Uuid, process: Process) {
        if self.watched.contains_key(&instance) {
            return;
        }
        let kill = Arc::new(Notify::new());
        self.watched.insert(instance, kill.clone());
        let (inbox, groups) = (self.inbox.clone(), self.groups.clone());
        tokio::spawn(async move {
            while spawn_blocking(move || platform::lives(&process))
                .await
                .unwrap_or(true)
            {
                tokio::select! {
                    () = sleep(LOOK_EVERY) => {}
                    () = kill.notified() => platform::kill(&process),
                }
            }
            let end = End::Crashed("It's gone, and nobody saw why.".into());
            gone(instance, end, groups, &inbox).await;
        });
    }

    /// Ends it at once. If it's just being started, as soon as that's done.
    pub fn kill(&self, instance: Uuid) {
        if let Some(kill) = self.watched.get(&instance) {
            kill.notify_one();
        }
    }

    pub fn forget(&mut self, instance: Uuid) {
        self.watched.remove(&instance);
    }
}

async fn gone(instance: Uuid, end: End, groups: Groups, inbox: &UnboundedSender<Event>) {
    let was_in_order = end == End::Fine;
    // The next host tells the agents that their commands were interrupted. So that has to be true.
    let _ = spawn_blocking(move || groups.tidy_up(instance, was_in_order)).await;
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
        let mut command = self.groups.command(&self.program, self.instance);
        if self.is_new {
            command.arg(NEW);
        }
        command
            .env_clear()
            .envs(self.groups.variables().iter().cloned())
            .envs(self.variables.iter().map(|(name, value)| (name, value)))
            // An agent may have started everything.
            .env_remove(AGENT_MARK)
            .env_remove(SESSION_MARK)
            .env("KEDGE_FOLDER", &self.place.folder)
            .env("KEDGE_PIPE", &self.place.pipe)
            .env(INSTANCE, self.instance.to_string())
            .current_dir(&self.place.folder)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let child = Command::from(command).spawn()?;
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
