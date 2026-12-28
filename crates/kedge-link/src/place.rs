//! Where a host keeps its data, and where its clients find it.

use std::{
    env,
    ffi::OsString,
    fs::{self, TryLockError},
    io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;

/// What the user can set, in the folder of the host.
pub const SETTINGS: &str = "settings.json";

/// Locked by whoever starts the hosts here.
const SERVICE: &str = "service.lock";

/// Has a folder for each version of Kedge.
pub const VERSIONS: &str = "versions";

/// What's known about a version, in its folder.
pub const ABOUT_VERSION: &str = "version.json";

/// What the programs have put into the folder. If all of it is gone, the next installation brings
/// it back. A name also stands for what's written next to it, such as `index.db-wal` for `index`.
pub const PROGRAMS: [&str; 7] = [
    "bin",
    "copilot/runtime",
    "lock",
    "logs",
    "room",
    "service",
    "versions",
];

/// What belongs to the user, in the same way: everything they've done, wanted and allowed.
pub const DATA: [&str; 18] = [
    "blobs",
    "branches",
    "cli-history",
    "copilot",
    "desktop",
    "device-key",
    "devices",
    "extension-secrets",
    "extension-states",
    "extensions",
    "host",
    "import",
    "index",
    "remote-hosts",
    "scratch",
    "sessions",
    "settings",
    "websocket-key",
];

/// The folder decides the name of the pipe. So hosts with different folders, such as the ones that
/// tests start, never meet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub folder: PathBuf,
    /// The name of a pipe on Windows, the path of a socket elsewhere.
    pub pipe: PathBuf,
}

impl Place {
    /// The folder that this program is installed in, or the usual one of the current user.
    /// `KEDGE_FOLDER` and `KEDGE_PIPE` count more than both.
    pub fn from_env() -> io::Result<Place> {
        Self::from_variables(|name| env::var_os(name))
    }

    /// The same if the environment was this one.
    pub fn from_variables(get: impl Fn(&str) -> Option<OsString>) -> io::Result<Place> {
        let set = |name: &str| get(name).filter(|value| !value.is_empty());
        let folder: Option<PathBuf> = set("KEDGE_FOLDER").map(Into::into);
        let folder = folder.or_else(own_folder).or_else(|| usual_folder(set));
        let folder = folder.ok_or_else(|| {
            io::Error::other(
                "There's no home folder for Kedge's data. Set KEDGE_FOLDER to a folder.",
            )
        })?;
        let mut place = Place::new(&folder)?;
        if let Some(pipe) = set("KEDGE_PIPE") {
            place.pipe = pipe.into();
        }
        Ok(place)
    }

    /// Creates the folder if it's new.
    pub fn new(folder: &Path) -> io::Result<Place> {
        create(folder)?;
        // One folder can have several names, but it needs one pipe.
        let folder = without_prefix(fs::canonicalize(folder)?);
        let pipe = pipe_for(&folder);
        Ok(Place { folder, pipe })
    }

    pub fn logs(&self) -> PathBuf {
        self.folder.join("logs")
    }

    /// Whether it's the folder that Kedge has if nobody wants another one, such as a test.
    pub fn is_usual(&self) -> bool {
        let usual = usual_folder(|name| env::var_os(name).filter(|value| !value.is_empty()));
        let usual = usual.and_then(|usual| fs::canonicalize(usual).ok());
        usual.is_some_and(|usual| without_prefix(usual) == self.folder)
    }

    /// Whether a host may run here. Ask this before anything is written into the folder. The error
    /// is for the user.
    pub fn check(&self) -> Result<(), String> {
        self.check_access()?;
        if is_administrator() && !self.allows_administrator() {
            return Err(format!(
                "Kedge doesn't run as administrator, because its agents could then change \
                 everything on this computer. Start it from an ordinary terminal, or put \
                 {{ \"administrator\": true }} into {}.",
                self.folder.join(SETTINGS).display()
            ));
        }
        Ok(())
    }

    /// Whoever can change these files can make agents do anything, and whoever can read them knows
    /// everything that the user has done.
    #[cfg(unix)]
    fn check_access(&self) -> Result<(), String> {
        use std::os::unix::fs::MetadataExt;
        let folder = self.folder.display();
        let info = fs::metadata(&self.folder);
        let info = info.map_err(|error| format!("Can't look at {folder}: {error}."))?;
        if info.uid() != rustix::process::geteuid().as_raw() {
            return Err(format!("{folder} belongs to another user."));
        }
        if info.mode() & 0o077 != 0 {
            return Err(format!(
                "Other users can open {folder}. `chmod go-rwx` stops that."
            ));
        }
        Ok(())
    }

    #[cfg(windows)]
    fn check_access(&self) -> Result<(), String> {
        // Every folder has rules that it gets from the ones above it, so there's no simple answer.
        // New ones get the right rules, see `create`.
        Ok(())
    }

    fn allows_administrator(&self) -> bool {
        let settings = fs::read(self.folder.join(SETTINGS)).unwrap_or_default();
        let settings = settings.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&settings);
        let settings: Value = serde_json::from_slice(settings).unwrap_or_default();
        settings["administrator"] == true
    }

    /// For the program that starts hosts whenever there's none. It holds on to the result for as
    /// long as it does that. `None` if there's one already.
    pub fn become_service(&self) -> io::Result<Option<fs::File>> {
        let file = fs::File::create(self.folder.join(SERVICE))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    /// Whether somebody starts hosts whenever there's none.
    pub fn has_service(&self) -> bool {
        let file = fs::File::open(self.folder.join(SERVICE));
        file.is_ok_and(|file| matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)))
    }

    /// Waits until no host uses the folder. Returns false if that takes too long. Blocks.
    pub fn wait_until_unused(&self, patience: Duration) -> io::Result<bool> {
        // A host keeps this file locked for as long as it lives.
        let lock = match fs::File::open(self.folder.join("lock")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            lock => lock?,
        };
        let start = Instant::now();
        loop {
            match lock.try_lock_shared() {
                Ok(()) => return Ok(true),
                Err(TryLockError::Error(error)) => return Err(error),
                Err(TryLockError::WouldBlock) if start.elapsed() > patience => return Ok(false),
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
            }
        }
    }
}

/// Whether this program runs "as administrator" on Windows. Then it can do more than the other
/// programs of its user.
fn is_administrator() -> bool {
    #[cfg(windows)]
    return crate::windows::is_administrator().unwrap_or(false);
    #[cfg(not(windows))]
    false
}

/// The folder of the Kedge that this program is a part of. `None` if it isn't installed.
pub fn own_folder() -> Option<PathBuf> {
    let program = env::current_exe().and_then(fs::canonicalize).ok()?;
    let folder = installed_in(&program)?;
    Some(without_prefix(folder.to_owned()))
}

/// The same for any program.
fn installed_in(program: &Path) -> Option<&Path> {
    let version = program.parent()?;
    let versions = version.parent()?;
    let is_version = versions.ends_with(VERSIONS) && version.join(ABOUT_VERSION).is_file();
    versions.parent().filter(|_| is_version)
}

fn usual_folder(set: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let home = || set("HOME").map(PathBuf::from).or_else(env::home_dir);
    if cfg!(windows) {
        Some(PathBuf::from(set("LOCALAPPDATA")?).join("Kedge"))
    } else if cfg!(target_os = "macos") {
        Some(home()?.join("Library/Application Support/Kedge"))
    } else {
        let data = match set("XDG_DATA_HOME").map(PathBuf::from) {
            // The specification says to ignore relative paths.
            Some(data) if data.is_absolute() => data,
            _ => home()?.join(".local/share"),
        };
        Some(data.join("kedge"))
    }
}

/// Other users have no business in there.
#[cfg(unix)]
fn create(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700).create(folder)
}

#[cfg(windows)]
fn create(folder: &Path) -> io::Result<()> {
    if folder.is_dir() {
        return Ok(());
    }
    if let Some(parent) = folder.parent().filter(|it| !it.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    match crate::windows::create_folder(folder) {
        // Another program was faster.
        Err(_) if folder.is_dir() => Ok(()),
        created => created,
    }
}

/// Windows answers with `\\?\C:\…`, which some programs don't understand.
pub fn without_prefix(path: PathBuf) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path;
    };
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') && rest.len() < 260 => rest.into(),
        _ => path,
    }
}

fn pipe_for(folder: &Path) -> PathBuf {
    if cfg!(windows) {
        let name = folder.to_string_lossy().to_lowercase();
        format!(r"\\.\pipe\kedge-{:016x}", hash(name.as_bytes())).into()
    } else {
        folder.join("host.sock")
    }
}

/// FNV-1a. Unlike the hash in `std`, it stays the same with every version of Rust, so a host and a
/// client that were built at different times agree on the name.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spelling_of_a_folder_leads_to_the_same_pipe() {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("Data");
        let place = Place::new(&folder).unwrap();

        assert_eq!(
            Place::new(&folder.join("..").join("Data")).unwrap(),
            place,
            "a detour"
        );
        if cfg!(windows) {
            let shouted = folder.to_string_lossy().to_uppercase();
            assert_eq!(Place::new(Path::new(&shouted)).unwrap(), place);
        }
        assert_ne!(
            Place::new(&base.path().join("Other")).unwrap().pipe,
            place.pipe
        );
    }

    #[test]
    fn an_installed_program_knows_its_folder() {
        let base = tempfile::tempdir().unwrap();
        let version = base.path().join("versions/0.1.0");
        fs::create_dir_all(&version).unwrap();
        let program = version.join("kedge");
        // Somebody has only called their folder like that.
        assert_eq!(installed_in(&program), None);
        fs::write(version.join(ABOUT_VERSION), "{}").unwrap();
        assert_eq!(installed_in(&program), Some(base.path()));
        // The folder of a release that somebody has unpacked.
        let unpacked = base.path().join("kedge-linux-x86_64");
        fs::create_dir(&unpacked).unwrap();
        fs::write(unpacked.join(ABOUT_VERSION), "{}").unwrap();
        assert_eq!(installed_in(&unpacked.join("kedge")), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_new_folder_only_belongs_to_its_user() {
        let base = tempfile::tempdir().unwrap();
        // Everyone could read what's in here.
        let grant = ["/grant", "*S-1-1-0:(OI)(CI)R"];
        let icacls = |folder: &Path, more: &[&str]| {
            let mut icacls = std::process::Command::new("icacls");
            let output = icacls.arg(folder).args(more).output().unwrap();
            assert!(output.status.success());
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        icacls(base.path(), &grant);
        let count = |rules: &str| rules.matches(":(").count();

        let long = "x".repeat(200);
        let folder = Place::new(&base.path().join("new").join(&long))
            .unwrap()
            .folder;

        // An ordinary folder has all rules of the one above it.
        let ordinary = base.path().join("ordinary");
        fs::create_dir(&ordinary).unwrap();
        assert!(count(&icacls(&ordinary, &[])) > 3);
        let rules = icacls(&folder, &[]);
        assert_eq!(count(&rules), 3, "{rules}");
        assert!(!rules.contains("(I)"), "nothing comes from above: {rules}");
        fs::write(folder.join("file"), "").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_others_can_open_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let base = tempfile::tempdir().unwrap();
        let place = Place::new(&base.path().join("data")).unwrap();
        assert_eq!(place.check(), Ok(()));

        for mode in [0o770, 0o755] {
            fs::set_permissions(&place.folder, fs::Permissions::from_mode(mode)).unwrap();
            assert!(place.check().is_err());
        }
    }

    #[test]
    fn everybody_sees_whether_there_is_a_service() {
        let base = tempfile::tempdir().unwrap();
        let place = Place::new(base.path()).unwrap();
        assert!(!place.has_service());
        let service = place.become_service().unwrap();
        assert!(service.is_some() && place.has_service());
        assert!(place.become_service().unwrap().is_none(), "one is enough");
        drop(service);
        assert!(!place.has_service());
    }

    #[test]
    fn long_and_network_paths_keep_their_prefix() {
        let plain = |text: &str| without_prefix(PathBuf::from(text));

        assert_eq!(plain(r"\\?\C:\data"), Path::new(r"C:\data"));
        assert_eq!(
            plain(r"\\?\UNC\server\share"),
            Path::new(r"\\?\UNC\server\share")
        );
        let long = format!(r"\\?\C:\{}", "x".repeat(300));
        assert_eq!(plain(&long), Path::new(&long));
    }
}
