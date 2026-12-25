//! The supervisor: starts the host and swaps versions.
//!
//! It never waits for anything. After every event it looks at the situation as it is and does the next thing.
//! A restarted supervisor reads the journal, finds the hosts that are still alive and goes on with the same rules.

use std::collections::{HashMap, VecDeque};
use std::error::Error;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use self_handover::ipc::{Incoming, Listener, Outgoing};
use self_handover::journal::{Entry, Journal, Record, Stage};
use self_handover::platform::{
    Job, Launch, Process, What, end_leftovers, end_unknown, no_error_dialogs, raise_priority,
};
use self_handover::proto::{HostToSupervisor, Phase, SupervisorToHost};
use self_handover::{Root, Settings, new_id, retry};
use tokio::sync::mpsc;
use tokio::time::MissedTickBehavior;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

enum Event {
    /// Windows has created the process of this host, inside a job that ends it unless we say otherwise.
    Launched {
        instance: String,
        result: std::io::Result<(Job, Process)>,
    },
    Linked {
        link: u64,
        out: Outgoing,
        instance: String,
        phase: Phase,
    },
    Said {
        link: u64,
        message: HostToSupervisor,
    },
    Unlinked {
        link: u64,
    },
    Exited {
        instance: String,
        code: u32,
    },
}

struct Host {
    instance: String,
    version: String,
    /// Missing while Windows is still creating it.
    process: Option<Arc<Process>>,
    link: Option<(u64, Outgoing)>,
    phase: Phase,
    /// The last thing it was told over this link.
    told: Option<SupervisorToHost>,
    unanswered: u32,
    /// For how long its main loop has been busy with the same thing, and whether that's the disk.
    busy: Duration,
    on_disk: bool,
    /// When its main loop was last known to be free, on the clock of `ms`.
    free_ms: u64,
    /// Until then it may be silent, because it's starting or reconnecting.
    quiet_until: Instant,
    /// Why we stopped it, if we did.
    stopped: Option<String>,
}

impl Host {
    fn new(instance: String, version: String, silence: Duration) -> Host {
        Host {
            instance,
            version,
            process: None,
            link: None,
            phase: Phase::Starting,
            told: None,
            unanswered: 0,
            busy: Duration::ZERO,
            on_disk: false,
            free_ms: 0,
            quiet_until: Instant::now() + silence,
            stopped: None,
        }
    }

    /// Says it once per link. A restarted supervisor has new links, so it says it again.
    fn tell(&mut self, message: SupervisorToHost) {
        if let Some((_, out)) = &self.link
            && self.told.as_ref() != Some(&message)
        {
            out.send(&message);
            self.told = Some(message);
        }
    }

    fn stop(&mut self, reason: &str) {
        if self.stopped.is_none() {
            self.stopped = Some(reason.into());
            if let Some(process) = &self.process {
                process.kill();
            }
        }
    }
}

struct Swap {
    id: String,
    version: String,
    stage: Stage,
    /// The reason when rolling back.
    detail: String,
    deadline: Option<Instant>,
}

struct Supervisor {
    start: Instant,
    root: Root,
    settings: Settings,
    program: PathBuf,
    journal: Journal,
    /// The version to run. A new one only takes its place when its probation is over.
    current: String,
    /// Runs the current version.
    active: Option<Host>,
    /// Runs the version we're moving to, from standby until the end of probation.
    candidate: Option<Host>,
    swap: Option<Swap>,
    waiting: VecDeque<(String, String)>,
    ended: HashMap<String, SupervisorToHost>,
    /// Versions that were current once, oldest first.
    retired: Vec<String>,
    /// The handover that made the current version the current one.
    introduced_by: Option<String>,
    /// When the current version failed lately.
    failures: VecDeque<Instant>,
    /// Don't start the current version earlier, because it keeps failing.
    not_before: Instant,
    /// The last time a version had to go after its probation. Every new host hears of it.
    reverted: Option<SupervisorToHost>,
    events: mpsc::UnboundedSender<Event>,
}

fn main() -> Result<()> {
    let (mut root, mut first_version) = (None, None);
    let mut args = std::env::args_os().skip(1);
    while let (Some(name), Some(value)) = (args.next(), args.next()) {
        match name.to_str() {
            Some("--root") => root = Some(Root(value.into())),
            Some("--current") => first_version = Some(value.to_string_lossy().into_owned()),
            _ => return Err(format!("unknown argument {}", name.display()).into()),
        }
    }
    let root = root.ok_or("--root is missing")?;
    no_error_dialogs();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(run(root, first_version))
}

async fn run(root: Root, first_version: Option<String>) -> Result<()> {
    root.create_folders()?;
    let path = root.lock("supervisor");
    let lock = retry("open lock file", || {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
    })?;
    match lock.try_lock() {
        Ok(()) => {}
        // Both hosts may have tried to bring the supervisor back. One is enough.
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(TryLockError::Error(error)) => return Err(error.into()),
    }

    let (sender, mut events) = mpsc::unbounded_channel();
    let settings = Settings::load(&root)?;
    if settings.high_priority {
        raise_priority();
    }
    let mut listener = retry("open supervisor pipe", || {
        Listener::bind(&root.pipe("supervisor"))
    })?;
    let mut ping = tokio::time::interval(Duration::from_millis(settings.ping_ms));
    // After a delay of our own, don't send all missed pings at once. The host couldn't answer in between.
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    let mut supervisor = Supervisor::restore(root, settings, first_version, sender.clone())?;
    let mut links = 0;

    loop {
        while supervisor.step()? {}
        tokio::select! {
            accepted = listener.accept() => {
                let (incoming, out) = accepted?;
                links += 1;
                tokio::spawn(listen(links, incoming, out, sender.clone()));
            }
            Some(event) = events.recv() => supervisor.handle(event)?,
            _ = ping.tick() => supervisor.ping(),
            _ = tick.tick() => {}
        }
    }
}

async fn listen(
    link: u64,
    mut incoming: Incoming,
    out: Outgoing,
    events: mpsc::UnboundedSender<Event>,
) {
    let Some(HostToSupervisor::Hello {
        instance, phase, ..
    }) = incoming.next().await
    else {
        return;
    };
    let _ = events.send(Event::Linked {
        link,
        out,
        instance,
        phase,
    });
    while let Some(message) = incoming.next().await {
        let _ = events.send(Event::Said { link, message });
    }
    let _ = events.send(Event::Unlinked { link });
}

impl Supervisor {
    fn restore(
        root: Root,
        settings: Settings,
        first_version: Option<String>,
        events: mpsc::UnboundedSender<Event>,
    ) -> Result<Supervisor> {
        let (mut journal, entries) = Journal::open(&root.journal())?;
        let me = Process::this()?;
        journal.append(Record::Supervisor {
            pid: me.pid,
            created: me.created,
        })?;
        let (mut current, mut active, mut candidate, mut swap) = (None, None, None, None);
        let (mut waiting, mut ended, mut versions) =
            (VecDeque::new(), HashMap::new(), HashMap::new());
        let (mut retired, mut introduced_by, mut reverted) = (Vec::new(), None, None);
        for Entry { record, .. } in entries {
            match record {
                Record::Supervisor { .. } => {}
                Record::Reverted {
                    swap: id,
                    version,
                    to,
                    detail,
                } => {
                    retired.retain(|old| *old != to);
                    current = Some(to);
                    introduced_by = None;
                    reverted = Some(SupervisorToHost::Outcome {
                        swap: id,
                        version,
                        ok: false,
                        detail,
                    });
                }
                Record::Current { version } => current = Some(version),
                Record::Host {
                    instance,
                    version,
                    pid,
                    created,
                    standby,
                } => {
                    *(if standby { &mut candidate } else { &mut active }) =
                        Some((instance, version, pid, created));
                }
                Record::Requested { swap: id, version } => {
                    versions.insert(id.clone(), version.clone());
                    waiting.push_back((id, version));
                }
                Record::Stage {
                    swap: id,
                    stage,
                    detail,
                } => {
                    waiting.retain(|(other, _)| *other != id);
                    let version = versions
                        .get(&id)
                        .cloned()
                        .ok_or("the journal has a stage without a request")?;
                    let deadline = deadline(&settings, stage);
                    swap = Some(Swap {
                        id,
                        version,
                        stage,
                        detail,
                        deadline,
                    });
                }
                Record::Finished {
                    swap: id,
                    version,
                    ok,
                    detail,
                } => {
                    waiting.retain(|(other, _)| *other != id);
                    if ok {
                        retired.extend(
                            current
                                .replace(version.clone())
                                .filter(|old| *old != version),
                        );
                        active = candidate.take().or(active);
                        introduced_by = Some(id.clone());
                    }
                    (candidate, swap) = (None, None);
                    ended.insert(
                        id.clone(),
                        SupervisorToHost::Outcome {
                            swap: id,
                            version,
                            ok,
                            detail,
                        },
                    );
                }
            }
        }
        let current = match current {
            Some(current) => current,
            None => {
                let version = first_version.ok_or("the first start needs --current")?;
                journal.append(Record::Current {
                    version: version.clone(),
                })?;
                version
            }
        };

        let role = |host: Option<(String, String, u32, u64)>, standby| {
            host.map(|(instance, version, pid, created)| (instance, version, pid, created, standby))
        };
        let hosts: Vec<_> = role(active, false)
            .into_iter()
            .chain(role(candidate, true))
            .collect();
        let mut this = Supervisor {
            start: Instant::now(),
            program: std::env::current_exe()?,
            introduced_by,
            failures: VecDeque::new(),
            not_before: Instant::now(),
            reverted,
            active: None,
            candidate: None,
            root,
            settings,
            journal,
            current,
            swap,
            waiting,
            ended,
            retired,
            events,
        };
        end_unknown(&hosts.iter().map(|host| host.0.as_str()).collect::<Vec<_>>())?;
        for (instance, version, pid, created, standby) in hosts {
            let Some(process) = Process::find(pid, created) else {
                end_leftovers(&instance)?;
                continue;
            };
            let process = this.watch(&instance, process);
            let host = Host {
                process: Some(process),
                ..Host::new(instance, version, this.silence())
            };
            *(if standby {
                &mut this.candidate
            } else {
                &mut this.active
            }) = Some(host);
        }

        // In preflight the new version has touched nothing, so another one is simply started.
        if this.candidate.is_none()
            && this
                .swap
                .as_ref()
                .is_some_and(|swap| !matches!(swap.stage, Stage::Preflight | Stage::RollingBack))
        {
            this.fail("it was gone when the supervisor came back")?;
        }
        Ok(this)
    }

    /// Does one thing, and returns whether there may be more to do right away.
    fn step(&mut self) -> Result<bool> {
        // Started again by the rules below once it's gone. An unhealthy new version is a failed handover instead.
        if let Some(host) = &mut self.active
            && let Phase::Unhealthy(reason) = host.phase.clone()
        {
            host.stop(&reason);
        }
        // Windows still hasn't created these, and we've given up on them. If they do appear, they're ended at once.
        let given_up = |host: &mut Host| host.stopped.is_some() && host.process.is_none();
        if self.active.take_if(given_up).is_some() {
            self.failed("it couldn't be started in time")?;
        }
        self.candidate.take_if(given_up);

        let Some(swap) = &self.swap else {
            return self.step_without_swap();
        };
        let late = swap
            .deadline
            .is_some_and(|deadline| Instant::now() > deadline);

        match swap.stage {
            Stage::Preflight => {
                // The old version keeps serving meanwhile, and is brought back if it crashes.
                if self.active.is_none() && self.start_current()? {
                    return Ok(true);
                }
                match self.candidate.as_ref().map(|host| host.phase.clone()) {
                    None => self.start(true)?,
                    Some(Phase::Ready) => self.enter(Stage::Draining, "")?,
                    Some(Phase::Unhealthy(reason)) => self.fail(&reason)?,
                    Some(_) if late => self.fail("it didn't report in time after its start")?,
                    Some(_) => return Ok(false),
                }
            }
            Stage::Draining => match &mut self.active {
                // It crashed and took its commands with it. There's nothing left to wait for.
                None => self.enter(Stage::TakingOver, "")?,
                Some(host) if host.phase == Phase::Drained => self.enter(Stage::Releasing, "")?,
                Some(host) => {
                    host.tell(SupervisorToHost::Drain {
                        swap: swap.id.clone(),
                    });
                    return Ok(false);
                }
            },
            Stage::Releasing => match &mut self.active {
                None => self.enter(Stage::TakingOver, "")?,
                Some(host) => {
                    host.tell(SupervisorToHost::Release);
                    if late {
                        host.stop("it didn't close in time");
                    }
                    return Ok(false);
                }
            },
            Stage::TakingOver => match &mut self.candidate {
                None => self.fail("it's gone")?,
                Some(host) => match host.phase.clone() {
                    Phase::Serving => self.enter(Stage::Probation, "")?,
                    Phase::Unhealthy(reason) => self.fail(&reason)?,
                    // With a slow disk, the old version would take just as long to come back.
                    _ if late
                        && !(host.on_disk
                            && host.busy < Duration::from_millis(self.settings.hang_ms)) =>
                    {
                        self.fail("it didn't take over in time")?;
                    }
                    phase => {
                        if phase == Phase::Ready {
                            host.tell(SupervisorToHost::TakeOver);
                        }
                        return Ok(false);
                    }
                },
            },
            Stage::Probation => match &self.candidate {
                None => self.fail("it's gone")?,
                // Time alone isn't enough. If its main loop hasn't been free since then, it may hang.
                Some(host)
                    if swap.deadline.is_some_and(|deadline| {
                        host.link.is_some() && host.free_ms > self.ms(deadline)
                    }) =>
                {
                    self.finish(true)?;
                }
                Some(_) => return Ok(false),
            },
            // The old version starts only when the new one is really gone. Only one may have the sessions.
            Stage::RollingBack => match &mut self.candidate {
                None => self.finish(false)?,
                Some(host) => {
                    host.stop("the handover failed");
                    return Ok(host.process.is_none());
                }
            },
        }
        Ok(true)
    }

    fn step_without_swap(&mut self) -> Result<bool> {
        let Some(host) = &mut self.active else {
            return self.start_current();
        };
        match &host.phase {
            Phase::Draining | Phase::Drained => host.tell(SupervisorToHost::Resume),
            Phase::Serving => {
                if let Some((id, version)) = self.waiting.pop_front() {
                    let same = version == self.current;
                    self.swap = Some(Swap {
                        id,
                        version,
                        stage: Stage::Preflight,
                        detail: String::new(),
                        deadline: None,
                    });
                    if same {
                        // Two sessions asked for the same version.
                        self.finish(true)?;
                    } else {
                        self.enter(Stage::Preflight, "")?;
                    }
                    return Ok(true);
                }
            }
            Phase::Starting | Phase::Ready | Phase::TakingOver | Phase::Unhealthy(_) => {}
        }
        Ok(false)
    }

    /// Saves the next stage. Acting on it is up to `step`.
    fn enter(&mut self, stage: Stage, detail: &str) -> Result<()> {
        let Some(swap) = &mut self.swap else {
            return Err("no handover in progress".into());
        };
        let name = format!("{stage:?}").to_lowercase();
        self.root.kill_point(&format!("supervisor-before-{name}"));
        self.journal.append(Record::Stage {
            swap: swap.id.clone(),
            stage,
            detail: detail.into(),
        })?;
        self.root.kill_point(&format!("supervisor-after-{name}"));
        (swap.stage, swap.detail, swap.deadline) =
            (stage, detail.into(), deadline(&self.settings, stage));
        Ok(())
    }

    /// Every failure takes the same way back, at whatever stage it happens.
    fn fail(&mut self, reason: &str) -> Result<()> {
        eprintln!("handover failed: {reason}");
        self.enter(Stage::RollingBack, reason)
    }

    fn finish(&mut self, ok: bool) -> Result<()> {
        let Some(Swap {
            id,
            version,
            detail,
            ..
        }) = self.swap.take()
        else {
            return Err("no handover in progress".into());
        };
        self.root.kill_point("supervisor-before-finished");
        self.journal.append(Record::Finished {
            swap: id.clone(),
            version: version.clone(),
            ok,
            detail: detail.clone(),
        })?;
        self.root.kill_point("supervisor-after-finished");
        if ok {
            if self.current != version {
                self.retired
                    .push(std::mem::replace(&mut self.current, version.clone()));
                self.clean_up();
            }
            self.active = self.candidate.take().or(self.active.take());
            self.failures.clear();
            self.introduced_by = Some(id.clone());
        }
        // If no host is there to hear it, the next one asks.
        let outcome = SupervisorToHost::Outcome {
            swap: id.clone(),
            version,
            ok,
            detail,
        };
        if let Some((_, out)) = self.active.as_ref().and_then(|host| host.link.as_ref()) {
            out.send(&outcome);
        }
        self.ended.insert(id, outcome);
        Ok(())
    }

    /// Deletes versions that have been replaced, except the last one. In the background, because the virus scanner
    /// may hold on to program files for a while. What can't be deleted now gets another chance next time.
    fn clean_up(&self) {
        let keep = [
            self.current.clone(),
            self.retired.last().cloned().unwrap_or_default(),
        ];
        let old: Vec<_> = self
            .retired
            .iter()
            .filter(|version| {
                !keep.contains(version)
                    && self.waiting.iter().all(|(_, waiting)| waiting != *version)
            })
            .map(|version| self.root.version(version))
            .filter(|folder| folder.exists())
            .collect();
        std::thread::spawn(move || {
            for folder in old {
                if let Err(error) = retry("delete old version", || fs::remove_dir_all(&folder)) {
                    eprintln!("couldn't delete an old version: {error}");
                }
            }
        });
    }

    fn start_current(&mut self) -> Result<bool> {
        if Instant::now() < self.not_before {
            return Ok(false);
        }
        self.start(false)?;
        Ok(true)
    }

    /// Starts a host in the background, because it can take seconds and in bad cases forever.
    fn start(&mut self, standby: bool) -> Result<()> {
        let version = match &self.swap {
            Some(swap) if standby => swap.version.clone(),
            _ => self.current.clone(),
        };
        let instance = new_id("host");
        let output = File::create(self.root.log(&instance))?;
        let mut arguments = Vec::new();
        for (name, value) in [
            ("--root", self.root.0.display().to_string()),
            ("--instance", instance.clone()),
            ("--version", version.clone()),
            ("--supervisor", self.program.display().to_string()),
        ] {
            arguments.extend([name.to_owned(), value]);
        }
        if standby {
            arguments.push("--standby".into());
        }
        let (root, events, name, folder) = (
            self.root.clone(),
            self.events.clone(),
            instance.clone(),
            self.root.version(&version),
        );
        let program = self.root.host_program(&version);
        std::thread::spawn(move || {
            // Until its identity is saved, the host dies with this process. So there's never one that nobody knows.
            let result = Job::deadly(&name).and_then(|job| {
                let launch = Launch {
                    what: What::Program(&program, &arguments),
                    folder: &folder,
                    variables: &[],
                    output: &output,
                    job: Some(&job),
                    leave_job: false,
                };
                root.hang_point("supervisor-start-hangs");
                let process = retry("start host", || launch.start())?;
                Ok((job, process))
            });
            root.kill_point("supervisor-host-started");
            let _ = events.send(Event::Launched {
                instance: name,
                result,
            });
        });

        let patience =
            Duration::from_millis(self.settings.preflight_ms + self.settings.takeover_ms);
        let host = Host::new(instance, version, patience);
        *(if standby {
            &mut self.candidate
        } else {
            &mut self.active
        }) = Some(host);
        Ok(())
    }

    fn launched(&mut self, instance: &str, result: std::io::Result<(Job, Process)>) -> Result<()> {
        let standby = self
            .candidate
            .as_ref()
            .is_some_and(|host| host.instance == instance);
        // If we've given up on it, leaving this function ends the process along with its job.
        let Some(host) = self.find(|host| host.instance == instance) else {
            return Ok(());
        };
        let version = host.version.clone();
        match result {
            Ok((job, process)) => {
                let (pid, created) = (process.pid, process.created);
                self.journal.append(Record::Host {
                    instance: instance.into(),
                    version,
                    pid,
                    created,
                    standby,
                })?;
                self.root.kill_point("supervisor-host-saved");
                job.defuse()?;
                let process = self.watch(instance, process);
                if let Some(host) = self.find(|host| host.instance == instance) {
                    host.process = Some(process);
                }
            }
            Err(error) if standby => {
                self.candidate = None;
                self.fail(&format!("it couldn't be started: {error}"))?;
            }
            Err(error) => {
                self.active = None;
                self.failed(&format!("it couldn't be started: {error}"))?;
            }
        }
        Ok(())
    }

    fn watch(&self, instance: &str, process: Process) -> Arc<Process> {
        let process = Arc::new(process);
        let (watched, events, instance) =
            (process.clone(), self.events.clone(), instance.to_owned());
        std::thread::spawn(move || {
            let code = watched.wait(None).unwrap_or(u32::MAX);
            let _ = events.send(Event::Exited { instance, code });
        });
        process
    }
    fn handle(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Launched { instance, result } => self.launched(&instance, result)?,
            Event::Linked {
                link,
                out,
                instance,
                phase,
            } => {
                if let Some(outcome) = &self.reverted {
                    out.send(outcome);
                }
                let quiet_until = Instant::now() + self.patience();
                match self.find(|host| host.instance == instance) {
                    Some(host) => {
                        (host.link, host.phase, host.told, host.unanswered) =
                            (Some((link, out)), phase, None, 0);
                        host.quiet_until = quiet_until;
                    }
                    None => eprintln!("a host we don't know connected: {instance}"),
                }
            }
            Event::Unlinked { link } => {
                let quiet_until = Instant::now() + self.silence();
                if let Some(host) =
                    self.find(|host| host.link.as_ref().is_some_and(|(id, _)| *id == link))
                {
                    (host.link, host.quiet_until) = (None, quiet_until);
                }
            }
            Event::Said { link, message } => {
                let Some(host) =
                    self.find(|host| host.link.as_ref().is_some_and(|(id, _)| *id == link))
                else {
                    return Ok(());
                };
                host.unanswered = 0;
                match message {
                    HostToSupervisor::Now { phase } => host.phase = phase,
                    HostToSupervisor::Handover { swap, version } => {
                        let out = host.link.as_ref().map(|(_, out)| out.clone());
                        self.requested(swap, version, out)?;
                    }
                    HostToSupervisor::Pong {
                        sent_ms,
                        busy_ms,
                        on_disk,
                    } => {
                        (host.busy, host.on_disk) = (Duration::from_millis(busy_ms), on_disk);
                        // It was free at this time or later, however long the answer took to get here.
                        host.free_ms = sent_ms.saturating_sub(busy_ms);
                    }
                    HostToSupervisor::Hello { .. } => {}
                }
            }
            Event::Exited { instance, code } => self.exited(&instance, code)?,
        }
        Ok(())
    }

    fn requested(&mut self, swap: String, version: String, out: Option<Outgoing>) -> Result<()> {
        if let Some(outcome) = self.ended.get(&swap) {
            if let Some(out) = out {
                out.send(outcome);
            }
        } else if self.swap.as_ref().is_none_or(|open| open.id != swap)
            && self.waiting.iter().all(|(id, _)| *id != swap)
        {
            self.root.kill_point("supervisor-before-requested");
            self.journal.append(Record::Requested {
                swap: swap.clone(),
                version: version.clone(),
            })?;
            self.root.kill_point("supervisor-after-requested");
            self.waiting.push_back((swap, version));
        }
        Ok(())
    }

    fn exited(&mut self, instance: &str, code: u32) -> Result<()> {
        // Before anyone else gets the sessions, whatever this host was running has to be over.
        let count = end_leftovers(instance)?;
        if count > 0 {
            eprintln!("LEFTOVERS: ended {count} processes of a host that was gone");
        }
        let stage = self.swap.as_ref().map(|swap| swap.stage);
        if let Some(host) = self.active.take_if(|host| host.instance == instance) {
            if stage != Some(Stage::Releasing) {
                self.failed(&self.explain(&host, code))?;
            }
        } else if let Some(host) = self.candidate.take_if(|host| host.instance == instance)
            && stage != Some(Stage::RollingBack)
        {
            self.fail(&self.explain(&host, code))?;
        }
        Ok(())
    }

    /// The current version failed. The first restart is immediate, then the pauses grow. If it goes on like this,
    /// the version before it comes back. Probation can't catch everything.
    fn failed(&mut self, reason: &str) -> Result<()> {
        eprintln!("version {} failed: {reason}", self.current);
        let now = Instant::now();
        self.failures.push_back(now);
        let window = Duration::from_millis(self.settings.failing_ms);
        self.failures
            .retain(|failure| now.duration_since(*failure) < window);
        if self.failures.len() >= 3
            && let Some(to) = self.retired.last().cloned()
            && let Some(swap) = self.introduced_by.clone()
        {
            let version = self.current.clone();
            let detail = format!(
                "it failed {} times after its probation, most recently: {reason}",
                self.failures.len()
            );
            self.journal.append(Record::Reverted {
                swap: swap.clone(),
                version: version.clone(),
                to: to.clone(),
                detail: detail.clone(),
            })?;
            self.retired.pop();
            self.failures.clear();
            self.introduced_by = None;
            self.reverted = Some(SupervisorToHost::Outcome {
                swap,
                version,
                ok: false,
                detail,
            });
            self.current = to;
        }
        let pause = match self.failures.len() {
            0 | 1 => 0,
            count => 100 << count.min(8),
        };
        self.not_before = now + Duration::from_millis(pause);
        Ok(())
    }
    fn explain(&self, host: &Host, code: u32) -> String {
        if let Some(reason) = &host.stopped {
            return reason.clone();
        }
        let log = fs::read(self.root.log(&host.instance)).unwrap_or_default();
        let log = String::from_utf8_lossy(&log);
        let last: Vec<&str> = log
            .lines()
            .filter(|line| !line.trim().is_empty())
            .rev()
            .take(3)
            .collect();
        let last: Vec<&str> = last.into_iter().rev().collect();
        format!(
            "it ended with code {code:#x}. Last output: {}",
            last.join(" | ")
        )
    }

    /// Finds hosts that hang.
    fn ping(&mut self) {
        let (limit, disk_limit) = (self.silence(), Duration::from_millis(self.settings.hang_ms));
        let sent_ms = self.ms(Instant::now());
        let silent = |pings: u32| Duration::from_millis(self.settings.ping_ms * u64::from(pings));
        let active = self.active.iter_mut().map(|host| (host, false));
        let candidate = self.candidate.iter_mut().map(|host| (host, true));
        for (host, on_handover) in active.chain(candidate) {
            let starting = matches!(host.phase, Phase::Starting | Phase::TakingOver);
            match &host.link {
                Some((_, out)) => {
                    out.send(&SupervisorToHost::Ping { sent_ms });
                    host.unanswered += 1;
                    if starting {
                        // On a handover, only the deadline of the stage counts. The new host may have been on standby
                        // for hours, until the user decided.
                        if !on_handover && Instant::now() > host.quiet_until {
                            host.stop("it didn't get ready in time");
                        }
                    } else if silent(host.unanswered) > limit {
                        host.stop("it stopped answering");
                    } else if host.busy > if host.on_disk { disk_limit } else { limit } {
                        host.stop("it answers, but its main loop hangs");
                    }
                }
                None if Instant::now() > host.quiet_until => host.stop("it didn't connect in time"),
                None => {}
            }
        }
    }
    /// A point in time as milliseconds since this supervisor started.
    fn ms(&self, time: Instant) -> u64 {
        time.saturating_duration_since(self.start).as_millis() as u64
    }

    /// How long a host may be silent, or disconnected.
    fn silence(&self) -> Duration {
        let probation = self
            .swap
            .as_ref()
            .is_some_and(|swap| swap.stage == Stage::Probation);
        Duration::from_millis(if probation {
            self.settings.probation_hang_ms
        } else {
            self.settings.hang_ms
        })
    }

    /// How long a host may take from its start until it serves.
    fn patience(&self) -> Duration {
        Duration::from_millis(self.settings.preflight_ms + self.settings.takeover_ms)
    }

    fn find(&mut self, wanted: impl Fn(&Host) -> bool) -> Option<&mut Host> {
        self.active
            .iter_mut()
            .chain(self.candidate.iter_mut())
            .find(|host| wanted(host))
    }
}

fn deadline(settings: &Settings, stage: Stage) -> Option<Instant> {
    let limit = match stage {
        Stage::Preflight => settings.preflight_ms,
        Stage::Releasing => settings.release_ms,
        Stage::TakingOver => settings.takeover_ms,
        Stage::Probation => settings.probation_ms,
        // Draining ends with the commands or a decision by the user, rolling back with the end of a process.
        Stage::Draining | Stage::RollingBack => return None,
    };
    Some(Instant::now() + Duration::from_millis(limit))
}
