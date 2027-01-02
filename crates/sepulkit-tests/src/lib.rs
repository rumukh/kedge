//! What the tests of the whole of Sepulkit are made of. The tests themselves are in `tests/all`.
//!
//! They start real hosts and clients as separate processes, each in a temporary folder of its
//! own. Only the model, the account and the tools are fake.

pub mod allocated;
pub mod dice;
pub mod growth;
pub mod hosts;
pub mod leaks;
pub mod ledger;
pub mod measure;
pub mod script;
pub mod tools;

use std::{
    env, fs,
    future::pending,
    io,
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use async_trait::async_trait;
use sepulkit_host::{Account, Search, SignedIn, User};
use sepulkit_link::web::{Found, FoundPage};
use sepulkit_supervisor::run::own_folder;

/// With this variable, the fake account behaves like on a computer without a keyring.
pub const NO_KEYRING: &str = "SEPULKIT_TEST_NO_KEYRING";

/// With this variable, another program has already signed in.
pub const OTHER_SIGN_IN: &str = "SEPULKIT_TEST_OTHER_SIGN_IN";

/// The folder of GitHub Copilot's own programs. Without this variable, there's none.
pub const COPILOT: &str = "SEPULKIT_TEST_COPILOT";

/// After how many milliseconds the host closes a session that nobody needs.
pub const LINGER: &str = "SEPULKIT_TEST_LINGER";

/// How many milliseconds commands get before Sepulkit changes to another version.
pub const PATIENCE: &str = "SEPULKIT_TEST_PATIENCE";

/// How many milliseconds something in the background can do nothing until it's stopped.
pub const FORGET: &str = "SEPULKIT_TEST_FORGET";

/// The same for something that the agent waits for, until the agent has to look at it.
pub const SILENCE: &str = "SEPULKIT_TEST_SILENCE";

/// The same for something that goes on after its limit, whatever it does.
pub const OVERTIME: &str = "SEPULKIT_TEST_OVERTIME";

/// A limit below so many milliseconds is kept, also if the command is still at work.
pub const SHORT_LIMIT: &str = "SEPULKIT_TEST_SHORT_LIMIT";

/// How many milliseconds a call waits for a server that doesn't say when it's ready.
pub const FIRST_LOOK: &str = "SEPULKIT_TEST_FIRST_LOOK";

/// How often an agent asks once more if it can't reach the model.
pub const RETRIES: &str = "SEPULKIT_TEST_RETRIES";

/// A file in the folder of a host. It says by how many seconds the clock is wrong by which automations
/// go.
pub const CLOCK: &str = "test-clock.txt";

/// The file in the folder for the data that's there once the tool `block` has begun. From then on, nothing stops
/// it.
pub const BLOCKS: &str = "test-blocks.txt";

/// Arguments for the window in which the user signs in for an agent, see `sepulkit_cli::WINDOW_FOR_TESTS`.
pub const WINDOW: &str = "SEPULKIT_TEST_WINDOW";

/// How many milliseconds the app's process stays after its end, as if Windows was too busy to clean
/// up after it.
pub const STAYS: &str = "SEPULKIT_TEST_STAYS";

/// A file next to a host that says what's wrong with its version, see [`Flavour`].
pub const FLAVOUR: &str = "flavour.txt";

/// What a version of Sepulkit is like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavour {
    Good,
    /// It finds out by itself that it doesn't work.
    FailsItsCheck,
    /// It opens the sessions and crashes.
    CrashesAtTheStart,
    /// It never gets that far.
    HangsAtTheStart,
    /// It works for a moment, and then it crashes again and again.
    CrashesLater,
    /// No model understands it.
    CantTalkToModels,
    /// It can't take over commands from the last host. The ones before 0.7 couldn't, either.
    TakesNoCommands,
    /// Its host is fine, but its window finds out by itself that it isn't.
    WindowFailsItsCheck,
    /// Its window never comes.
    WindowCrashesAtTheStart,
    /// The same, and it thinks that all is well.
    WindowNeverComes,
    /// Its window comes and is gone after a moment.
    WindowCrashesLater,
    /// Its window comes and does nothing after a moment.
    WindowHangs,
}

const FLAVOURS: [(Flavour, &str); 12] = [
    (Flavour::Good, "good"),
    (Flavour::FailsItsCheck, "fails its check"),
    (Flavour::CrashesAtTheStart, "crashes at the start"),
    (Flavour::HangsAtTheStart, "hangs at the start"),
    (Flavour::CrashesLater, "crashes later"),
    (Flavour::CantTalkToModels, "can't talk to models"),
    (Flavour::TakesNoCommands, "takes no commands"),
    (Flavour::WindowFailsItsCheck, "window fails its check"),
    (
        Flavour::WindowCrashesAtTheStart,
        "window crashes at the start",
    ),
    (Flavour::WindowNeverComes, "window never comes"),
    (Flavour::WindowCrashesLater, "window crashes later"),
    (Flavour::WindowHangs, "window hangs"),
];

impl Flavour {
    pub fn write(self, folder: &Path) -> io::Result<()> {
        let mut all = FLAVOURS.iter();
        let (_, words) = all.find(|(flavour, _)| *flavour == self).unwrap();
        fs::write(folder.join(FLAVOUR), words)
    }

    /// The one of this program.
    pub fn own() -> Self {
        let own = own_folder().map(|own| own.join(FLAVOUR));
        let words = own.and_then(fs::read_to_string).unwrap_or_default();
        let mut all = FLAVOURS.iter();
        let own = all.find(|(_, it)| *it == words);
        own.map_or(Self::Good, |(flavour, _)| *flavour)
    }
}

/// Whoever starts one of these programs by hand and forgets the folder would reach the sessions that
/// they work with. Tests know what they do, and installed copies have other names and know their
/// folder.
pub fn needs_a_folder() {
    let own = env::current_exe().unwrap_or_default();
    let name = own.file_name().unwrap_or_default().to_string_lossy();
    let is_set = |name: &str| env::var_os(name).is_some_and(|value| !value.is_empty());
    let is_safe = is_set("SEPULKIT_FOLDER") || is_set(CLIENT_LOGS);
    if name.starts_with("sepulkit-test-") && !is_safe {
        eprintln!("This program is only for tests. Set SEPULKIT_FOLDER to a folder for them.");
        process::exit(1);
    }
}

/// How long the test supervisor watches a new version at least, in milliseconds. Without it, that isn't long.
/// On a busy computer, a version that only [crashes later](Flavour::CrashesLater) could count by then.
pub const PROBATION: &str = "SEPULKIT_TEST_PROBATION";

/// How long a new version of the test supervisor has to prove itself, in milliseconds. Without it,
/// that isn't long, because some tests have nothing that could prove it.
pub const PROOF: &str = "SEPULKIT_TEST_PROOF";

/// How many milliseconds images stay on the disk after the last session that had them.
pub const KEEP_CONTENT: &str = "SEPULKIT_TEST_KEEP_CONTENT";

/// With this variable, agents have the real tools for commands and files, besides those for tests.
pub const REAL_TOOLS: &str = "SEPULKIT_TEST_REAL_TOOLS";

/// With this one, their commands are locked in where the user doesn't trust the folder, if the system can do that.
pub const LOCKS: &str = "SEPULKIT_TEST_LOCKS";

/// A folder in which every client writes down what it does, for tests that wait for it in vain.
pub const CLIENT_LOGS: &str = "SEPULKIT_TEST_CLIENT_LOGS";

/// With this variable, there are no models before somebody has signed in.
pub const SIGN_IN_FIRST: &str = "SEPULKIT_TEST_SIGN_IN_FIRST";

/// Nobody enters the code that signs the host in as long as the file with this name exists.
pub const CODE_WAITS: &str = "SEPULKIT_TEST_CODE_WAITS";

static IS_SIGNED_IN: AtomicBool = AtomicBool::new(false);

/// Whether the server would answer.
pub fn is_signed_in() -> bool {
    IS_SIGNED_IN.load(Ordering::Relaxed) || env::var_os(OTHER_SIGN_IN).is_some()
}

/// An account that signs in after a moment, like a user who's quick.
pub struct FakeAccount {
    is_busy: AtomicBool,
    /// See [`script::asks_github`].
    log: PathBuf,
}

/// Like the real one, it can only do one thing at a time.
struct Busy<'a>(&'a AtomicBool);

impl<'a> Busy<'a> {
    fn start(is_busy: &'a AtomicBool) -> Result<Self, String> {
        match is_busy.swap(true, Ordering::Relaxed) {
            true => Err("Somebody is signing in or out at the moment.".into()),
            false => Ok(Self(is_busy)),
        }
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl FakeAccount {
    pub fn new(log: PathBuf) -> Self {
        Self {
            is_busy: AtomicBool::new(false),
            log,
        }
    }

    fn own() -> SignedIn {
        SignedIn {
            account: Some("octocat".into()),
            through: None,
        }
    }
}

#[async_trait]
impl Account for FakeAccount {
    async fn find(&self) -> Result<Option<SignedIn>, String> {
        script::asks_github(&self.log, "account");
        if IS_SIGNED_IN.load(Ordering::Relaxed) {
            return Ok(Some(Self::own()));
        }
        Ok(env::var_os(OTHER_SIGN_IN).map(|_| SignedIn {
            account: Some("hubot".into()),
            through: Some("the GitHub CLI".into()),
        }))
    }

    async fn sign_in(&self, user: &mut dyn User) -> Result<SignedIn, String> {
        let _busy = Busy::start(&self.is_busy)?;
        let address = "https://example.com/device".into();
        user.show(address, "ABCD-1234".into()).await;
        while env::var_os(CODE_WAITS).is_some_and(|file| Path::new(&file).exists()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        if env::var_os(NO_KEYRING).is_some() && !user.allow_plain_text().await {
            return Err("There's no safe place for the token.".into());
        }
        IS_SIGNED_IN.store(true, Ordering::Relaxed);
        Ok(Self::own())
    }

    async fn sign_out(&self) -> Result<bool, String> {
        let _busy = Busy::start(&self.is_busy)?;
        Ok(IS_SIGNED_IN.swap(false, Ordering::Relaxed))
    }
}

/// A search of the web that makes everything up.
pub struct FakeSearch {
    /// This file is there as long as somebody waits for an answer that never comes.
    pub waiting: PathBuf,
}

struct Waits<'a>(&'a Path);

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0);
    }
}

#[async_trait]
impl Search for FakeSearch {
    async fn find(&self, question: &str) -> Result<Found, String> {
        match question {
            "nothing" => return Ok(Found::default()),
            "not allowed" => return Err("This account has no search.".into()),
            "forever" => {
                let _waits = Waits(&self.waiting);
                fs::write(&self.waiting, "").map_err(|error| error.to_string())?;
                pending::<()>().await;
            }
            _ => {}
        }
        let page = |name: &str, changed: Option<&str>| FoundPage {
            title: name.into(),
            address: format!("https://example.com/{name}"),
            changed: changed.map(str::to_owned),
            seen: Some("2026-12-29".into()),
            text: format!("About: {question}"),
        };
        Ok(Found {
            pages: vec![page("First", Some("2026-12-30")), page("Second", None)],
            other: None,
        })
    }
}
