//! Plays all programs of Sepulkit in the tests of the supervisor.
//!
//! The name of the file says which one, and the file `flavour` next to it says what's wrong with
//! that version. A host writes down what it does in `events.txt` in Sepulkit's folder.

use std::{
    env,
    fs::{self, File, OpenOptions, TryLockError},
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::mpsc::{Receiver, channel},
    thread::{sleep, spawn},
    time::{Duration, Instant},
};

use sepulkit_link::{client::IN_USE, place::Place};
use sepulkit_supervisor::{
    link::{self, Link},
    machine::Limits,
    message::{NEW, Order, Phase, ToHost},
    platform, run,
    state::{self, Request, StateFile},
    version::Versions,
};

fn main() -> ExitCode {
    let program = env::current_exe().expect("a program has a path");
    let name = program.file_stem().unwrap_or_default().to_string_lossy();
    let own = &run::own_folder().expect("it's in a folder");
    let flavour = fs::read_to_string(own.join("flavour")).unwrap_or_default();
    let flavour = flavour.trim();
    match &*name {
        "sepulkit-supervisor" => supervisor(flavour),
        "sepulkit-host" => host(own, flavour),
        "sepulkit" => {
            println!("sepulkit, which is {flavour}");
            match flavour {
                "bad cli" => ExitCode::FAILURE,
                _ => ExitCode::SUCCESS,
            }
        }
        "sepulkit-desktop" => match flavour {
            "no window" => {
                eprintln!("There's no window.");
                ExitCode::from(9)
            }
            _ => ExitCode::SUCCESS,
        },
        other => {
            eprintln!("nobody has told me how to play {other}");
            ExitCode::from(2)
        }
    }
}

/// The real one, but in a hurry.
fn supervisor(flavour: &str) -> ExitCode {
    let is = |wanted: &str| env::args().any(|argument| argument == wanted);
    let is_check = is(run::CHECK);
    match flavour {
        "bad supervisor" if !is_check => return ExitCode::from(7),
        "stuck supervisor" if !is_check => be_stuck(),
        "supervisor that dies" if is("--successor") => drop(spawn(die_in_charge)),
        _ => {}
    }
    run::main_with(run::Options {
        limits: Limits {
            check: Duration::from_secs(60),
            start: Duration::from_secs(20),
            leave: Duration::from_secs(2),
            step: Duration::from_secs(2),
            take_over: Duration::from_secs(20),
            probation: Duration::from_millis(500),
            proof: Duration::from_secs(3),
            silence: Duration::from_secs(5),
            failures: 3,
            failing: Duration::from_secs(60),
            trouble: Duration::from_millis(100),
            repair: Duration::from_secs(1),
            pause: Duration::from_millis(50),
            longest_pause: Duration::from_millis(500),
            tries: 5,
        },
        guard: Duration::from_secs(1),
    })
}

/// Waits until everything depends on it.
fn die_in_charge() {
    let place = Place::from_env().expect("the test says where");
    let state = Versions::of(&place.folder).state();
    let own = platform::this().ok();
    let last = || state::read(&state).ok().flatten()?.process;
    while last() != own {
        sleep(Duration::from_millis(10));
    }
    sleep(Duration::from_millis(100));
    std::process::exit(8);
}

/// Has everything that a supervisor has, but never does anything with it.
fn be_stuck() {
    let place = Place::from_env().expect("the test says where");
    let _lock = place.become_service().expect("it can write there");
    let runtime = tokio::runtime::Builder::new_multi_thread();
    let runtime = { runtime }.enable_all().build().expect("it has threads");
    let pipe = sepulkit_supervisor::message::pipe(&place.pipe);
    let pipe = runtime.block_on(sepulkit_link::pipe::Listener::bind(&pipe));
    let state = Versions::of(&place.folder).state();
    let (mut file, state) = StateFile::open(&state).expect("it can read the state");
    let mut state = state.unwrap_or_default();
    state.process = platform::this().ok();
    file.save(&state).expect("it can save the state");
    sleep(Duration::from_secs(1000));
    drop(pipe);
}

struct Host {
    folder: PathBuf,
    name: String,
    flavour: String,
    link: Link,
    inbox: Receiver<ToHost>,
}

fn host(own: &Path, flavour: &str) -> ExitCode {
    let place = Place::from_env().expect("the test says where");
    let is_new = env::args().any(|argument| argument == NEW);
    let instance = link::instance().expect("a supervisor has started it");
    let (outbox, inbox) = channel();
    let listener = move |message| drop(outbox.send(message));
    let takes_commands = (flavour == "takes commands").then(|| {
        let mut pipe = place.pipe.clone().into_os_string();
        pipe.push("-next");
        pipe.into()
    });
    let link = Link::start(&place, instance, takes_commands, listener);
    let host = Host {
        folder: place.folder.clone(),
        name: own.file_name().unwrap_or_default().to_string_lossy().into(),
        flavour: flavour.to_owned(),
        link: link.expect("it can start a thread"),
        inbox,
    };
    host.play(is_new)
}

impl Host {
    fn is(&self, flavour: &str) -> bool {
        self.flavour == flavour
    }

    /// Readers may see a line that isn't finished yet, but no two lines ever mix.
    fn write_down(&self, event: &str) {
        let line = format!("{} {} {event}\n", std::process::id(), self.name);
        let path = self.folder.join("events.txt");
        let file = OpenOptions::new().create(true).append(true).open(path);
        let _ = file.and_then(|mut file| file.write_all(line.as_bytes()));
    }

    fn play(self, is_new: bool) -> ExitCode {
        if self.is("always dies") {
            return ExitCode::from(5);
        }
        if is_new {
            self.write_down("is new");
            match &*self.flavour {
                "dies at once" => return ExitCode::from(6),
                "never ready" => sleep(Duration::from_secs(1000)),
                _ => {}
            }
        }
        self.link.set_phase(Phase::Ready);
        loop {
            match self.inbox.recv() {
                Ok(ToHost::Do {
                    order: Order::TakeOver,
                    ..
                }) => break,
                Ok(ToHost::Do {
                    order: Order::End, ..
                })
                | Err(_) => return ExitCode::SUCCESS,
                Ok(_) => {}
            }
        }
        self.link.set_phase(Phase::TakingOver);
        self.link.begin("opening the sessions");
        match &*self.flavour {
            "dies taking over" => return ExitCode::from(7),
            "stuck taking over" => sleep(Duration::from_secs(1000)),
            "fails to take over" => {
                let problem = "There's no session.".into();
                self.link.set_phase(Phase::Failed(problem));
                sleep(Duration::from_secs(1000));
            }
            _ => {}
        }
        let Some(_lock) = self.lock() else {
            return ExitCode::from(IN_USE as u8);
        };
        self.link.finish();
        self.link.set_phase(Phase::Serving);
        self.write_down("works");
        let code = self.work(is_new);
        self.write_down("ends");
        code
    }

    /// The same file as the one of the real host.
    fn lock(&self) -> Option<File> {
        let file = File::create(self.folder.join("lock")).ok()?;
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Some(file),
                Err(TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(5) => {
                    sleep(Duration::from_millis(10));
                }
                Err(_) => return None,
            }
        }
    }

    fn work(&self, is_new: bool) -> ExitCode {
        let start = Instant::now();
        let mut is_paused = false;
        let mut has_heir = false;
        loop {
            sleep(Duration::from_millis(5));
            let age = start.elapsed();
            let is_later = age > Duration::from_millis(300);
            if !is_later || !self.is("stuck on probation") {
                self.link.beat();
            }
            match &*self.flavour {
                "dies on probation" if is_later => return ExitCode::from(8),
                "dies later" if age > Duration::from_secs(3) => return ExitCode::from(9),
                "fails on probation" if is_later && is_new => {
                    let problem = "It can't go on.".into();
                    self.link.set_phase(Phase::Failed(problem));
                }
                "never proven" | "fails on probation" => {}
                _ if is_later && is_new => self.link.set_proven(),
                _ => {}
            }
            self.pass_on_wishes();
            #[cfg(windows)]
            if fs::remove_file(self.folder.join("create")).is_ok() {
                self.create_two();
            }
            while let Ok(message) = self.inbox.try_recv() {
                match message {
                    ToHost::Do { order, heir } => {
                        has_heir = heir.is_some();
                        let heir = heir.map(|heir| {
                            let text = serde_json::to_string(&heir).expect("it's plain data");
                            format!(" {text}")
                        });
                        let heir = heir.unwrap_or_default();
                        self.write_down(&format!("hears {order:?}{heir}"));
                        match order {
                            Order::Pause => is_paused = true,
                            Order::GoOn => {
                                is_paused = false;
                                self.link.set_phase(Phase::Serving);
                            }
                            Order::End if self.is("hates to end") => {}
                            Order::End => return ExitCode::SUCCESS,
                            Order::TakeOver => {}
                        }
                    }
                    ToHost::Ended { outcome } => {
                        // The real one keeps the request in a file of its own until then.
                        let wish = self.folder.join("wishes").join(outcome.id.to_string());
                        let _ = fs::remove_file(wish);
                        self.link.forget(outcome.id);
                        let text = serde_json::to_string(&outcome).expect("it's plain data");
                        self.write_down(&format!("hears about {text}"));
                    }
                    ToHost::Trusted if is_new => self.write_down("is trusted"),
                    _ => {}
                }
            }
            if fs::remove_file(self.folder.join("leave")).is_ok() {
                self.link.leave();
                self.link.say_goodbye();
                return ExitCode::SUCCESS;
            }
            if is_paused {
                // Commands are running as long as this is there.
                let is_busy = self.folder.join("busy").exists();
                self.link.set_phase(match is_busy && !has_heir {
                    true => Phase::Pausing,
                    false => Phase::Paused,
                });
            }
        }
    }

    /// Creates a program that it doesn't wake up, and one that runs.
    #[cfg(windows)]
    fn create_two(&self) {
        use std::{os::windows::process::CommandExt, process::Command};
        const NO_WINDOW: u32 = 0x0800_0000;
        const ASLEEP: u32 = 4;
        for (what, flags) in [("asleep", NO_WINDOW | ASLEEP), ("awake", NO_WINDOW)] {
            let mut ping = Command::new("ping");
            ping.args(["-n", "120", "127.0.0.1"]).creation_flags(flags);
            #[expect(
                clippy::zombie_processes,
                reason = "it's about what a host leaves behind"
            )]
            let ping = ping.spawn().expect("every Windows has it");
            let process = platform::identify(ping.id()).expect("it has just started");
            let text = serde_json::to_string(&process).expect("it's plain data");
            self.write_down(&format!("creates {what} {text}"));
        }
    }

    /// The test plays the agent that wants another version.
    fn pass_on_wishes(&self) {
        let wishes = fs::read_dir(self.folder.join("wishes"));
        for wish in wishes.into_iter().flatten().flatten() {
            let text = fs::read(wish.path()).unwrap_or_default();
            if let Ok(request) = serde_json::from_slice::<Request>(&text) {
                self.link.want(request);
            }
        }
    }
}
