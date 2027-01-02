//! Changes between versions with real programs, which also get killed at any time.
//!
//! One small program plays all of Sepulkit, see `sepulkit-supervisor-actor`. `SEPULKIT_ROUNDS` says how often
//! to repeat the test with random kills.

use std::{
    cell::Cell,
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
    process::ExitStatus,
    sync::OnceLock,
    thread::sleep,
    time::{Duration, Instant},
};

use sepulkit_link::{
    client::{IN_USE, start_host, start_host_with},
    pipe::Listener,
    place::Place,
};
use sepulkit_supervisor::{
    client,
    message::{self, Heir, Phase, ToClient, ToSupervisor},
    platform, start,
    state::{self, Outcome, Process, Request, Stage, State, StateFile, Version},
    version::{Manifest, Source, Versions, program},
};
use tokio::{process::Child, runtime::Runtime};
use uuid::Uuid;

const LONGEST: Duration = Duration::from_secs(90);

struct Rig {
    place: Place,
    versions: Versions,
    runtime: Runtime,
    first: Version,
    /// Somebody starts Sepulkit again if nothing of it is left.
    has_user: Cell<bool>,
    _folder: tempfile::TempDir,
}

#[derive(Clone, Debug)]
struct Event {
    process: u32,
    version: String,
    words: String,
}

impl Rig {
    /// Sepulkit with a version called "first", which isn't running yet.
    fn new() -> Self {
        // The same disk as the programs, so that they don't have to be copied.
        let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let place = Place::new(&folder.path().join("k")).unwrap();
        fs::create_dir(place.folder.join("wishes")).unwrap();
        let mut rig = Self {
            versions: Versions::of(&place.folder),
            place,
            runtime: Runtime::new().unwrap(),
            first: Version::named("first"),
            has_user: Cell::new(false),
            _folder: folder,
        };
        rig.first = rig.version("first", "good");
        rig
    }

    fn version(&self, name: &str, flavour: &str) -> Version {
        let version = Version::named(name);
        let folder = self.versions.folder(&version);
        fs::create_dir_all(&folder).unwrap();
        let actor = Path::new(env!("CARGO_BIN_EXE_sepulkit-supervisor-actor"));
        let mut manifest = Manifest {
            name: name.into(),
            ..Manifest::default()
        };
        for program in [
            program::CLI,
            program::DESKTOP,
            program::HOST,
            program::SUPERVISOR,
        ] {
            let path = program::path(&folder, program);
            if !path.exists() {
                fs::hard_link(actor, path).unwrap();
            }
            let name = program::file_name(program);
            manifest.files.insert(name, hash(actor).to_owned());
        }
        fs::write(folder.join("flavour"), flavour).unwrap();
        let text = serde_json::to_vec(&manifest).unwrap();
        fs::write(folder.join("version.json"), text).unwrap();
        version
    }

    fn start(&self) -> Child {
        self.start_with(&[])
    }

    fn start_with(&self, variables: &[(&str, &str)]) -> Child {
        let own = self.versions.folder(&self.first);
        let program = start::supervisor(&self.place, &own, 0);
        let _runtime = self.runtime.enter();
        start_host_with(&program, &self.place, variables).unwrap()
    }

    fn ended(&self, mut child: Child) -> ExitStatus {
        let _runtime = self.runtime.enter();
        let end = tokio::time::timeout(LONGEST, child.wait());
        self.runtime.block_on(end).expect("it ends").unwrap()
    }

    fn ask(&self, question: &ToSupervisor) -> io::Result<ToClient> {
        let patience = Duration::from_secs(10);
        let ask = client::ask(&self.place.pipe, question, patience);
        self.runtime.block_on(ask)
    }

    fn tell(&self, question: &ToSupervisor) {
        until("the supervisor accepts it", || {
            matches!(self.ask(question), Ok(ToClient::Accepted))
        });
    }

    /// The state, the supervisor, and what the host does.
    fn status(&self) -> Option<(State, Process, Option<Phase>)> {
        match self.ask(&ToSupervisor::Status) {
            Ok(ToClient::Status {
                state,
                supervisor,
                host,
                ..
            }) => Some((*state, supervisor, host)),
            _ => None,
        }
    }

    /// While one supervisor hands over to the next, nobody answers for a moment.
    fn state(&self) -> State {
        let mut found = None;
        until("a supervisor answers", || {
            found = self.status().map(|(state, _, _)| state);
            found.is_some()
        });
        found.unwrap()
    }

    /// An agent in the host wants this.
    fn want(&self, to: &Version) -> Uuid {
        self.want_with(to, false)
    }

    fn want_with(&self, to: &Version, at_once: bool) -> Uuid {
        let id = Uuid::new_v4();
        let request = Request {
            id,
            to: to.clone(),
            at_once,
            is_way_back: false,
        };
        let text = serde_json::to_vec(&request).unwrap();
        // The host reads everything in there at any time.
        let new = self.place.folder.join(format!("{id}.new"));
        fs::write(&new, text).unwrap();
        fs::rename(new, self.place.folder.join("wishes").join(id.to_string())).unwrap();
        id
    }

    /// Everything that the hosts have done.
    fn events(&self) -> Vec<Event> {
        let text = fs::read_to_string(self.place.folder.join("events.txt")).unwrap_or_default();
        let lines = text.lines().filter_map(|line| {
            let mut parts = line.splitn(3, ' ');
            Some(Event {
                process: parts.next()?.parse().ok()?,
                version: parts.next()?.to_owned(),
                words: parts.next()?.to_owned(),
            })
        });
        lines.collect()
    }

    fn words(&self, host: Process) -> Vec<String> {
        let events = self.events().into_iter();
        let events = events.filter(|event| event.process == host.number);
        events.map(|event| event.words).collect()
    }

    /// What the last host hears if the one that works now can take over its commands.
    fn orders_with_heir(&self) -> [String; 2] {
        let next = self.state().active.unwrap();
        let mut pipe = self.place.pipe.clone().into_os_string();
        pipe.push("-next");
        let heir = Heir {
            instance: next.instance,
            process: next.process.unwrap(),
            pipe: pipe.into(),
        };
        let heir = serde_json::to_string(&heir).unwrap();
        ["Pause", "End"].map(|order| format!("hears {order} {heir}"))
    }

    /// What the hosts have heard about this request.
    fn outcomes(&self, id: Uuid) -> Vec<Outcome> {
        let events = self.events().into_iter();
        let outcomes = events.filter_map(|event| {
            let text = event.words.strip_prefix("hears about ")?;
            serde_json::from_str::<Outcome>(text).ok()
        });
        let mut all: Vec<Outcome> = Vec::new();
        for outcome in outcomes.filter(|outcome| outcome.id == id) {
            if !all.contains(&outcome) {
                all.push(outcome);
            }
        }
        all
    }

    fn outcome(&self, id: Uuid) -> Outcome {
        until("a host hears how it has ended", || {
            self.start_if_necessary();
            !self.outcomes(id).is_empty()
        });
        self.outcomes(id).remove(0)
    }

    /// Waits until this version counts and works, and nothing else is going on.
    fn settle(&self, version: &Version) -> Process {
        let mut found = None;
        until(&format!("{} works", version.name), || {
            self.start_if_necessary();
            let Some((state, supervisor, host)) = self.status() else {
                return false;
            };
            let active = state.active.as_ref();
            found = active.and_then(|active| active.process);
            state.current.as_ref() == Some(version)
                && state.change.is_none()
                && state.waiting.is_empty()
                && host == Some(Phase::Serving)
                && active.is_some_and(|active| active.version == *version)
                // It has written that itself, and it isn't about to be replaced.
                && state.process == Some(supervisor)
        });
        found.unwrap()
    }

    /// Waits until this version works, but doesn't count yet.
    fn on_probation(&self, version: &Version) -> Process {
        let mut found = None;
        until(&format!("{} is on probation", version.name), || {
            found = self.status().and_then(|(state, ..)| {
                let is_it = state.change?.stage == Stage::Probation;
                let host = state.candidate.filter(|host| host.version == *version);
                host.filter(|_| is_it)?.process
            });
            found.is_some()
        });
        found.unwrap()
    }

    /// Waits until the supervisor of this version is in charge.
    fn supervisor(&self, version: &Version) -> Process {
        let mut found = None;
        until(&format!("the supervisor is from {}", version.name), || {
            let Some((state, supervisor, _)) = self.status() else {
                return false;
            };
            found = Some(supervisor);
            state.supervisor.as_ref() == Some(version) && state.process == found
        });
        found.unwrap()
    }

    fn stop(&self) {
        self.tell(&ToSupervisor::Stop);
        until("everything has ended", || !self.is_running());
    }

    /// The user says it to the host, which passes it on.
    fn leave(&self) {
        fs::write(self.place.folder.join("leave"), "").unwrap();
        until("everything has ended", || !self.is_running());
    }

    fn start_if_necessary(&self) {
        if self.has_user.get() && !self.is_running() {
            drop(self.start());
            sleep(Duration::from_millis(200));
        }
    }

    fn is_running(&self) -> bool {
        self.place.has_service() || !self.place.wait_until_unused(Duration::ZERO).unwrap()
    }

    fn log(&self) -> String {
        let log = self.place.logs().join("supervisor.log");
        fs::read_to_string(log).unwrap_or_default()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!("{}", self.log());
            println!("{:?}", self.ask(&ToSupervisor::Status));
            for event in self.events() {
                println!("{} {} {}", event.process, event.version, event.words);
            }
        }
        // Whatever is still there starts what's missing, so all of it has to go at the same time.
        let start = Instant::now();
        let mut last = start;
        // One that watches another one needs a moment to come back.
        while last.elapsed() < Duration::from_secs(2) && start.elapsed() < Duration::from_secs(20) {
            if self.is_running() {
                last = Instant::now();
            }
            let state = state::read(&self.versions.state()).ok().flatten();
            let state = state.unwrap_or_default();
            let hosts = state.active.iter().chain(&state.candidate);
            let known = hosts.filter_map(|host| host.process).chain(state.process);
            // The state may not have all of them. Their numbers are in the events, but Windows soon
            // gives those to other programs, also to ones that have nothing to do with this.
            let programs = platform::programs_in(&self.place.folder).unwrap_or_default();
            let programs = programs.into_iter().map(|program| program.process);
            known
                .chain(programs)
                .for_each(|process| platform::kill(&process));
            sleep(Duration::from_millis(50));
        }
    }
}

fn hash(file: &Path) -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| {
        // The real way to add a version says what it is.
        let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let versions = Versions::of(folder.path());
        let source = Source {
            path: file.to_owned(),
            name: "actor".into(),
        };
        let version = versions.add(Manifest::default(), &[source]).unwrap();
        versions.manifest(&version).unwrap().files["actor"].clone()
    })
}

#[track_caller]
fn until(what: &str, mut is_true: impl FnMut() -> bool) {
    let start = Instant::now();
    while !is_true() {
        assert!(start.elapsed() < LONGEST, "this never happens: {what}");
        sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_new_version_takes_over_with_its_supervisor() {
    let rig = Rig::new();
    let supervisor = rig.start();
    let old = rig.settle(&rig.first);
    let second = rig.version("second", "good");
    let id = rig.want(&second);
    let outcome = rig.outcome(id);
    assert_eq!(outcome.problem, None);
    assert_eq!((&outcome.from, &outcome.to), (&rig.first, &second));

    let new = rig.settle(&second);
    assert_ne!(old, new);
    let state = rig.state();
    assert_eq!(state.before, std::slice::from_ref(&rig.first));
    // The old host has paused before it had to end.
    let words = rig.words(old);
    assert_eq!(words, ["works", "hears Pause", "hears End", "ends"]);
    // The new one is only trusted after the probation.
    let trusted = "is trusted".to_owned();
    until("the new host is trusted", || {
        rig.words(new).contains(&trusted)
    });
    let outcome = serde_json::to_string(&outcome).unwrap();
    let told = [format!("hears about {outcome}"), trusted];
    let words = rig.words(new);
    assert_eq!(words[..2], ["is new", "works"]);
    assert_eq!(words[2..4], told);
    // The next supervisor doesn't know what the last one has said, so it says it again.
    let is_repeated = |word| told.contains(word);
    assert!(words[4..].iter().all(is_repeated), "{words:?}");

    rig.supervisor(&second);
    assert!(rig.ended(supervisor).success());
    assert_eq!(rig.settle(&second), new, "the host doesn't notice that");
    rig.stop();
}

/// Windows' firewall only lets others connect to a program that it knows by its path.
#[cfg(windows)]
#[test]
fn every_host_starts_from_the_same_path() {
    let rig = Rig::new();
    let _supervisor = rig.start();
    let path = |host: Process| {
        let programs = platform::programs_in(&rig.place.folder).unwrap();
        let mut programs = programs.into_iter();
        programs.find(|it| it.process == host).unwrap().path
    };
    let common = rig.place.folder.join("host/sepulkit-host.exe");
    assert_eq!(path(rig.settle(&rig.first)), common);

    // All versions here have the same programs, except for this one.
    let second = rig.version("second", "good");
    let folder = rig.versions.folder(&second);
    let host = program::path(&folder, program::HOST);
    let mut other = fs::read(&host).unwrap();
    other.extend(b"another one");
    fs::remove_file(&host).unwrap();
    fs::write(&host, other).unwrap();
    let text = fs::read(folder.join("version.json")).unwrap();
    let mut manifest: Manifest = serde_json::from_slice(&text).unwrap();
    manifest.files.remove(&program::file_name(program::HOST));
    fs::write(
        folder.join("version.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();

    assert_eq!(rig.outcome(rig.want(&second)).problem, None);
    assert_eq!(path(rig.settle(&second)), common);
    let size = |path: &Path| fs::metadata(path).unwrap().len();
    assert_eq!(size(&common), size(&host));
}

#[test]
fn a_bad_version_never_gets_far() {
    let bad = [
        "bad cli",
        "no window",
        "dies at once",
        "dies taking over",
        "stuck taking over",
        "fails to take over",
        "dies on probation",
        "stuck on probation",
        "fails on probation",
    ];
    let rig = Rig::new();
    let _supervisor = rig.start();
    rig.settle(&rig.first);
    for flavour in bad {
        let name = flavour.replace(' ', "-");
        let version = rig.version(&name, flavour);
        let host = rig.settle(&rig.first);
        let outcome = rig.outcome(rig.want(&version));
        let problem = outcome.problem.unwrap_or_default();
        let words = match flavour {
            "no window" => "There's no window.",
            "bad cli" => "`sepulkit --version` ended with",
            "stuck taking over" => "It got stuck while opening the sessions.",
            "fails to take over" => "There's no session.",
            "stuck on probation" => "It got stuck.",
            "fails on probation" => "It can't go on.",
            _ => "It crashed with",
        };
        assert!(problem.contains(words), "{flavour}: {problem}");
        let is_same = rig.settle(&rig.first) == host;
        // Whatever fails early never disturbs anybody.
        let is_early = matches!(flavour, "bad cli" | "no window" | "dies at once");
        assert_eq!(is_same, is_early, "{flavour}");
    }
    assert_eq!(rig.state().before, []);
}

/// A server has no screen, for example. Then no version can show a window.
#[test]
fn a_window_only_has_to_work_where_there_can_be_one() {
    let rig = Rig::new();
    rig.version("first", "no window");
    let _supervisor = rig.start();
    rig.settle(&rig.first);
    let version = rig.version("second", "no window");
    assert_eq!(rig.outcome(rig.want(&version)).problem, None);
    rig.settle(&version);
}

#[test]
fn a_program_that_isnt_one_is_no_problem() {
    let rig = Rig::new();
    let _supervisor = rig.start();
    let host = rig.settle(&rig.first);
    let version = rig.version("garbage", "good");
    let folder = rig.versions.folder(&version);
    for (program, words) in [
        (program::HOST, "is damaged"),
        (program::SUPERVISOR, "is damaged"),
    ] {
        let path = program::path(&folder, program);
        fs::remove_file(&path).unwrap();
        fs::write(&path, "This is no program.").unwrap();
        let problem = rig.outcome(rig.want(&version)).problem.unwrap();
        assert!(problem.contains(words), "{problem}");
    }
    // Even if the hashes say that it's meant to be like this.
    let text = fs::read(folder.join("version.json")).unwrap();
    let mut manifest: Manifest = serde_json::from_slice(&text).unwrap();
    manifest.files = BTreeMap::new();
    let text = serde_json::to_vec(&manifest).unwrap();
    fs::write(folder.join("version.json"), text).unwrap();
    let problem = rig.outcome(rig.want(&version)).problem.unwrap();
    assert!(problem.contains("doesn't start"), "{problem}");
    assert_eq!(rig.settle(&rig.first), host);
}

/// For example because a virus scanner wants to look at it first.
#[test]
fn a_program_can_be_in_use_for_a_moment() {
    let rig = Rig::new();
    let _supervisor = rig.start();
    rig.settle(&rig.first);
    let second = rig.version("second", "good");
    let use_it = |program: &str| {
        let path = rig.versions.program(&second, program);
        // All versions here share their files, and the other tests don't have to wait for this.
        fs::remove_file(&path).unwrap();
        fs::copy(env!("CARGO_BIN_EXE_sepulkit-supervisor-actor"), &path).unwrap();
        fs::OpenOptions::new().write(true).open(path).unwrap()
    };
    let [supervisor, host] = [program::SUPERVISOR, program::HOST].map(use_it);
    let id = rig.want(&second);
    for (file, step) in [(supervisor, "Check("), (host, "is_new: true")] {
        until(step, || rig.log().contains(step));
        sleep(Duration::from_secs(2));
        drop(file);
    }
    assert_eq!(rig.outcome(id).problem, None);
    rig.settle(&second);
}

#[test]
fn a_version_without_a_proof_counts_after_a_while() {
    let rig = Rig::new();
    let _supervisor = rig.start();
    rig.settle(&rig.first);
    let version = rig.version("quiet", "never proven");
    let outcome = rig.outcome(rig.want(&version));
    assert_eq!(outcome.problem, None);
    rig.settle(&version);
}

#[test]
fn a_version_that_dies_over_and_over_has_to_go_even_later() {
    let rig = Rig::new();
    let _supervisor = rig.start();
    rig.settle(&rig.first);
    let version = rig.version("weak", "dies later");
    let id = rig.want(&version);
    assert_eq!(rig.outcome(id).problem, None);
    until("somebody hears that it's out", || {
        rig.outcomes(id).len() == 2
    });
    let last = rig.outcomes(id).remove(1);
    assert!(last.was_fine && last.problem.unwrap().contains("3 times"));
    rig.settle(&rig.first);
    rig.supervisor(&rig.first);
}

#[test]
fn whoever_is_killed_comes_back() {
    let rig = Rig::new();
    let _supervisor = rig.start();
    let host = rig.settle(&rig.first);
    platform::kill(&host);
    until("there's another host", || {
        !platform::lives(&host) && rig.settle(&rig.first) != host
    });

    let host = rig.settle(&rig.first);
    let supervisor = rig.supervisor(&rig.first);
    platform::kill(&supervisor);
    until("there's another supervisor", || {
        !platform::lives(&supervisor) && rig.supervisor(&rig.first) != supervisor
    });
    assert_eq!(rig.settle(&rig.first), host, "the host has stayed");
}

/// A host that finds no supervisor starts one. On a busy computer, that can take seconds, and the user may have ended
/// everything by then.
#[test]
fn a_supervisor_that_a_host_has_started_can_be_too_late() {
    let rig = Rig::new();
    let start_by_host = || rig.start_with(&[(message::BY_HOST, "1")]);
    let supervisor = rig.start();
    rig.settle(&rig.first);
    rig.leave();
    rig.ended(supervisor);
    assert_eq!(rig.ended(start_by_host()).code(), Some(IN_USE));
    assert!(!rig.is_running());

    // If nobody has wanted that, it does what it's there for.
    drop(rig.start());
    let host = rig.settle(&rig.first);
    platform::kill(&rig.supervisor(&rig.first));
    platform::kill(&host);
    drop(start_by_host());
    until("there's another host", || rig.settle(&rig.first) != host);

    // And whatever the state says, a host is never alone. This one starts a supervisor itself.
    let host = rig.settle(&rig.first);
    platform::kill(&rig.supervisor(&rig.first));
    let (mut file, state) = StateFile::open(&rig.versions.state()).unwrap();
    let state = State {
        process: None,
        ..state.unwrap()
    };
    file.save(&state).unwrap();
    drop(file);
    assert_eq!(rig.settle(&rig.first), host);
}

/// Only a process that has never run, and only if it's from this host. Everything else may be needed.
#[cfg(windows)]
#[test]
fn what_a_host_could_not_wake_up_ends_with_it() {
    use std::{os::windows::process::CommandExt, process::Command};
    let rig = Rig::new();
    let _supervisor = rig.start();
    let host = rig.settle(&rig.first);
    // This one sleeps, too, but it's from somebody else.
    let mut other = Command::new("ping");
    let mut other = other.creation_flags(0x0800_0004).spawn().unwrap();

    fs::write(rig.place.folder.join("create"), "").unwrap();
    let created = |what: &str| {
        let words = rig.words(host).into_iter();
        let start = format!("creates {what} ");
        let mut found = words.filter_map(|it| Some(it.strip_prefix(&start)?.to_owned()));
        found
            .next()
            .map(|it| serde_json::from_str::<Process>(&it).unwrap())
    };
    until("both are there", || created("awake").is_some());
    let (asleep, awake) = (created("asleep").unwrap(), created("awake").unwrap());
    // As long as the host is there, it could still wake that up.
    sleep(Duration::from_millis(200));
    assert!(platform::lives(&asleep) && platform::lives(&awake));

    platform::kill(&host);
    until("there's another host", || {
        !platform::lives(&host) && rig.settle(&rig.first) != host
    });
    let lives = [asleep, awake].map(|it| platform::lives(&it));
    platform::kill(&awake);
    let is_other_there = other.try_wait().unwrap().is_none();
    other.kill().unwrap();
    other.wait().unwrap();
    platform::kill(&asleep);
    assert_eq!((lives, is_other_there), ([false, true], true));
}

#[test]
fn there_is_only_one_supervisor() {
    let rig = Rig::new();
    let _supervisor = rig.start();
    rig.settle(&rig.first);
    let one = rig.supervisor(&rig.first);
    let more: Vec<_> = (0..5).map(|_| rig.start()).collect();
    for supervisor in more {
        let code = rig.ended(supervisor).code();
        assert_eq!(code, Some(sepulkit_link::client::IN_USE));
    }
    assert_eq!(rig.supervisor(&rig.first), one);
}

#[test]
fn a_stuck_supervisor_has_to_go() {
    let rig = Rig::new();
    let stuck = rig.version("stuck", "stuck supervisor");
    let program = rig.versions.program(&stuck, program::SUPERVISOR);
    let runtime = rig.runtime.enter();
    let child = start_host(&program, &rig.place).unwrap();
    drop(runtime);
    until("it has written who it is", || {
        let state = state::read(&rig.versions.state()).unwrap();
        state.is_some_and(|state| state.process.is_some())
    });
    let first = rig.versions.program(&rig.first, program::SUPERVISOR);
    let runtime = rig.runtime.enter();
    let _supervisor = start_host(&first, &rig.place).unwrap();
    drop(runtime);
    assert!(!rig.ended(child).success());
    rig.settle(&rig.first);
}

#[test]
fn a_new_version_with_a_broken_supervisor_keeps_the_old_one() {
    let rig = Rig::new();
    let _supervisor = rig.start();
    rig.settle(&rig.first);
    let old = rig.supervisor(&rig.first);
    let version = rig.version("second", "bad supervisor");
    assert_eq!(rig.outcome(rig.want(&version)).problem, None);
    rig.settle(&version);
    until("it was tried", || {
        rig.log().contains("the next supervisor doesn't start")
    });
    assert_eq!(rig.supervisor(&rig.first), old);
    // Also if that one dies: the next one is there at once, although the version says otherwise.
    platform::kill(&old);
    until("there's another supervisor", || {
        rig.status()
            .is_some_and(|(_, supervisor, _)| supervisor != old)
    });
    let third = rig.version("third", "good");
    assert_eq!(rig.outcome(rig.want(&third)).problem, None);
    rig.supervisor(&third);
}

/// The next supervisor only shows that it's no good when everything depends on it. It gets another
/// chance now and then, but not all the time.
#[test]
fn a_supervisor_that_dies_in_charge_doesnt_get_far() {
    let rig = Rig::new();
    drop(rig.start());
    rig.settle(&rig.first);
    let second = rig.version("second", "supervisor that dies");
    let id = rig.want(&second);
    assert_eq!(rig.outcome(id).problem, None);
    let starts = |words: &str| rig.log().matches(words).count();
    until("the first one is back", || {
        starts("the other supervisor doesn't work") == 1
    });
    let host = rig.settle(&second);
    rig.supervisor(&rig.first);
    sleep(Duration::from_secs(10));
    // After two seconds, and then after four.
    let count = starts("starting the next supervisor");
    assert!((2..=3).contains(&count), "{count}: {}", rig.log());
    assert_eq!(rig.settle(&second), host, "the host doesn't notice that");
    rig.stop();
}

/// Also if the next supervisor is just about to take over.
#[test]
fn everything_ends_at_any_moment_of_a_succession() {
    let rig = Rig::new();
    for number in 0..20 {
        drop(rig.start());
        let version = rig.version(&format!("v{number}"), "good");
        rig.want(&version);
        rig.settle(&version);
        sleep(Duration::from_millis(number / 2 * 50));
        match number % 2 {
            0 => rig.stop(),
            _ => rig.leave(),
        }
        sleep(Duration::from_secs(1));
        // One that comes too late looks around for a moment, and goes.
        until("nobody stays", || !rig.is_running());
    }
}

#[test]
fn the_user_can_go_back() {
    let rig = Rig::new();
    let _supervisor = rig.start();
    rig.settle(&rig.first);
    let back = |to: Option<&str>| ToSupervisor::Back {
        id: Uuid::new_v4(),
        to: to.map(Into::into),
        at_once: false,
    };
    let refused = rig.ask(&back(None)).unwrap();
    assert!(matches!(refused, ToClient::Refused { .. }), "{refused:?}");

    let second = rig.version("second", "good");
    let third = rig.version("third", "good");
    for version in [&second, &third] {
        assert_eq!(rig.outcome(rig.want(version)).problem, None);
        rig.settle(version);
    }
    rig.tell(&back(None));
    rig.settle(&second);
    // The one that nobody wanted is there to go forward again, by hand or as something new. Then the
    // way back leads to the last one once more.
    for is_new in [false, true] {
        match is_new {
            false => rig.tell(&back(Some("third"))),
            true => assert_eq!(rig.outcome(rig.want(&third)).problem, None),
        }
        rig.settle(&third);
        rig.tell(&back(None));
        rig.settle(&second);
    }
    rig.tell(&back(Some("first")));
    rig.settle(&rig.first);
    rig.supervisor(&rig.first);

    // The window of a new version is broken.
    let blind = rig.version("blind", "never proven");
    let id = rig.want(&blind);
    rig.on_probation(&blind);
    rig.tell(&ToSupervisor::WindowFailed {
        id: Uuid::new_v4(),
        version: blind.clone(),
        problem: "It's all black.".into(),
    });
    assert_eq!(rig.outcome(id).problem.as_deref(), Some("It's all black."));
    rig.settle(&rig.first);
    assert_eq!(rig.outcomes(id).len(), 1, "nobody hears that it was fine");
}

#[test]
fn a_change_waits_until_nothing_runs() {
    let rig = Rig::new();
    let _supervisor = rig.start();
    let host = rig.settle(&rig.first);
    let busy = rig.place.folder.join("busy");
    fs::write(&busy, "").unwrap();
    let version = rig.version("second", "good");
    let id = rig.want(&version);
    until("the old host pauses", || {
        rig.status()
            .is_some_and(|(_, _, host)| host == Some(Phase::Pausing))
    });
    sleep(Duration::from_secs(1));
    assert!(platform::lives(&host) && rig.outcomes(id).is_empty());
    fs::remove_file(&busy).unwrap();
    assert_eq!(rig.outcome(id).problem, None);
    rig.settle(&version);

    // The same again, but somebody is in a hurry.
    fs::write(&busy, "").unwrap();
    let third = rig.version("third", "good");
    let id = rig.want_with(&third, true);
    assert_eq!(rig.outcome(id).problem, None);
    rig.settle(&third);
}

#[test]
fn a_change_doesnt_wait_for_commands_that_can_go_on() {
    let rig = Rig::new();
    let _supervisor = rig.start();
    let old = rig.settle(&rig.first);
    fs::write(rig.place.folder.join("busy"), "").unwrap();
    let version = rig.version("second", "takes commands");
    assert_eq!(rig.outcome(rig.want(&version)).problem, None);
    rig.settle(&version);

    let [pause, end] = rig.orders_with_heir();
    assert_eq!(rig.words(old), ["works", &pause, &end, "ends"]);
}

/// Commands run in it by then, so it doesn't just end.
#[test]
fn a_version_on_probation_can_hand_over_as_well() {
    let rig = Rig::new();
    rig.version("first", "takes commands");
    let _supervisor = rig.start();
    rig.settle(&rig.first);
    let version = rig.version("second", "never proven");
    rig.want(&version);
    let new = rig.on_probation(&version);
    fs::write(rig.place.folder.join("busy"), "").unwrap();
    rig.tell(&ToSupervisor::Back {
        id: Uuid::new_v4(),
        to: None,
        at_once: false,
    });
    rig.settle(&rig.first);
    let [pause, end] = rig.orders_with_heir();
    let words = rig.words(new);
    assert_eq!(words[words.len() - 3..], [pause, end, "ends".into()]);
}

/// Its agent can't talk to the model, for example. That says nothing about the commands next to it.
#[test]
fn a_host_that_has_failed_can_hand_over_as_well() {
    let rig = Rig::new();
    rig.version("first", "takes commands");
    let _supervisor = rig.start();
    rig.settle(&rig.first);
    for is_alone in [false, true] {
        let supervisor = rig.supervisor(&rig.first);
        let version = rig.version(&format!("bad-{is_alone}"), "fails on probation");
        let id = rig.want(&version);
        let works = |event: &Event| event.version == version.name && event.words == "works";
        until("the new host works", || rig.events().iter().any(works));
        if is_alone {
            // Before it fails. Nobody but this host could start the next one.
            platform::kill(&supervisor);
        }
        let outcome = rig.outcome(id);
        assert_eq!(outcome.problem.as_deref(), Some("It can't go on."));
        rig.settle(&rig.first);
        let [_, end] = rig.orders_with_heir();
        let number = rig.events().into_iter().find(works).unwrap().process;
        let words = rig.words(Process { number, started: 0 });
        assert_eq!(words[words.len() - 2..], [end, "ends".into()], "{words:?}");
    }
}

#[test]
fn everything_ends_when_the_user_wants_that() {
    let rig = Rig::new();
    let supervisor = rig.start();
    rig.settle(&rig.first);
    rig.leave();
    assert!(rig.ended(supervisor).success());

    // In the middle of a change, too. The next time, it goes on.
    let _supervisor = rig.start();
    rig.settle(&rig.first);
    fs::write(rig.place.folder.join("busy"), "").unwrap();
    let version = rig.version("second", "good");
    let id = rig.want(&version);
    until("the change has begun", || {
        rig.status()
            .is_some_and(|(_, _, host)| host == Some(Phase::Pausing))
    });
    rig.stop();
    fs::remove_file(rig.place.folder.join("busy")).unwrap();
    let _supervisor = rig.start();
    assert_eq!(rig.outcome(id).problem, None);
    rig.settle(&version);
}

#[cfg(unix)]
#[test]
fn a_service_takes_over_from_whoever_is_there() {
    let rig = Rig::new();
    let supervisor = rig.start();
    let host = rig.settle(&rig.first);
    let old = rig.supervisor(&rig.first);
    let program = rig.versions.program(&rig.first, program::SUPERVISOR);
    let mut service = tokio::process::Command::new(program);
    service
        .arg("--service")
        .env("SEPULKIT_FOLDER", &rig.place.folder)
        .env("SEPULKIT_PIPE", &rig.place.pipe)
        .stderr(std::process::Stdio::null());
    let runtime = rig.runtime.enter();
    let service = service.spawn().unwrap();
    drop(runtime);
    assert!(rig.ended(supervisor).success());
    let new = rig.supervisor(&rig.first);
    assert_ne!(new, old);
    assert_eq!(Some(new.number), service.id());
    assert_eq!(rig.settle(&rig.first), host);
    rig.stop();
    assert!(rig.ended(service).success());
}

#[test]
fn a_build_that_runs_where_it_was_built_can_be_kept() {
    let rig = Rig::new();
    let build = PathBuf::from(rig.place.folder.parent().unwrap()).join("build");
    fs::rename(rig.versions.folder(&rig.first), &build).unwrap();
    fs::remove_file(build.join("version.json")).unwrap();
    let program = start::supervisor(&rig.place, &build, 0);
    let runtime = rig.runtime.enter();
    let _supervisor = start_host(&program, &rig.place).unwrap();
    drop(runtime);
    let version = rig.versions.at(&sepulkit_link::place::without_prefix(
        fs::canonicalize(&build).unwrap(),
    ));
    assert_eq!(version.folder.as_deref(), Some(Path::new(&version.name)));
    let host = rig.settle(&version);

    let copy = rig.version("copy", "good");
    let copy_too = copy.clone();
    rig.tell(&ToSupervisor::Kept {
        version,
        copy: copy_too,
    });
    assert_eq!(rig.settle(&copy), host);
    let second = rig.version("second", "good");
    assert_eq!(rig.outcome(rig.want(&second)).problem, None);
    rig.settle(&second);
    assert_eq!(rig.state().before, [copy]);
}

/// Somebody removes Sepulkit while another program still wants a host, such as an installer in another window.
#[test]
fn nobody_brings_back_what_is_just_being_removed() {
    let rig = Rig::new();
    let _first = rig.start();
    rig.settle(&rig.first);
    rig.stop();
    let release = PathBuf::from(rig.place.folder.parent().unwrap()).join("release");
    // Windows needs a moment until the files of a program are closed and its locks are free.
    until("its programs are closed", || {
        fs::rename(rig.versions.folder(&rig.first), &release).is_ok()
    });
    let mut removing = None;
    until("nobody else has the locks", || {
        removing = rig.place.occupy().unwrap();
        removing.is_some()
    });

    let runtime = rig.runtime.enter();
    let door = message::pipe(&rig.place.pipe);
    let mut door = rig.runtime.block_on(Listener::bind(&door)).unwrap();
    let late = program::path(&release, program::SUPERVISOR);
    let late = start_host(&late, &rig.place).unwrap();
    // It has to wait, so it asks who's there.
    drop(rig.runtime.block_on(door.accept()).unwrap());
    drop((door, runtime));
    fs::remove_dir_all(rig.versions.state().parent().unwrap()).unwrap();
    drop(removing);
    assert!(!rig.ended(late).success());
    until("nobody is there", || !rig.is_running());
}

#[test]
fn a_damaged_state_is_no_disaster() {
    let rig = Rig::new();
    let _supervisor = rig.start();
    rig.settle(&rig.first);
    let second = rig.version("second", "good");
    assert_eq!(rig.outcome(rig.want(&second)).problem, None);
    let host = rig.settle(&second);
    let supervisor = rig.supervisor(&second);
    // Everything that Sepulkit knows is gone, and then the supervisor is killed.
    let path = rig.versions.state();
    fs::write(&path, vec![b'x'; 128 * 1024]).unwrap();
    platform::kill(&supervisor);
    until("there's another supervisor", || {
        rig.status()
            .is_some_and(|(_, process, _)| process != supervisor)
    });
    // The host that works says what counts.
    assert_eq!(rig.settle(&second), host);
    let (_, state) = StateFile::open(&path).unwrap();
    assert_eq!(state.unwrap().before, std::slice::from_ref(&rig.first));
}

#[test]
fn nothing_stops_sepulkit_for_long() {
    let rounds = env::var("SEPULKIT_ROUNDS").map_or(3, |rounds| rounds.parse().unwrap());
    let rig = Rig::new();
    let _supervisor = rig.start();
    rig.settle(&rig.first);
    let mut random = Uuid::new_v4().as_u128();
    let mut below = |end: u128| {
        random = random.wrapping_mul(0x2360_ed05_1fc6_5da4_4385_df64_9fcc_f645) + 1;
        (random >> 64) % end
    };
    let flavours = [
        "good",
        "good",
        "good",
        "hates to end",
        "no window",
        "dies at once",
        "dies taking over",
        "dies on probation",
        "fails on probation",
        "never proven",
    ];
    let mut kills = 0;
    let mut good = vec![rig.first.clone()];
    rig.has_user.set(true);
    for round in 0..rounds {
        let flavour = flavours[below(flavours.len() as u128) as usize];
        let version = rig.version(&format!("round-{round}"), flavour);
        let id = rig.want(&version);
        let is_wild = below(4) > 0;
        println!("{} round {round}: {flavour}, {is_wild}", state::now());
        let start = Instant::now();
        let length = Duration::from_millis(below(6000) as u64);
        while is_wild && start.elapsed() < length {
            sleep(Duration::from_millis(below(700) as u64));
            let Ok(Some(state)) = state::read(&rig.versions.state()) else {
                continue;
            };
            let hosts = [state.active, state.candidate];
            let [active, candidate] = hosts.map(|host| host.and_then(|host| host.process));
            let victims: &[Option<Process>] = match below(5) {
                0 | 1 => &[state.process],
                2 => &[active],
                3 => &[candidate],
                // As if the power fails.
                _ => &[state.process, active, candidate],
            };
            for victim in victims.iter().flatten() {
                println!("{} kills {}", state::now(), victim.number);
                platform::kill(victim);
                kills += 1;
            }
            rig.start_if_necessary();
        }
        let outcome = rig.outcome(id);
        let is_fine = outcome.problem.is_none();
        println!("round {round}: {flavour}, {:?}", outcome.problem);
        if !is_wild {
            assert_eq!(
                is_fine,
                matches!(flavour, "good" | "hates to end" | "never proven")
            );
        }
        if is_fine {
            let is_good = !flavour.starts_with("dies") && flavour != "no window";
            assert!(is_good, "{flavour} counts now");
            good.push(version);
        }
        // If one was killed too often, the version before is back.
        let mut current = None;
        until("everything is quiet", || {
            rig.start_if_necessary();
            let state = rig.status().map(|(state, _, _)| state);
            let state = state.filter(|state| state.current == state.supervisor);
            current = state.and_then(|state| state.current);
            current.is_some()
        });
        let current = current.unwrap();
        assert!(good.contains(&current), "{} counts now", current.name);
        rig.settle(&current);
        let outcomes = rig.outcomes(id).into_iter();
        let ends = outcomes.filter(|outcome| !outcome.was_fine);
        assert!(ends.count() <= 1, "it ended more than once");
    }
    println!("{rounds} rounds with {kills} kills");
    rig.has_user.set(false);
    rig.stop();
}
