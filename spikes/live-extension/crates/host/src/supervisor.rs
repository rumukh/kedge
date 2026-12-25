//! One extension's life: built, tested, live, replaced, rolled back.
//!
//! Two threads share the work. One builds and tests new versions, which can take a while. The other
//! owns the live version, so what the user does is handled in order and never waits for a build.

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use spike_contain::Usage;
use spike_protocol::{Build, Built, Failure, FailureKind, Problem, Reply, Request, ui};

use crate::process::{Patience, Process};
use crate::spare::Spare;

const BUILDER_MEMORY: u64 = 1 << 30;
/// Room for the engine's own limit of 64 MiB and for passing on what it describes.
pub const RUNTIME_MEMORY: u64 = 160 << 20;

/// All of these are longer than what the engine allows, so its gentler stop comes first.
const BUILD: Patience = Patience {
    busy: Duration::from_secs(10),
    total: Duration::from_secs(60),
};
const LOAD: Patience = Patience {
    busy: Duration::from_millis(2500),
    total: Duration::from_secs(20),
};
const EVENT: Patience = Patience {
    busy: Duration::from_millis(500),
    total: Duration::from_secs(5),
};

/// How often a version may be restarted when it isn't to blame. After that it probably is.
const RESTARTS: u32 = 3;

/// The programs that run what can't be trusted.
#[derive(Clone, Debug)]
pub struct Programs {
    pub builder: PathBuf,
    pub runtime: PathBuf,
    /// What the operating system lets the runtime have.
    pub runtime_memory: u64,
}

/// What the app gets to know.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Update {
    /// Draw this from now on. It has been checked. The timeline is there when a new version went
    /// live with it.
    Show {
        version: u32,
        panel: Box<RawValue>,
        timeline: Option<Timeline>,
    },
    /// The new version isn't going live. The old one is still there.
    Rejected {
        version: u32,
        problems: Vec<Problem>,
        failure: Option<Failure>,
        timeline: Timeline,
    },
    /// The live version failed. The good one's panel follows, unless there is none left.
    RolledBack {
        from: u32,
        to: Option<u32>,
        why: Failure,
        micros: u64,
    },
    /// The process ended or got stuck through no fault of the extension. The same version carries on
    /// in a new one.
    Restarted {
        version: u32,
    },
    /// A handler threw. The version is still live.
    Threw {
        version: u32,
        message: String,
    },
    Log {
        version: u32,
        lines: Vec<String>,
    },
}

/// When each step was done, in microseconds of system time, so other processes can add theirs.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Timeline {
    pub saved: u64,
    /// The host has the new text and nothing else to do first.
    pub noticed: u64,
    /// Transpiled and type-checked.
    pub built: u64,
    /// Loaded in its own process, with all tests passed.
    pub tested: u64,
    /// The old version is idle and has handed over its state.
    pub taken_over: u64,
    /// Described for the first time, and checked.
    pub described: u64,
    /// Parts of the build, as durations.
    pub transpile: u64,
    pub check: u64,
}

pub fn now() -> u64 {
    let time = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(time.as_micros()).unwrap_or(u64::MAX)
}

struct Save {
    version: u32,
    source: String,
    saved: u64,
}

enum Command {
    GoLive(Box<Candidate>),
    Event(ui::Event),
    /// The runtime process with this number is gone.
    Ended(u32),
}

type Runtime = Process<Reply>;
type Runtimes = Arc<Spare<Reply>>;

struct Candidate {
    version: u32,
    javascript: Arc<str>,
    runtime: Runtime,
    timeline: Timeline,
}

/// Looks after one extension.
pub struct Host {
    saves: Sender<Save>,
    commands: Sender<Command>,
    versions: AtomicU32,
    process: Arc<Mutex<Option<(u32, Usage)>>>,
}

impl Host {
    pub fn new(programs: &Programs, updates: Sender<Update>) -> io::Result<Self> {
        let (saves, to_build) = channel();
        let (commands, to_do) = channel();

        let builders = Spare::new(programs.builder.clone(), BUILDER_MEMORY, |_| ())?;
        let ended = commands.clone();
        let runtimes = Arc::new(Spare::new(
            programs.runtime.clone(),
            programs.runtime_memory,
            move |number| {
                let _ = ended.send(Command::Ended(number));
            },
        )?);

        let workshop = Workshop {
            builders,
            runtimes: Arc::clone(&runtimes),
            commands: commands.clone(),
            updates: updates.clone(),
        };
        std::thread::Builder::new()
            .name("workshop".into())
            .spawn(move || workshop.run(&to_build))?;
        let process = Arc::new(Mutex::new(None));
        let stage = Stage {
            runtimes,
            updates,
            live: None,
            good: Vec::new(),
            process: Arc::clone(&process),
        };
        std::thread::Builder::new()
            .name("stage".into())
            .spawn(move || stage.run(&to_do))?;
        Ok(Self {
            saves,
            commands,
            versions: AtomicU32::new(0),
            process,
        })
    }

    /// Takes a new version of the source. Returns its number.
    pub fn save(&self, source: String, saved: u64) -> u32 {
        let version = self.versions.fetch_add(1, Ordering::Relaxed) + 1;
        // The threads end only with the host itself.
        let _ = self.saves.send(Save {
            version,
            source,
            saved,
        });
        version
    }

    pub fn event(&self, event: ui::Event) {
        let _ = self.commands.send(Command::Event(event));
    }

    /// The number of the live process.
    pub fn process(&self) -> Option<u32> {
        self.process
            .lock()
            .expect("nothing panics while holding it")
            .map(|(number, _)| number)
    }

    /// What the live process used when it last answered.
    pub fn usage(&self) -> Usage {
        let process = self
            .process
            .lock()
            .expect("nothing panics while holding it");
        process.map(|(_, usage)| usage).unwrap_or_default()
    }
}

/// Builds and tests.
struct Workshop {
    builders: Spare<Built>,
    runtimes: Runtimes,
    commands: Sender<Command>,
    updates: Sender<Update>,
}

impl Workshop {
    fn run(self, saves: &Receiver<Save>) {
        while let Ok(mut save) = saves.recv() {
            // Only the latest matters.
            while let Ok(newer) = saves.try_recv() {
                save = newer;
            }
            let version = save.version;
            let mut timeline = Timeline {
                saved: save.saved,
                ..Timeline::default()
            };
            let sent = match self.prepare(save, &mut timeline) {
                Ok(candidate) => self
                    .commands
                    .send(Command::GoLive(Box::new(candidate)))
                    .is_ok(),
                Err((problems, failure)) => self
                    .updates
                    .send(Update::Rejected {
                        version,
                        problems,
                        failure,
                        timeline,
                    })
                    .is_ok(),
            };
            if !sent {
                break;
            }
        }
    }

    fn prepare(
        &self,
        save: Save,
        timeline: &mut Timeline,
    ) -> Result<Candidate, (Vec<Problem>, Option<Failure>)> {
        let failed = |failure| (Vec::new(), Some(failure));
        timeline.noticed = now();
        let built = take(&self.builders)
            .and_then(|mut builder| {
                builder.call(
                    &Build {
                        source: save.source,
                    },
                    BUILD,
                )
            })
            .map_err(|failure| {
                let message = format!("the type checker couldn't handle it: {}", failure.message);
                failed(Failure::new(failure.kind, message))
            })?;
        timeline.built = now();
        timeline.transpile = built.transpile_micros;
        timeline.check = built.check_micros;
        let Some(javascript) = built.javascript else {
            return Err((built.problems, None));
        };

        let mut runtime = take(&self.runtimes).map_err(failed)?;
        let load = Request::Load {
            javascript: javascript.clone(),
            test: true,
        };
        match runtime.call(&load, LOAD).map_err(failed)? {
            Reply::Loaded { log, .. } => {
                timeline.tested = now();
                if !log.is_empty() {
                    let _ = self.updates.send(Update::Log {
                        version: save.version,
                        lines: log,
                    });
                }
                Ok(Candidate {
                    version: save.version,
                    javascript: javascript.into(),
                    runtime,
                    timeline: *timeline,
                })
            }
            Reply::Failed(failure) => Err(failed(failure)),
            other => Err(failed(unexpected(&other))),
        }
    }
}

fn take<R: DeserializeOwned + Send + 'static>(spares: &Spare<R>) -> Result<Process<R>, Failure> {
    spares.take().map_err(|error| {
        Failure::new(
            FailureKind::Died,
            format!("the process couldn't be started: {error}"),
        )
    })
}

fn unexpected(reply: &Reply) -> Failure {
    Failure::new(
        FailureKind::Died,
        format!("it answered something else: {reply:?}"),
    )
}

struct Live {
    version: u32,
    javascript: Arc<str>,
    runtime: Runtime,
    /// State after the last reply.
    saved: Option<Box<RawValue>>,
    restarts: u32,
}

/// A version to go back to, with the state it had when it was replaced. The state a failed version
/// leaves behind may be what made it fail.
struct Good {
    version: u32,
    javascript: Arc<str>,
    saved: Option<Box<RawValue>>,
}

/// Owns what is live.
struct Stage {
    runtimes: Runtimes,
    updates: Sender<Update>,
    live: Option<Live>,
    good: Vec<Good>,
    process: Arc<Mutex<Option<(u32, Usage)>>>,
}

struct Shown {
    panel: Option<Box<RawValue>>,
    saved: Option<Box<RawValue>>,
    threw: Option<String>,
    log: Vec<String>,
}

fn show(runtime: &mut Runtime, request: &Request) -> Result<Shown, Failure> {
    match runtime.call(request, EVENT)? {
        Reply::Shown {
            panel,
            saved,
            threw,
            log,
            ..
        } => {
            if let Some(panel) = &panel {
                ui::Panel::parse(panel.get())
                    .map_err(|message| Failure::new(FailureKind::BadPanel, message))?;
            }
            Ok(Shown {
                panel,
                saved,
                threw,
                log,
            })
        }
        Reply::Failed(failure) => Err(failure),
        other => Err(unexpected(&other)),
    }
}

impl Stage {
    fn run(mut self, commands: &Receiver<Command>) {
        let mut waiting = VecDeque::new();
        loop {
            if waiting.is_empty() {
                let Ok(command) = commands.recv() else { return };
                waiting.push_back(command);
            }
            while let Ok(command) = commands.try_recv() {
                queue(&mut waiting, command);
            }
            match waiting.pop_front() {
                Some(Command::GoLive(candidate)) => self.go_live(*candidate),
                Some(Command::Event(event)) => self.event(event),
                Some(Command::Ended(number)) => self.ended(number),
                None => {}
            }
        }
    }

    fn tell(&self, update: Update) {
        // Nobody listening means the app is gone, and then this doesn't matter.
        let _ = self.updates.send(update);
    }

    fn go_live(&mut self, candidate: Candidate) {
        let Candidate {
            version,
            javascript,
            mut runtime,
            mut timeline,
        } = candidate;
        // The old version is idle now: this thread is the only one that gives it work.
        timeline.taken_over = now();
        let saved = self.live.as_ref().and_then(|live| live.saved.clone());
        match show(&mut runtime, &Request::Start { saved }) {
            Ok(Shown {
                panel: Some(panel),
                saved,
                log,
                ..
            }) => {
                timeline.described = now();
                let live = Live {
                    version,
                    javascript,
                    runtime,
                    saved,
                    restarts: 0,
                };
                note_usage(&self.process, &live);
                if let Some(old) = self.live.replace(live) {
                    let Live {
                        version,
                        javascript,
                        saved,
                        ..
                    } = old;
                    self.good.push(Good {
                        version,
                        javascript,
                        saved,
                    });
                }
                self.tell(Update::Show {
                    version,
                    panel,
                    timeline: Some(timeline),
                });
                if !log.is_empty() {
                    self.tell(Update::Log {
                        version,
                        lines: log,
                    });
                }
            }
            Ok(_) => self.reject(version, timeline, "it described nothing".into()),
            Err(failure) => self.reject(version, timeline, failure),
        }
    }

    fn reject(&self, version: u32, timeline: Timeline, failure: Failure) {
        let failure = Some(failure);
        self.tell(Update::Rejected {
            version,
            problems: Vec::new(),
            failure,
            timeline,
        });
    }

    fn event(&mut self, event: ui::Event) {
        let Some(live) = &mut self.live else { return };
        let version = live.version;
        match show(&mut live.runtime, &Request::Event(event)) {
            Ok(shown) => {
                if shown.saved.is_some() {
                    live.saved = shown.saved;
                }
                note_usage(&self.process, live);
                if let Some(panel) = shown.panel {
                    self.tell(Update::Show {
                        version,
                        panel,
                        timeline: None,
                    });
                }
                if let Some(message) = shown.threw {
                    self.tell(Update::Threw { version, message });
                }
                if !shown.log.is_empty() {
                    self.tell(Update::Log {
                        version,
                        lines: shown.log,
                    });
                }
            }
            Err(failure) if failure.kind == FailureKind::Stalled => self.restart(),
            Err(failure) => self.roll_back(failure),
        }
    }

    /// It wasn't doing anything, so this isn't its fault: someone ended it from outside.
    fn ended(&mut self, number: u32) {
        if self
            .live
            .as_ref()
            .is_some_and(|live| live.runtime.id() == number)
        {
            self.restart();
        }
    }

    /// The same version again, from the state it had after its last reply.
    fn restart(&mut self) {
        let Some(live) = self.live.take() else {
            return;
        };
        if live.restarts == RESTARTS {
            let why = Failure::new(FailureKind::Died, "its process keeps ending");
            self.back_to_good(live.version, why, Instant::now());
            return;
        }
        let version = live.version;
        let good = Good {
            version,
            javascript: live.javascript,
            saved: live.saved,
        };
        match self.resume(good) {
            Ok((mut again, panel)) => {
                again.restarts = live.restarts + 1;
                note_usage(&self.process, &again);
                self.live = Some(again);
                self.tell(Update::Restarted { version });
                self.tell(Update::Show {
                    version,
                    panel,
                    timeline: None,
                });
            }
            Err(why) => self.back_to_good(version, why, Instant::now()),
        }
    }

    fn roll_back(&mut self, why: Failure) {
        let start = Instant::now();
        let Some(mut bad) = self.live.take() else {
            return;
        };
        bad.runtime.kill();
        self.back_to_good(bad.version, why, start);
    }

    fn back_to_good(&mut self, from: u32, why: Failure, start: Instant) {
        let mut found = None;
        while let Some(good) = self.good.pop() {
            if let Ok(resumed) = self.resume(good) {
                found = Some(resumed);
                break;
            }
        }
        let micros = u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);
        let to = found.as_ref().map(|(live, _)| live.version);
        self.tell(Update::RolledBack {
            from,
            to,
            why,
            micros,
        });
        if let Some((live, panel)) = found {
            note_usage(&self.process, &live);
            self.tell(Update::Show {
                version: live.version,
                panel,
                timeline: None,
            });
            self.live = Some(live);
        }
    }

    /// Starts a version that has been live before. It has passed its tests already.
    fn resume(&self, good: Good) -> Result<(Live, Box<RawValue>), Failure> {
        let Good {
            version,
            javascript,
            saved,
        } = good;
        let mut runtime = take(&self.runtimes)?;
        let load = Request::Load {
            javascript: javascript.to_string(),
            test: false,
        };
        match runtime.call(&load, LOAD)? {
            Reply::Loaded { .. } => {}
            Reply::Failed(failure) => return Err(failure),
            other => return Err(unexpected(&other)),
        }
        let shown = show(&mut runtime, &Request::Start { saved })?;
        let panel = shown
            .panel
            .ok_or_else(|| Failure::from("it described nothing"))?;
        let live = Live {
            version,
            javascript,
            runtime,
            saved: shown.saved,
            restarts: 0,
        };
        Ok((live, panel))
    }
}

fn note_usage(process: &Mutex<Option<(u32, Usage)>>, live: &Live) {
    let usage = (live.runtime.id(), live.runtime.usage());
    *process.lock().expect("nothing panics while holding it") = Some(usage);
}

/// Adds to the queue. While the extension is behind, only the latest text of a field matters.
fn queue(waiting: &mut VecDeque<Command>, command: Command) {
    if let Command::Event(ui::Event::Change { id, .. }) = &command
        && let Some(Command::Event(ui::Event::Change { id: last, .. })) = waiting.back()
        && last == id
    {
        waiting.pop_back();
    }
    waiting.push_back(command);
}
