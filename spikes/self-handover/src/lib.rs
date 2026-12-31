//! Shared parts of the handover test.

pub mod ipc;
pub mod journal;
pub mod platform;
pub mod proto;
pub mod pulse;
pub mod store;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Unique name of this build. Set when compiling, so every version is a separate build.
pub const BUILD: &str = match option_env!("SEPULKIT_BUILD") {
    Some(build) => build,
    None => "dev",
};

/// How this build behaves. The broken ones exist to be caught.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavour {
    Base,
    /// Healthy, and adds a column, a table and a new kind of event to the session files.
    Next,
    CrashAtStart,
    HangAtStart,
    Unhealthy,
    HangInTakeover,
    CrashSoon,
    HangSoon,
    /// Survives its probation and then crashes, every time.
    CrashLater,
    /// These break a rule on purpose, to show that the checks notice.
    WrongReruns,
    WrongForgets,
    WrongRepeats,
}

pub fn flavour() -> Flavour {
    match option_env!("SEPULKIT_FLAVOUR") {
        None | Some("base") => Flavour::Base,
        Some("next") => Flavour::Next,
        Some("crash-at-start") => Flavour::CrashAtStart,
        Some("hang-at-start") => Flavour::HangAtStart,
        Some("unhealthy") => Flavour::Unhealthy,
        Some("hang-in-takeover") => Flavour::HangInTakeover,
        Some("crash-soon") => Flavour::CrashSoon,
        Some("hang-soon") => Flavour::HangSoon,
        Some("crash-later") => Flavour::CrashLater,
        Some("wrong-reruns") => Flavour::WrongReruns,
        Some("wrong-forgets") => Flavour::WrongForgets,
        Some("wrong-repeats") => Flavour::WrongRepeats,
        Some(other) => panic!("unknown flavour {other}"),
    }
}

/// The folder that holds everything belonging to one Sepulkit installation.
#[derive(Clone, Debug)]
pub struct Root(pub PathBuf);

impl Root {
    pub fn version(&self, version: &str) -> PathBuf {
        self.0.join("versions").join(version)
    }

    pub fn host_program(&self, version: &str) -> PathBuf {
        self.version(version).join(program_name("sepulkit-host"))
    }

    pub fn journal(&self) -> PathBuf {
        self.0.join("state").join("journal.jsonl")
    }

    pub fn lock(&self, who: &str) -> PathBuf {
        self.0.join("state").join(format!("{who}.lock"))
    }

    pub fn index(&self) -> PathBuf {
        self.0.join("state").join("index.db")
    }

    pub fn sessions(&self) -> PathBuf {
        self.0.join("sessions")
    }

    pub fn log(&self, instance: &str) -> PathBuf {
        self.0.join("logs").join(format!("{instance}.log"))
    }

    pub fn output(&self, call: &str) -> PathBuf {
        self.0.join("output").join(format!("{call}.txt"))
    }

    /// The folder decides the name, so that test runs can't meet each other.
    pub fn pipe(&self, who: &str) -> String {
        let id = hash(self.0.to_string_lossy().as_bytes());
        let name = format!("sepulkit-spike-{}-{who}", &id[..16]);
        if cfg!(windows) {
            format!(r"\\.\pipe\{name}")
        } else {
            // Not in our own folder, because the path of a socket has to be short.
            format!(
                "{}/{name}.sock",
                std::env::var("XDG_RUNTIME_DIR").unwrap_or("/tmp".into())
            )
        }
    }

    pub fn create_folders(&self) -> io::Result<()> {
        for name in ["versions", "state", "sessions", "logs", "output", "kill"] {
            fs::create_dir_all(self.0.join(name))?;
        }
        Ok(())
    }

    /// Kills this process on the spot if the test asked for it at this point.
    pub fn kill_point(&self, name: &str) {
        if self.is_armed(name) {
            platform::kill_self();
        }
    }

    /// Never returns if the test asked for it at this point.
    pub fn hang_point(&self, name: &str) {
        if self.is_armed(name) {
            loop {
                std::thread::park();
            }
        }
    }

    /// True once per request. Leaves a `.hit` file, so that the test notices when a point was never reached.
    pub fn is_armed(&self, name: &str) -> bool {
        let wanted = self.0.join("kill").join(name);
        wanted.exists()
            && fs::rename(&wanted, self.0.join("kill").join(format!("{name}.hit"))).is_ok()
    }
}

pub fn program_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// Limits, read from `settings.json` so that tests can shorten them.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// How long running commands may take to finish before the user is asked.
    pub grace_ms: u64,
    /// Generous, because the old version keeps serving. On a busy computer a first start can take 10 seconds.
    pub preflight_ms: u64,
    pub release_ms: u64,
    /// Nobody serves during this time.
    pub takeover_ms: u64,
    pub probation_ms: u64,
    pub ping_ms: u64,
    /// A host that's busy with one thing for this long hangs. Generous, because stopping it also stops its
    /// commands. Counted in pings, not in clock time, so that a computer waking from sleep doesn't look like it.
    pub hang_ms: u64,
    /// The same for a new version on probation, where going back is cheap. Waiting for the disk doesn't count
    /// here, because the old version would have to wait for the same disk.
    pub probation_hang_ms: u64,
    /// If the current version fails three times within this time, the one before it comes back.
    pub failing_ms: u64,
    /// How long a host waits for a lost supervisor before starting it again.
    pub supervisor_ms: u64,
    /// Run supervisor and host above normal priority. Commands always run at normal priority.
    pub high_priority: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            grace_ms: 60_000,
            preflight_ms: 60_000,
            release_ms: 10_000,
            takeover_ms: 10_000,
            probation_ms: 10_000,
            ping_ms: 500,
            hang_ms: 30_000,
            probation_hang_ms: 5_000,
            failing_ms: 600_000,
            supervisor_ms: 500,
            high_priority: false,
        }
    }
}

impl Settings {
    pub fn load(root: &Root) -> io::Result<Settings> {
        match retry("read settings", || fs::read(root.0.join("settings.json"))) {
            Ok(text) => serde_json::from_slice(&text).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(error) => Err(error),
        }
    }
}

/// What a version folder must contain. Written last, so a half-copied folder has none.
#[derive(Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    /// File name and SHA-256.
    pub files: Vec<(String, String)>,
}

/// Copies programs into a folder of their own. The folder gets its final name only when it's complete.
pub fn install(root: &Root, version: &str, files: &[impl AsRef<Path>]) -> io::Result<()> {
    let staging = root.0.join("versions").join(format!(".{version}.partial"));
    if staging.exists() {
        retry("remove old staging folder", || fs::remove_dir_all(&staging))?;
    }
    fs::create_dir_all(&staging)?;

    let mut manifest = Manifest {
        version: version.into(),
        files: Vec::new(),
    };
    for file in files.iter().map(AsRef::as_ref) {
        let name = file
            .file_name()
            .ok_or_else(|| io::Error::other("not a file"))?;
        let copy = staging.join(name);
        retry("copy program", || fs::copy(file, &copy).map(drop))?;
        retry("flush program", || {
            fs::OpenOptions::new().write(true).open(&copy)?.sync_all()
        })?;
        manifest
            .files
            .push((name.to_string_lossy().into_owned(), hash(&fs::read(file)?)));
    }
    fs::write(
        staging.join("manifest.json"),
        serde_json::to_vec(&manifest)?,
    )?;
    retry("name version folder", || {
        fs::rename(&staging, root.version(version))
    })
}

/// Says what's wrong with an installed version, without running it.
pub fn inspect(root: &Root, version: &str) -> Result<(), String> {
    if version.is_empty()
        || !version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        || version.starts_with('.')
    {
        return Err("that isn't a version name".into());
    }
    let folder = root.version(version);
    let manifest = retry("read manifest", || fs::read(folder.join("manifest.json")))
        .map_err(|error| format!("no such version: {error}"))?;
    let manifest: Manifest =
        serde_json::from_slice(&manifest).map_err(|error| format!("damaged manifest: {error}"))?;
    for (name, expected) in manifest.files {
        let content = retry("read program", || fs::read(folder.join(&name)))
            .map_err(|error| format!("{name}: {error}"))?;
        if hash(&content) != expected {
            return Err(format!("{name} doesn't match the manifest"));
        }
    }
    Ok(())
}

/// Repeats a file operation while something else, usually the virus scanner, holds the file for a moment.
pub fn retry<T>(what: &str, mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    const LIMIT: Duration = Duration::from_secs(10);
    let start = Instant::now();
    let mut pause = Duration::from_millis(5);
    let mut failures = 0;
    loop {
        match attempt() {
            Ok(value) => {
                if failures > 0 {
                    // The test counts these lines.
                    eprintln!(
                        "RETRIED {what}: {failures} times, {} ms",
                        start.elapsed().as_millis()
                    );
                }
                return Ok(value);
            }
            Err(error) if platform::is_passing(&error) && start.elapsed() < LIMIT => {
                failures += 1;
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(250));
            }
            Err(error) => return Err(error),
        }
    }
}

pub fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Milliseconds since 1970, for records that are compared across processes.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// A new ID: time, process and a counter are enough on one machine.
pub fn new_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let count = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{:x}-{:x}-{count}", now_ms(), std::process::id())
}
