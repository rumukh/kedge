//! A host of its own for each test, in a temporary folder, and clients that follow it.

use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    fs,
    future::Future,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Output, Stdio},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use ahp_types::{
    actions::{
        ChatPendingMessageSetAction, ChatToolCallConfirmedAction, ChatTurnCancelledAction,
        ChatTurnStartedAction, StateAction,
    },
    commands::ListSessionsResult,
    common::Uri,
    errors::ahp_error_codes::SESSION_ALREADY_EXISTS,
    state::{
        ChatState, Message, PendingMessageKind, ResponsePart, SessionState, SessionSummary,
        ToolCallState, Turn, TurnState,
    },
};
use sepulkit_host::Programs;
use sepulkit_link::{
    AGENT_MARK, SESSION_MARK, ZONE_MARK,
    client::{Client, Event, Failure, Options, Patience, Target},
    extension::{self, Dispatched, NoteExtra, SessionExtra},
    mirror::Mirror,
    pipe,
    place::{DATA, PROGRAMS, Place},
};
#[cfg(windows)]
use sepulkit_supervisor::platform::registry::OTHER_LISTS;
use sepulkit_supervisor::{
    platform::{self, Leftovers},
    state::{Process, State, Version},
    version::{Manifest, Versions, program},
};
use sepulkit_tests::{
    BLOCKS, CLIENT_LOGS, CLOCK, COPILOT, Flavour, PROOF,
    hosts::{self, Hosts},
    ledger,
    script::{
        ASKED_GITHUB, CACHE_PRICES, COUNTS, CRASH, FEWER, LATE, OTHER_FAILS, Request, SHORT_CACHE,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::{
    io::{AsyncWriteExt, ReadHalf, WriteHalf, split},
    sync::{Notify, mpsc::UnboundedReceiver, watch},
    time::timeout,
};
use uuid::Uuid;

#[cfg(windows)]
use crate::lists::{Lists, check_the_real_ones};
use crate::programs;

pub const APP: &str = env!("CARGO_BIN_EXE_sepulkit-test-desktop");
pub const CLI: &str = env!("CARGO_BIN_EXE_sepulkit-test-cli");
pub const HOST: &str = env!("CARGO_BIN_EXE_sepulkit-test-host");
pub const LAUNCHER: &str = env!("CARGO_BIN_EXE_sepulkit-test-launcher");
pub const PROBE: &str = env!("CARGO_BIN_EXE_sepulkit-test-probe");
pub const SUPERVISOR: &str = env!("CARGO_BIN_EXE_sepulkit-test-supervisor");

/// Nothing in these tests takes this long, unless something is broken or the computer is busy.
pub const PATIENCE: Duration = Duration::from_secs(180);

/// The stand-in for the server of a compiler, see [`Rig::start_build_server`].
const BUILD_SERVER: &str = if cfg!(windows) {
    "VBCSCompiler.exe"
} else {
    "VBCSCompiler"
};

/// What the tests and their own programs put into Sepulkit's folder.
const OF_TESTS: [&str; 17] = [
    ASKED_GITHUB,
    BLOCKS,
    BUILD_SERVER,
    CACHE_PRICES,
    CLOCK,
    COUNTS,
    CRASH,
    FEWER,
    LATE,
    OTHER_FAILS,
    SHORT_CACHE,
    hosts::NUMBERS,
    "alive",
    "crash",
    "ledger.txt",
    "requests.jsonl",
    "searching",
];

pub struct Rig {
    pub place: Place,
    /// Hosts have a supervisor, and there are several versions of everything.
    is_supervised: bool,
    /// The host of versions.
    pub host_program: &'static str,
    /// The desktop app for versions, if they have one.
    pub desktop: Option<&'static str>,
    /// The folder of GitHub Copilot's own programs, if there are any.
    copilot: Option<PathBuf>,
    /// For hosts that can build and run extensions.
    pub programs: Option<Programs>,
    host: Mutex<Option<Child>>,
    /// Those that clients have started.
    started: Mutex<Hosts>,
    /// What hosts leave behind whose supervisor was killed.
    orphaned: Mutex<Vec<Leftovers>>,
    client_logs: PathBuf,
    /// Which programs start with Windows, and which are installed.
    #[cfg(windows)]
    pub lists: Lists,
    /// Goes last.
    folder: TempDir,
}

impl Rig {
    /// Without a host yet.
    pub fn new() -> Self {
        // A host waits for the disk at each step, so this shouldn't be a slow one.
        let folder = env::var_os("SEPULKIT_TEST_FOLDER");
        let folder = folder.unwrap_or_else(|| env!("CARGO_TARGET_TMPDIR").into());
        // On Windows, `CARGO_TARGET_DIR` may have slashes, and tests compare paths with those of Sepulkit.
        let folder: PathBuf = Path::new(&folder).components().collect();
        let folder = tempfile::tempdir_in(folder).unwrap();
        // A repository of its own, or the one of Sepulkit would count.
        fs::create_dir_all(folder.path().join("project/.git")).unwrap();
        let client_logs = folder.path().join("clients");
        fs::create_dir(&client_logs).unwrap();
        Self {
            place: Place::new(&folder.path().join("data")).unwrap(),
            is_supervised: false,
            host_program: HOST,
            desktop: None,
            copilot: None,
            programs: None,
            host: Mutex::new(None),
            started: Mutex::default(),
            orphaned: Mutex::default(),
            client_logs,
            #[cfg(windows)]
            lists: Lists::of_a_test(),
            folder,
        }
    }

    /// With a supervisor for hosts, and a version called "first". `sepulkit` starts both when it needs
    /// them.
    pub fn supervised() -> Self {
        Self::supervised_with(None)
    }

    pub fn supervised_with(desktop: Option<&'static str>) -> Self {
        let mut rig = Self::without_versions();
        rig.desktop = desktop;
        rig.add_version("first", Flavour::Good);
        rig
    }

    /// With a supervisor, but without any version yet.
    pub fn without_versions() -> Self {
        let mut rig = Self::new();
        rig.is_supervised = true;
        rig
    }

    pub fn versions(&self) -> Versions {
        Versions::of(&self.place.folder)
    }

    /// Adds another version of the same programs.
    pub fn add_version(&self, name: &str, flavour: Flavour) -> Version {
        let version = Version::named(name);
        let folder = self.versions().folder(&version);
        fs::create_dir_all(&folder).unwrap();
        let mut manifest = Manifest {
            name: name.into(),
            about: Some(format!("What's new in {name}")),
            ..Manifest::default()
        };
        let desktop = self.desktop.map(|desktop| (program::DESKTOP, desktop));
        let programs = [
            (program::CLI, CLI),
            (program::HOST, self.host_program),
            (program::SUPERVISOR, SUPERVISOR),
        ];
        for (program, from) in programs.into_iter().chain(desktop) {
            let to = program::path(&folder, program);
            // They're large, and usually on the same disk.
            fs::hard_link(from, &to)
                .or_else(|_| fs::copy(from, &to).map(drop))
                .unwrap();
            manifest
                .files
                .insert(program::file_name(program), hash_of(from));
        }
        // For hosts that don't get the variables of this test, such as in a service.
        let probe = program::path(&folder, "sepulkit-test-probe");
        fs::hard_link(PROBE, &probe)
            .or_else(|_| fs::copy(PROBE, &probe).map(drop))
            .unwrap();
        flavour.write(&folder).unwrap();
        let text = serde_json::to_vec(&manifest).unwrap();
        fs::write(folder.join("version.json"), text).unwrap();
        version
    }

    /// What the supervisor has written down.
    pub fn state(&self) -> State {
        let state = sepulkit_supervisor::state::read(&self.versions().state()).unwrap();
        state.unwrap_or_default()
    }

    /// On a computer with GitHub Copilot, which has its folder here. The user wants a copy of all its
    /// sessions. Without a host yet.
    pub fn with_copilot(home: &Path) -> Self {
        let mut rig = Self::new();
        rig.copilot = Some(home.to_owned());
        rig.set(&json!({ "import_in_background": true }));
        rig
    }

    /// The same for somebody who has never used Sepulkit. There's an answer to everything that they may
    /// want to know first.
    pub fn of_new_user(home: &Path) -> Self {
        let mut rig = Self::new();
        rig.copilot = Some(home.to_owned());
        fs::create_dir_all(&rig.place.folder).unwrap();
        fs::write(rig.place.folder.join(CACHE_PRICES), "").unwrap();
        rig
    }

    /// With everything that extensions need. Without a host yet.
    pub fn with_extensions() -> Self {
        Self::new().and_extensions()
    }

    pub fn and_extensions(mut self) -> Self {
        self.programs = Some(programs::programs());
        self
    }

    /// Like the computer of a user: with a supervisor, GitHub Copilot, and everything that extensions
    /// need. Without a host yet.
    #[allow(dead_code, reason = "only the endurance test needs it")]
    pub fn with_everything(home: &Path) -> Self {
        let mut rig = Self::supervised().and_extensions();
        rig.copilot = Some(home.to_owned());
        rig
    }

    /// Writes a file into the folder of the project.
    pub fn file(&self, name: &str, text: &str) {
        fs::write(self.project().join(name), text).unwrap();
    }

    /// What the user has written into `settings.json`. Counts for hosts that start after this.
    pub fn set(&self, settings: &Value) {
        fs::create_dir_all(&self.place.folder).unwrap();
        fs::write(
            self.place.folder.join("settings.json"),
            settings.to_string(),
        )
        .unwrap();
    }

    pub fn with_host() -> Self {
        let rig = Self::new();
        rig.start_host();
        rig
    }

    fn host(&self) -> MutexGuard<'_, Option<Child>> {
        self.host.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn environment(&self) -> Vec<(&str, &OsStr)> {
        let mut variables = vec![
            ("SEPULKIT_FOLDER", self.place.folder.as_os_str()),
            ("SEPULKIT_PIPE", self.place.pipe.as_os_str()),
            ("SEPULKIT_TEST_PROBE", PROBE.as_ref()),
            ("SEPULKIT_LOG", "debug".as_ref()),
            (CLIENT_LOGS, self.client_logs.as_os_str()),
        ];
        #[cfg(windows)]
        variables.push((OTHER_LISTS, self.lists.path().as_ref()));
        if !self.is_supervised {
            variables.push(("SEPULKIT_HOST", HOST.as_ref()));
        }
        if self.desktop.is_some() {
            // On a busy computer, a window can take this long to say whether it works.
            variables.push((PROOF, "300000".as_ref()));
        }
        let copilot = self.copilot.iter();
        variables.extend(copilot.map(|home| (COPILOT, home.as_os_str())));
        if let Some(programs) = &self.programs {
            variables.push(("SEPULKIT_ENGINE", programs.engine.as_os_str()));
            variables.push(("SEPULKIT_BUILDER", programs.builder.as_os_str()));
            let app = programs.app.iter();
            variables.extend(app.map(|app| ("SEPULKIT_APP", app.as_os_str())));
        }
        variables
    }

    pub fn command_for(&self, program: impl AsRef<OsStr>) -> Command {
        let mut command = Command::new(program);
        command.envs(self.environment()).stdin(Stdio::null());
        // An agent of Sepulkit may run these tests.
        for mark in [AGENT_MARK, SESSION_MARK, ZONE_MARK] {
            command.env_remove(mark);
        }
        // These programs belong to the test, and Cargo doesn't start them.
        command.env_remove("CARGO_MANIFEST_DIR");
        hide_window(&mut command);
        command
    }

    /// `sepulkit` with these arguments, in the folder of the project. If it needs a host, it starts
    /// one by itself.
    pub fn sepulkit(&self, arguments: &[&str]) -> Command {
        let mut command = match self.is_supervised {
            true => {
                let version = self.state().current;
                let version = version.unwrap_or_else(|| Version::named("first"));
                self.command_for(self.versions().program(&version, program::CLI))
            }
            false => self.command_for(CLI),
        };
        command.args(arguments).current_dir(self.project());
        command
    }

    /// The program that systemd starts.
    #[cfg(unix)]
    pub fn service(&self) -> Command {
        let version = self.state().current;
        let version = version.unwrap_or_else(|| Version::named("first"));
        let program = self.versions().program(&version, program::SUPERVISOR);
        let mut command = self.command_for(program);
        command.arg("--service");
        command
    }

    /// Kills all hosts that clients have started. Returns how many there were.
    pub fn kill_started_hosts(&self) -> usize {
        let mut hosts = self.started.lock().unwrap_or_else(PoisonError::into_inner);
        let program = match self.is_supervised {
            true => program::file_name(program::HOST).into(),
            false => PathBuf::from(HOST),
        };
        hosts.kill_all(&self.place.folder, &program)
    }

    /// Kills the supervisor. Returns whether there was one.
    ///
    /// It can't tidy up after its hosts any more then. If one of them is just about to end, for example because the
    /// next version has taken over, nobody else knows for sure what it leaves behind. So this remembers it.
    pub fn kill_supervisor(&self) -> bool {
        let process = self.state().process;
        let Some(process) = process.filter(platform::lives) else {
            return false;
        };
        let hosts = hosts::read(&self.place.folder).into_iter();
        let hosts = hosts.map(|(number, started)| Process { number, started });
        let left = hosts.map(|host| Leftovers::of(&host));
        self.orphaned().extend(left);
        platform::kill(&process);
        true
    }

    fn orphaned(&self) -> MutexGuard<'_, Vec<Leftovers>> {
        self.orphaned.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a host or a supervisor is there.
    pub fn is_running(&self) -> bool {
        self.place.has_service() || !self.place.wait_until_unused(Duration::ZERO).unwrap()
    }

    /// Ends the supervisor and its hosts. If something is wrong, whoever is still there starts what's
    /// missing, so all of it has to go at the same time.
    fn end_supervised(&self) {
        let place = self.place.clone();
        // Tests have a runtime of their own, and nobody may wait in there.
        let ask = thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let stop = sepulkit_supervisor::message::ToSupervisor::Stop;
            let patience = Duration::from_secs(5);
            runtime.block_on(sepulkit_supervisor::client::ask(
                &place.pipe,
                &stop,
                patience,
            ))
        });
        let start = Instant::now();
        if ask.join().unwrap().is_ok() {
            while self.is_running() && start.elapsed() < Duration::from_secs(20) {
                thread::sleep(Duration::from_millis(10));
            }
        }
        let mut last = Instant::now();
        while self.is_running() || last.elapsed() < Duration::from_millis(500) {
            if self.is_running() {
                last = Instant::now();
            }
            let state = self.state();
            let hosts = state.active.iter().chain(&state.candidate);
            let processes = hosts.filter_map(|host| host.process).chain(state.process);
            let kill = |process| {
                let left = Leftovers::of(&process);
                platform::kill(&process);
                (process, left)
            };
            for (process, left) in processes.map(kill).collect::<Vec<_>>() {
                platform::wait(&process, Duration::from_secs(20));
                left.end();
            }
            self.kill_started_hosts();
            if start.elapsed() > Duration::from_secs(40) {
                println!(
                    "something is still running in {}",
                    self.place.folder.display()
                );
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Like the first program of the day: with a supervisor if there should be one, which then starts
    /// the host.
    #[allow(dead_code, reason = "the tests of the window don't need it")]
    pub fn start_with(&self, variables: &[(&str, &str)]) {
        if !self.is_supervised {
            return self.start_host_with(variables);
        }
        let mut list = self.sepulkit(&["list"]);
        let output = list.envs(variables.iter().copied()).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    /// Starts a host that nobody looks after.
    pub fn start_host(&self) {
        self.start_host_with(&[]);
    }

    /// Waits until it's ready. Otherwise, a client could be faster and start another one, without these variables. That
    /// one would be at work then, and the test would have the wrong one.
    pub fn start_host_with(&self, variables: &[(&str, &str)]) {
        let process = format!(" process={} ", self.begin_host(variables));
        let is_ready = || {
            let log = self.log();
            let mut lines = log.lines();
            lines.any(|line| line.contains("the host is ready") && line.contains(&process))
        };
        let has_ended = || {
            let mut host = self.host();
            host.as_mut()
                .is_none_or(|host| host.try_wait().unwrap().is_some())
        };
        wait_until("the host", || is_ready() || has_ended());
    }

    /// Doesn't wait, for tests that also want to kill it while it starts. Returns the number of its process.
    pub fn begin_host(&self, variables: &[(&str, &str)]) -> u32 {
        let mut command = self.command_for(HOST);
        command.envs(variables.iter().copied());
        command.stdout(Stdio::null()).stderr(Stdio::inherit());
        let host = command.spawn().unwrap();
        let process = host.id();
        let before = self.host().replace(host);
        assert!(before.is_none(), "there's already a host");
        process
    }

    /// The same on another computer, which is a network namespace.
    #[cfg(target_os = "linux")]
    pub fn start_host_in(&self, namespace: &str) {
        let mut command = self.command_for("ip");
        // `ip` becomes the host, so it's still the same process.
        command.args(["netns", "exec", namespace, HOST]);
        command.stdout(Stdio::null()).stderr(Stdio::inherit());
        let before = self.host().replace(command.spawn().unwrap());
        assert!(before.is_none(), "there's already a host");
    }

    /// Ends it without a warning, like a crash or a power failure. All commands from its shell end with it, but somebody has
    /// to notice first, so this waits for that.
    pub fn kill_host(&self) {
        let mut host = self.host().take().expect("a host");
        // After the last kill, a client may have been faster than this one and started another one. Nobody can look for
        // it afterwards, because then a client may have started the next one.
        let mut started = self.started.lock().unwrap_or_else(PoisonError::into_inner);
        let mut others = started.take(&self.place.folder);
        others.retain(|(number, _)| *number != host.id());
        host.kill().unwrap();
        host.wait().unwrap();
        hosts::tidy_up_after(&host);
        for (number, start) in others {
            hosts::kill(number, Some(start), HOST.as_ref());
        }
        drop(started);
        let ledger = self.ledger_file();
        wait_until("the end of its commands", || !ledger::is_any_alive(&ledger));
    }

    /// Whether its host still runs.
    #[allow(dead_code, reason = "only the desktop app needs it")]
    pub fn has_host(&self) -> bool {
        let mut host = self.host();
        host.take_if(|host| host.try_wait().unwrap().is_some());
        host.is_some()
    }

    /// The number of its process.
    pub fn host_id(&self) -> u32 {
        if let Some(host) = &*self.host() {
            return host.id();
        }
        let host = self.state().active.and_then(|host| host.process);
        host.expect("a host").number
    }

    /// The same for its supervisor.
    #[allow(dead_code, reason = "only the endurance test needs it")]
    pub fn supervisor_id(&self) -> u32 {
        self.state().process.expect("a supervisor").number
    }

    /// Waits until the host has ended by itself. Returns its exit code.
    pub fn wait_for_end(&self) -> Option<i32> {
        let mut host = self.host();
        let ended = host.as_mut().expect("a host");
        let status = end_of(ended);
        hosts::tidy_up_after(ended);
        *host = None;
        status.code()
    }

    /// The folder in which the agents work.
    pub fn project(&self) -> PathBuf {
        self.folder.path().join("project")
    }

    /// For users, `sepulkit` is next to the host, so agents find it. Cargo doesn't put it there. With this `PATH`, they
    /// find it in a test, too.
    pub fn path_with_sepulkit(&self) -> OsString {
        let folder = self.folder.path().join("bin");
        fs::create_dir(&folder).unwrap();
        let program = format!("sepulkit{}", env::consts::EXE_SUFFIX);
        fs::copy(CLI, folder.join(program)).unwrap();
        let path = env::var_os("PATH").unwrap_or_default();
        let folders = [folder].into_iter().chain(env::split_paths(&path));
        env::join_paths(folders).unwrap()
    }

    /// Where the programs of a test leave files for each other. Sepulkit's own folder is next to them.
    pub fn marks(&self) -> &Path {
        self.folder.path()
    }

    /// Makes that folder a repository of Git, with a commit of everything in there.
    pub fn commit_project(&self) {
        let steps = [
            &["init", "--quiet"][..],
            &["add", "."],
            &["commit", "--quiet", "--message", "Start"],
        ];
        for step in steps {
            let mut git = Command::new("git");
            git.args(["-c", "user.name=Test", "-c", "user.email=test@example.com"]);
            git.args(["-c", "commit.gpgsign=false"]).args(step);
            let end = git.current_dir(self.project()).status();
            assert!(end.unwrap().success(), "{step:?}");
        }
    }

    pub fn options(&self) -> Options {
        options(Target::Here {
            place: self.place.clone(),
            host: None,
        })
    }

    pub async fn client(&self) -> Follower {
        Follower::connect(self.options()).await
    }

    /// What commands have really done.
    pub fn ledger(&self) -> BTreeMap<String, (u32, u32)> {
        ledger::read(&self.ledger_file())
    }

    fn ledger_file(&self) -> PathBuf {
        self.place.folder.join("ledger.txt")
    }

    /// Waits until this command runs.
    pub async fn command(&self, id: &str) {
        eventually(id, || async {
            self.ledger().contains_key(id).then_some(())
        })
        .await;
    }

    /// This command won't end before [`Rig::release`].
    pub fn hold(&self, id: &str) {
        fs::write(self.place.folder.join(format!("{id}.hold")), "").unwrap();
    }

    /// The same, but until [`Rig::hold`], it also keeps writing something.
    pub fn hold_aloud(&self, id: &str) {
        let hold = self.place.folder.join(format!("{id}.hold"));
        fs::write(hold, format!("{id} is at work\n")).unwrap();
    }

    pub fn release(&self, id: &str) {
        fs::remove_file(self.place.folder.join(format!("{id}.hold"))).unwrap();
    }

    /// A command that starts something that looks like the server of a compiler, and returns once it's there. It does
    /// nothing until somebody ends it.
    pub fn start_build_server(&self, id: &str) -> String {
        const TIME: u32 = 600_000;
        let server = self.place.folder.join(BUILD_SERVER);
        if !server.exists() {
            #[cfg(windows)]
            fs::copy(PROBE, &server).unwrap();
            // If this process wrote it, one that another test starts right now would have it open, too, and then
            // nobody could run it.
            #[cfg(unix)]
            assert!(
                Command::new("cp")
                    .args([PROBE.as_ref(), &*server])
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let (server, ledger) = (server.display(), self.place.folder.join("ledger.txt"));
        let (ledger, argument) = (ledger.display(), "-pipename:x");
        match cfg!(windows) {
            true => format!(
                "Start-Process -WindowStyle Hidden '{server}' -ArgumentList '{id}', {TIME}, 0, '\"{ledger}\"', \
                 '{argument}'"
            ),
            // At first, it's only a copy of the shell, and that would end with the command. Real tools also wait until
            // their server answers.
            false => format!(
                "('{server}' {id} {TIME} 0 '{ledger}' {argument} > /dev/null 2>&1 &)\n\
                 until grep -qs '^{id} Started' '{ledger}'; do sleep 0.01; done"
            ),
        }
    }

    /// What the model was asked.
    pub fn requests(&self) -> Vec<Request> {
        let log = fs::read(self.place.folder.join("requests.jsonl")).unwrap_or_default();
        // The host may be in the middle of the last one.
        let lines = log.split_inclusive(|byte| *byte == b'\n');
        let whole = lines.filter(|line| line.ends_with(b"\n"));
        whole
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect()
    }

    /// The file in which this session is saved.
    pub fn file_of(&self, talk: &Talk) -> PathBuf {
        self.place
            .folder
            .join(format!("sessions/{}.db", talk.name()))
    }

    /// Nobody can read this session any more. Only works as long as there's no host.
    pub fn damage(&self, talk: &Talk) {
        let file = self.file_of(talk);
        for suffix in ["-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{suffix}", file.display()));
        }
        fs::write(&file, "This isn't a database at all. ".repeat(500)).unwrap();
    }

    /// Nobody can save this session until the result is dropped.
    pub fn lock_file_of(&self, talk: &Talk) -> rusqlite::Connection {
        let file = self.file_of(talk);
        assert!(file.exists());
        let file = rusqlite::Connection::open(file).unwrap();
        file.busy_timeout(PATIENCE).unwrap();
        file.execute_batch("BEGIN EXCLUSIVE").unwrap();
        file
    }

    /// Nobody can even read this session until the result is dropped. If its file was somewhere else for that
    /// time, it would look deleted for a moment.
    pub fn block_file_of(&self, talk: &Talk) -> rusqlite::Connection {
        let file = self.file_of(talk);
        assert!(file.exists());
        let file = rusqlite::Connection::open(file).unwrap();
        file.busy_timeout(PATIENCE).unwrap();
        file.pragma_update(None, "locking_mode", "EXCLUSIVE")
            .unwrap();
        file.execute_batch("BEGIN EXCLUSIVE").unwrap();
        file
    }

    /// What the host has written down so far. It does that on a thread of its own, so a line can
    /// come later than what clients hear. Whoever needs one has to wait for it.
    pub fn log(&self) -> String {
        fs::read_to_string(self.place.logs().join("host.log")).unwrap_or_default()
    }

    /// What a client has written down about its connection.
    pub fn log_of(&self, client: u32) -> String {
        let log = self.client_logs.join(format!("{client}.log"));
        fs::read_to_string(log).unwrap_or_default()
    }

    /// What Sepulkit has written into its folder without having it in one of its lists. Agents could change
    /// that without a question, and it would still be there after `sepulkit uninstall`.
    fn unlisted(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.place.folder).into_iter().flatten();
        let names = entries.flatten().map(|entry| entry.file_name());
        let names = names.map(|name| name.to_string_lossy().into_owned());
        let is_known = |name: &str| {
            let is_of_test = OF_TESTS.contains(&name) || name.ends_with(".hold");
            is_of_test || PROGRAMS.iter().chain(&DATA).any(|own| own.is(name))
        };
        names.filter(|name| !is_known(name)).collect()
    }
}

/// Waits until a client has ended, but not forever. Then it's killed, and the error says what was
/// missing.
pub fn output_within(time: Duration, client: Child) -> Result<Output, &'static str> {
    output_of(Path::new(CLI), client, time)
}

/// The same for another program.
pub fn output_of(program: &Path, child: Child, time: Duration) -> Result<Output, &'static str> {
    let process = child.id();
    let (ended, end) = mpsc::channel();
    thread::spawn(move || ended.send(child.wait_with_output()));
    match end.recv_timeout(time) {
        Ok(output) => Ok(output.unwrap()),
        // The thread has it open.
        Err(_) if hosts::kill(process, None, program) => Err("it was still running"),
        Err(_) => Err("it had ended, but somebody still had its output open"),
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // If the test has failed, some clients may still run. Without a host, they would start one.
        let clients = Hosts::default().kill_all(&self.client_logs, Path::new(CLI));
        if let Some(mut host) = self.host().take() {
            let _ = host.kill();
            let _ = host.wait();
            hosts::tidy_up_after(&host);
        }
        if self.is_supervised {
            self.end_supervised();
        }
        self.kill_started_hosts();
        if clients > 0 {
            // One of them may have done that a moment ago.
            thread::sleep(Duration::from_millis(300));
            self.kill_started_hosts();
        }
        self.orphaned().iter().for_each(Leftovers::end);
        let test = thread::current()
            .name()
            .unwrap_or("test")
            .replace("::", "-");
        // A test with two devices has two of them, but often only one has a host.
        let name = self.folder.path().file_name().unwrap().to_string_lossy();
        let name = format!("{test}{name}");
        // For whoever wants to know what a test has done.
        if let Some(folder) = env::var_os("SEPULKIT_KEEP_LOGS")
            && !self.log().is_empty()
        {
            fs::write(Path::new(&folder).join(format!("{name}.log")), self.log()).unwrap();
        }
        if thread::panicking() {
            // Everything that was said, for somebody who can't run it again.
            if let Some(folder) = env::var_os("SEPULKIT_KEEP_FAILED") {
                let folder = Path::new(&folder).join(name);
                copy_files(&self.place.logs(), &folder);
                copy_files(&self.client_logs, &folder.join("clients"));
            }
            let log = self.log();
            let lines: Vec<&str> = log.lines().collect();
            let last = &lines[lines.len().saturating_sub(40)..];
            println!("----- the end of the host's log -----\n{}", last.join("\n"));
            let log = self.place.logs().join("supervisor.log");
            if let Ok(log) = fs::read_to_string(log) {
                println!("----- the supervisor's log -----\n{log}");
            }
        } else {
            let unlisted = self.unlisted();
            assert!(
                unlisted.is_empty(),
                "these belong to PROGRAMS or DATA in `sepulkit_link::place`: {unlisted:?}"
            );
            #[cfg(windows)]
            {
                check_the_real_ones(self.folder.path());
                let mut left = hosts::left_behind(&self.place.folder);
                // A host can also end by itself while it creates a process. That's a matter for its supervisor, and
                // most tests have none.
                if !self.is_supervised {
                    left.retain(|it| {
                        !hosts::kill(it.number, Some(it.created), Path::new(&it.name))
                    });
                }
                assert!(left.is_empty(), "nobody can wake these up: {left:?}");
            }
        }
    }
}

/// As far as that's possible.
fn copy_files(from: &Path, to: &Path) {
    let _ = fs::create_dir_all(to);
    for entry in fs::read_dir(from).into_iter().flatten().flatten() {
        let _ = fs::copy(entry.path(), to.join(entry.file_name()));
    }
}

/// It takes a moment for large programs, and they're always the same.
fn hash_of(program: &'static str) -> String {
    static KNOWN: Mutex<BTreeMap<&str, String>> = Mutex::new(BTreeMap::new());
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let hash = || sepulkit_supervisor::version::hash(Path::new(program)).unwrap();
    known.entry(program).or_insert_with(hash).clone()
}

pub fn options(to: Target) -> Options {
    let patience = match &to {
        Target::Here { .. } => Patience::HERE,
        Target::There(_) => Patience::THERE,
    };
    Options {
        to,
        name: "a test".into(),
        version: "1".into(),
        patience,
    }
}

pub fn hide_window(command: &mut Command) {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, 0x0800_0000);
    #[cfg(not(windows))]
    let _ = command;
}

/// A session and its chat.
#[derive(Clone, Debug)]
pub struct Talk {
    pub session: String,
    pub chat: String,
}

impl Talk {
    pub fn named(name: &str) -> Self {
        Self {
            session: format!("ahp-session:/{name}"),
            chat: format!("ahp-chat:/{name}"),
        }
    }

    pub fn name(&self) -> &str {
        self.session.strip_prefix("ahp-session:/").unwrap()
    }
}

/// A client with a copy of everything it has subscribed to.
pub struct Follower {
    pub client: Asking,
    pub mirror: Mirror,
    /// Everything that has happened, in order.
    pub events: Vec<Event>,
    pub is_connected: bool,
    incoming: UnboundedReceiver<Event>,
}

/// The real client waits for the next host if this one dies, and here, there may never be another.
#[derive(Clone)]
pub struct Asking(Client);

impl Asking {
    pub async fn request<R: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> Result<R, Failure> {
        let answer = self.0.request(method, params);
        in_time(&format!("an answer to {method}"), answer).await
    }

    pub async fn subscribe(&self, channel: &str, turns: Option<u32>) -> Result<(), Failure> {
        in_time(channel, self.0.subscribe(channel, turns)).await
    }

    pub fn unsubscribe(&self, channel: &str) {
        self.0.unsubscribe(channel);
    }

    pub async fn dispatch(
        &self,
        channel: &str,
        action: &StateAction,
    ) -> Result<Dispatched, Failure> {
        let answer = self.0.dispatch(channel, action);
        in_time(&format!("an answer about {channel}"), answer).await
    }

    pub async fn add_file(&self, session: &str, file: &Path) -> Result<Uri, String> {
        in_time("the file", self.0.add_file(session, file, Uuid::now_v7())).await
    }
}

impl Follower {
    pub async fn connect(options: Options) -> Self {
        // The host may still be starting.
        let connected = eventually("a connection", || async {
            Client::connect(options.clone()).await.ok()
        });
        let (client, incoming) = connected.await;
        Self {
            client: Asking(client),
            mirror: Mirror::default(),
            events: Vec::new(),
            is_connected: true,
            incoming,
        }
    }

    fn take(&mut self, event: Event) {
        match event {
            Event::Connected { .. } => self.is_connected = true,
            Event::Lost { .. } | Event::NoHost(_) => self.is_connected = false,
            _ => {}
        }
        self.mirror.apply(&event);
        self.events.push(event);
    }

    /// Waits for the next thing that happens.
    pub async fn next(&mut self) {
        let event = self.incoming.recv().await;
        self.take(event.expect("the client goes on forever"));
    }

    /// Takes the next thing that has already happened. Returns whether there was one.
    pub fn try_next(&mut self) -> bool {
        let event = self.incoming.try_recv().ok();
        event.map(|event| self.take(event)).is_some()
    }

    /// Waits until this finds something.
    pub async fn until<T>(&mut self, what: &str, look: impl Fn(&Self) -> Option<T>) -> T {
        let waiting = async {
            loop {
                while let Ok(event) = self.incoming.try_recv() {
                    self.take(event);
                }
                if let Some(found) = look(self) {
                    return found;
                }
                match self.incoming.recv().await {
                    Some(event) => self.take(event),
                    None => panic!("the client has ended while waiting for {what}"),
                }
            }
        };
        match timeout(PATIENCE, waiting).await {
            Ok(found) => found,
            Err(_) if self.is_connected => panic!("waited too long for {what}"),
            Err(_) => panic!("waited too long for {what}. The client isn't connected"),
        }
    }

    pub async fn new_session(&mut self, rig: &Rig) -> Talk {
        let talk = Talk::named(&Uuid::now_v7().to_string());
        let created = self.create(&talk, &rig.project()).await;
        // If the network has lost the answer, the client has asked once more.
        let is_there = |failure: &Failure| failure.code() == Some(SESSION_ALREADY_EXISTS);
        if !created.as_ref().is_err_and(is_there) {
            created.unwrap();
        }
        self.open(&talk, Some(20)).await;
        talk
    }

    pub async fn create(&self, talk: &Talk, folder: &Path) -> Result<Value, Failure> {
        let folder = folder.to_string_lossy().replace('\\', "/");
        let folder = format!("file:///{}", folder.trim_start_matches('/'));
        let params = json!({ "channel": talk.session, "workingDirectories": [folder] });
        self.client.request("createSession", params).await
    }

    pub async fn open(&mut self, talk: &Talk, turns: Option<u32>) {
        let subscribed = async {
            self.client.subscribe(&talk.session, None).await?;
            self.client.subscribe(&talk.chat, turns).await
        };
        in_time("a session", subscribed).await.unwrap();
        let is_there = |it: &Self| it.mirror.chats.contains_key(&talk.chat).then_some(());
        self.until("the chat", is_there).await;
    }

    pub async fn list(&self) -> Vec<SessionSummary> {
        let params = json!({ "channel": "ahp-root://" });
        let list = self
            .client
            .request::<ListSessionsResult>("listSessions", params);
        in_time("the list of sessions", list).await.unwrap().items
    }

    pub fn session(&self, talk: &Talk) -> &SessionState {
        &self.mirror.sessions[&talk.session]
    }

    /// What Sepulkit says about a session, besides what AHP has.
    pub fn extra(&self, talk: &Talk) -> SessionExtra {
        extension::from_meta(self.session(talk).meta.as_ref()).unwrap_or_default()
    }

    /// How long its conversation may get, if there's a choice.
    pub fn context(&self, talk: &Talk) -> Option<String> {
        extension::context_of(&self.extra(talk).model?).map(str::to_owned)
    }

    pub async fn use_model(&self, channel: &str, model: Value) -> Result<Value, Failure> {
        let params = json!({ "channel": channel, "model": model });
        self.client.request(extension::USE_MODEL, params).await
    }

    pub fn chat(&self, talk: &Talk) -> &ChatState {
        &self.mirror.chats[&talk.chat]
    }

    // Prompts.

    /// Starts a turn, or queues the prompt if the agent is busy.
    pub async fn prompt(&self, talk: &Talk, id: &str, text: &str) -> Result<Dispatched, Failure> {
        let action = turn_started(id, text);
        let taken = self.client.dispatch(&talk.chat, &action);
        in_time(&format!("an answer to prompt {id}"), taken).await
    }

    pub async fn pending(
        &self,
        talk: &Talk,
        kind: PendingMessageKind,
        id: &str,
        text: &str,
    ) -> Result<Dispatched, Failure> {
        let action = StateAction::ChatPendingMessageSet(ChatPendingMessageSetAction {
            kind,
            id: id.into(),
            message: message(text),
        });
        self.client.dispatch(&talk.chat, &action).await
    }

    /// Sends a prompt and waits until the agent is done with it.
    pub async fn ask(&mut self, talk: &Talk, text: &str) -> Turn {
        let id = Uuid::now_v7().to_string();
        self.prompt(talk, &id, text).await.unwrap();
        self.end_of(talk, &id).await
    }

    pub async fn end_of(&mut self, talk: &Talk, turn: &str) -> Turn {
        let what = format!("the end of turn {turn}");
        self.until(&what, |it| {
            let turns = it.mirror.chats.get(&talk.chat)?.turns.iter();
            turns.rev().find(|it| it.id == turn).cloned()
        })
        .await
    }

    pub async fn stop(&self, talk: &Talk, turn: &str) -> Result<Dispatched, Failure> {
        let action = StateAction::ChatTurnCancelled(ChatTurnCancelledAction {
            turn_id: turn.into(),
            duration: 0,
            meta: None,
        });
        self.client.dispatch(&talk.chat, &action).await
    }

    // Questions.

    /// Waits until a call needs approval. Returns its turn and its ID.
    pub async fn question(&mut self, talk: &Talk) -> (String, String) {
        self.until("a question", |it| {
            let turn = it.mirror.chats.get(&talk.chat)?.active_turn.as_ref()?;
            let id = calls(&turn.response_parts).find_map(|call| match call {
                ToolCallState::PendingConfirmation(call) => Some(call.tool_call_id.clone()),
                _ => None,
            });
            Some((turn.id.clone(), id?))
        })
        .await
    }

    pub async fn answer(
        &self,
        talk: &Talk,
        (turn, call): &(String, String),
        approved: bool,
        reason: Option<&str>,
    ) -> Result<Dispatched, Failure> {
        let action = StateAction::ChatToolCallConfirmed(ChatToolCallConfirmedAction {
            turn_id: turn.clone(),
            tool_call_id: call.clone(),
            meta: None,
            approved,
            confirmed: None,
            reason: None,
            edited_tool_input: None,
            user_suggestion: None,
            reason_message: reason.map(Into::into),
            selected_option_id: None,
        });
        self.client.dispatch(&talk.chat, &action).await
    }
}

pub fn message(text: &str) -> Message {
    serde_json::from_value(json!({ "text": text, "origin": { "kind": "user" } })).unwrap()
}

pub fn turn_started(id: &str, text: &str) -> StateAction {
    StateAction::ChatTurnStarted(ChatTurnStartedAction {
        turn_id: id.into(),
        started_at: "2026-01-01T00:00:00.000Z".into(),
        message: message(text),
        queued_message_id: None,
        meta: None,
    })
}

pub fn calls(parts: &[ResponsePart]) -> impl Iterator<Item = &ToolCallState> {
    parts.iter().filter_map(|part| match part {
        ResponsePart::ToolCall(part) => Some(&part.tool_call),
        _ => None,
    })
}

/// When a turn ends, the host may still be looking at the files. What it finds out takes the place of the note about
/// that, but clients that were there only see it when they open the session again. So here, `turn` gets those notes back.
/// There can be several, because a turn can go on after a failure.
pub fn with_old_notes(turn: &Turn, seen: &Turn) -> Turn {
    let mut turn = turn.clone();
    for (now, seen) in turn.response_parts.iter_mut().zip(&seen.response_parts) {
        if is_looking(seen) == Some(true) && is_looking(now).is_some() {
            now.clone_from(seen);
        }
    }
    turn
}

/// `None` if this isn't about what has changed.
fn is_looking(part: &ResponsePart) -> Option<bool> {
    let ResponsePart::SystemNotification(note) = part else {
        return None;
    };
    match extension::from_meta(note.meta.as_ref())? {
        NoteExtra::Changes(summary) => Some(summary.is_looking),
        _ => None,
    }
}

/// The same for a whole chat.
pub fn chat_with_old_notes(chat: &ChatState, seen: &ChatState) -> ChatState {
    let mut chat = chat.clone();
    for (now, seen) in chat.turns.iter_mut().zip(&seen.turns) {
        *now = with_old_notes(now, seen);
    }
    chat
}

/// Everything the model has said in a turn.
pub fn text(turn: &Turn) -> String {
    let texts = turn.response_parts.iter().filter_map(|part| match part {
        ResponsePart::Markdown(part) => Some(part.content.as_str()),
        _ => None,
    });
    texts.collect::<Vec<_>>().join("|")
}

pub fn is_complete(turn: &Turn) -> bool {
    turn.state == TurnState::Complete
}

/// Tries again until it works.
pub async fn eventually<T, F: Future<Output = Option<T>>>(
    what: &str,
    mut look: impl FnMut() -> F,
) -> T {
    let looking = async {
        loop {
            if let Some(found) = look().await {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    in_time(what, looking).await
}

/// For everything that comes to an end, unless something is broken.
pub async fn in_time<T>(what: &str, waiting: impl Future<Output = T>) -> T {
    match timeout(PATIENCE, waiting).await {
        Ok(found) => found,
        Err(_) => panic!("waited too long for {what}"),
    }
}

/// The same for tests that only use processes.
pub fn wait_until(what: &str, mut look: impl FnMut() -> bool) {
    let start = Instant::now();
    while !look() {
        assert!(start.elapsed() < PATIENCE, "waited too long for {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Waits until a process has ended by itself.
pub fn end_of(process: &mut Child) -> ExitStatus {
    let mut status = None;
    wait_until("the end of a process", || {
        status = process.try_wait().unwrap();
        status.is_some()
    });
    status.unwrap()
}

/// Sits between clients and the host. It can cut their connections, or let nothing through any
/// more, and hold a message back.
pub struct Proxy {
    pub place: Place,
    is_closed: Arc<AtomicBool>,
    cuts: watch::Sender<u32>,
    freezes: watch::Sender<u32>,
    held: Arc<Held>,
}

/// A message that has to wait.
#[derive(Default)]
struct Held {
    caught: Notify,
    released: Notify,
}

impl Proxy {
    pub async fn new(rig: &Rig) -> Self {
        Self::start(rig, None).await
    }

    /// Each connection gets the first message with this text only after [`Proxy::release`].
    pub async fn holding(rig: &Rig, text: &'static str) -> Self {
        Self::start(rig, Some(text)).await
    }

    async fn start(rig: &Rig, holds: Option<&'static str>) -> Self {
        let mut place = Place::new(&rig.folder.path().join("proxy")).unwrap();
        let mut listener = pipe::Listener::bind(&place.pipe).await.unwrap();
        let (cuts, _) = watch::channel(0);
        let (freezes, _) = watch::channel(0);
        let held = Arc::<Held>::default();
        let (target, cut, hold) = (rig.place.pipe.clone(), cuts.clone(), held.clone());
        let freeze = freezes.clone();
        let is_closed = Arc::<AtomicBool>::default();
        let refuses = is_closed.clone();
        tokio::spawn(async move {
            loop {
                // It may have gone already.
                let Ok(client) = listener.accept().await else {
                    continue;
                };
                if refuses.load(Ordering::Relaxed) {
                    continue;
                }
                let (target, mut cut) = (target.clone(), cut.subscribe());
                let frozen = (freeze.subscribe(), freeze.subscribe());
                let holds = holds.map(|text| (text, hold.clone()));
                tokio::spawn(async move {
                    let Ok(host) = pipe::connect(&target).await else {
                        return;
                    };
                    let (from_client, to_client) = split(client);
                    let (from_host, to_host) = split(host);
                    tokio::select! {
                        () = pass_on(from_client, to_host, frozen.0, None) => {}
                        () = pass_on(from_host, to_client, frozen.1, holds) => {}
                        _ = cut.changed() => {}
                    }
                });
            }
        });
        // Only the pipe is different.
        place.folder.clone_from(&rig.place.folder);
        Self {
            place,
            is_closed,
            cuts,
            freezes,
            held,
        }
    }

    pub fn cut(&self) {
        self.cuts.send_modify(|cuts| *cuts += 1);
    }

    /// Cuts all connections. Nobody gets through any more until [`Proxy::open`].
    pub fn close(&self) {
        self.is_closed.store(true, Ordering::Relaxed);
        self.cut();
    }

    pub fn open(&self) {
        self.is_closed.store(false, Ordering::Relaxed);
    }

    /// Looks like a host that hangs. New connections still work.
    pub fn freeze(&self) {
        self.freezes.send_modify(|freezes| *freezes += 1);
    }

    /// Waits until a message is held back.
    pub async fn caught(&self) {
        self.held.caught.notified().await;
    }

    pub fn release(&self) {
        self.held.released.notify_one();
    }

    pub fn options(&self) -> Options {
        options(Target::Here {
            place: self.place.clone(),
            host: None,
        })
    }
}

async fn pass_on(
    from: ReadHalf<pipe::Stream>,
    mut to: WriteHalf<pipe::Stream>,
    mut frozen: watch::Receiver<u32>,
    mut holds: Option<(&str, Arc<Held>)>,
) {
    let mut lines = pipe::Lines::new(from, pipe::LONGEST_REQUEST);
    loop {
        let line = tokio::select! {
            biased;
            _ = frozen.changed() => return std::future::pending().await,
            line = lines.next() => line,
        };
        let Ok(Some(line)) = line else { return };
        let has = |text: &str| line.windows(text.len()).any(|it| it == text.as_bytes());
        if let Some((_, held)) = holds.take_if(|(text, _)| has(text)) {
            held.caught.notify_one();
            held.released.notified().await;
        }
        let line = [line, b"\n"].concat();
        if to.write_all(&line).await.is_err() || to.flush().await.is_err() {
            return;
        }
    }
}
