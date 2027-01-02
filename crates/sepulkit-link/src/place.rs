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

use same_file::Handle;
use serde_json::Value;

#[cfg(windows)]
use crate::windows::Access;

/// What the user can set, in the folder of the host.
pub const SETTINGS: &str = "settings.json";

/// A host keeps this locked for as long as it lives. The file stays when it ends.
const LOCK: &str = "lock";

/// Locked by whoever starts the hosts here.
const SERVICE: &str = "service.lock";

/// Has a folder for each version of Sepulkit.
pub const VERSIONS: &str = "versions";

/// On Windows, the host of the version that runs has a second name in there.
pub const HOST_FOLDER: &str = "host";

/// What models cost at companies that don't say it themselves, as of today.
pub const PRICES: &str = "prices.json";

/// What agents have thrown away.
const SAVED: &str = "saved";

/// See [`Place::saved`].
pub fn saved_in(folder: &Path) -> PathBuf {
    folder.join(SAVED)
}

/// Has the caches and temporary files of each folder that the user doesn't trust. Only programs from there may write in
/// it.
pub const STRANGERS: &str = "strangers";

/// Has the PowerShell for them, if there's no other one that can be locked in.
pub const POWERSHELL: &str = "powershell";

/// What's known about a version, in its folder.
pub const ABOUT_VERSION: &str = "version.json";

/// The folder with those of all chats: sessions that aren't about a project.
pub const CHATS: &str = "chats";

/// In this folder, an empty file has the name of each folder in [`CHATS`] that has to go, until it's gone. If the host
/// dies before that, the next one goes on with it.
pub const LEAVING: &str = "leaving";

/// The folder for what an agent is just changing in several files at once. The next host finishes it if this one dies.
pub const CHANGES: &str = "changes";

/// Something of Sepulkit in its folder. Whatever is written there has to be in one of the two lists
/// below. Agents can't change it without a question, and it's gone when Sepulkit is removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Own {
    /// Nothing but a file with this name, such as a lock.
    File(&'static str),
    /// Also stands for what's written next to it, see [`Own::names`].
    Content(&'static str),
    /// With everything in it.
    Folder(&'static str),
}

/// What the programs need. If all of it is gone, the next installation brings it back.
pub const PROGRAMS: [Own; 18] = [
    Own::Folder("bin"),
    Own::Folder(CHANGES),
    Own::Folder("copilot/runtime"),
    Own::Folder(HOST_FOLDER),
    Own::File("host.sock"),
    Own::File("host.sock-desktop"),
    Own::File("host.sock-next"),
    Own::File("host.sock-supervisor"),
    Own::File(LOCK),
    Own::Folder("logs"),
    Own::Folder("playwright"),
    Own::Folder(POWERSHELL),
    Own::Content(PRICES),
    Own::File("room"),
    Own::File(SERVICE),
    Own::Folder(STRANGERS),
    Own::Folder("temp"),
    Own::Folder(VERSIONS),
];

/// What belongs to the user: everything they've done, wanted and allowed.
pub const DATA: [Own; 27] = [
    Own::Content("automations.json"),
    Own::Folder("blobs"),
    Own::Folder("branches"),
    Own::Folder(CHATS),
    Own::Content("cli-history.txt"),
    Own::Folder("copilot"),
    Own::Folder("desktop"),
    Own::Content("device-key"),
    Own::Content("devices.json"),
    Own::Content("extension-secrets.json"),
    Own::Folder("extension-states"),
    Own::Content("extensions.db"),
    Own::Content("host.json"),
    Own::Folder("import"),
    Own::Content("index.db"),
    Own::Folder(LEAVING),
    Own::Folder("looks"),
    Own::Content("remote-hosts.json"),
    Own::Content("said.db"),
    Own::Folder(SAVED),
    Own::Folder("scratch"),
    Own::Folder("sessions"),
    Own::Content(SETTINGS),
    Own::Folder("sign-ins"),
    Own::Content("source-keys.json"),
    Own::Folder("unfinished"),
    Own::Content("websocket-key"),
];

impl Own {
    /// Its name, and those of what's written next to it: the log of a database, a new content that
    /// isn't in its place yet, or an old one that nobody could read.
    pub fn names(&self) -> Vec<String> {
        let name = match self {
            Self::Content(name) => *name,
            Self::File(name) | Self::Folder(name) => return vec![(*name).to_owned()],
        };
        let stem = name.split('.').next().unwrap_or(name);
        let logs = ["", "-wal", "-shm", "-journal"];
        let behind = ["", ".damaged"].iter();
        let behind = behind.flat_map(|end| logs.map(|log| format!("{name}{end}{log}")));
        let instead = ["new", "lock", "damaged", "damaged.json"];
        behind
            .chain(instead.map(|end| format!("{stem}.{end}")))
            .collect()
    }

    /// Whether something with this name belongs to it.
    pub fn is(&self, name: &str) -> bool {
        self.names().iter().any(|own| own == name) || self.is_unfinished(name)
    }

    /// Before a file gets its name for the first time, it has another one, see
    /// [`create`](crate::save::create). That stays if the program is killed in this moment.
    fn is_unfinished(&self, name: &str) -> bool {
        let Self::Content(own) = self else {
            return false;
        };
        let mut parts = name.split('.');
        let (stem, mark, end) = (parts.next(), parts.next(), parts.next());
        let is_mark =
            |mark: &str| mark.len() == 32 && mark.bytes().all(|it| it.is_ascii_hexdigit());
        stem == own.split('.').next()
            && mark.is_some_and(is_mark)
            && end == Some("new")
            && parts.next().is_none()
    }
}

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
    /// `SEPULKIT_FOLDER` and `SEPULKIT_PIPE` count more than both.
    pub fn from_env() -> io::Result<Place> {
        Self::from_variables(|name| env::var_os(name))
    }

    /// The same if the environment was this one.
    pub fn from_variables(get: impl Fn(&str) -> Option<OsString>) -> io::Result<Place> {
        let set = |name: &str| get(name).filter(|value| !value.is_empty());
        let folder: Option<PathBuf> = set("SEPULKIT_FOLDER").map(Into::into);
        let folder = folder.or_else(own_folder).or_else(|| usual_folder(set));
        let folder = folder.ok_or_else(|| {
            io::Error::other(
                "There's no home folder for Sepulkit's data. Set SEPULKIT_FOLDER to a folder.",
            )
        })?;
        let mut place = Place::new(&folder)?;
        if let Some(pipe) = set("SEPULKIT_PIPE") {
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

    /// What agents have thrown away, for some days.
    pub fn saved(&self) -> PathBuf {
        saved_in(&self.folder)
    }

    /// Whether it's the folder that Sepulkit has if nobody wants another one, such as a test.
    pub fn is_usual(&self) -> bool {
        usual_folder(variable).is_some_and(|usual| self.is_at(&usual))
    }

    fn is_at(&self, path: &Path) -> bool {
        fs::canonicalize(path).is_ok_and(|path| without_prefix(path) == self.folder)
    }

    /// Where people look for the folder if there's only a link to it, because it's on another disk,
    /// for example.
    pub fn links(&self) -> Vec<PathBuf> {
        let names = variable("SEPULKIT_FOLDER").map(PathBuf::from);
        let names = names.into_iter().chain(usual_folder(variable));
        // The same goes for the junctions of Windows.
        let is_link = |path: &PathBuf| fs::symlink_metadata(path).is_ok_and(|it| it.is_symlink());
        names
            .filter(|path| is_link(path) && self.is_at(path))
            .collect()
    }

    /// Whether a host may run here. Ask this before anything is written into the folder. The error
    /// is for the user.
    pub fn check(&self) -> Result<(), String> {
        self.check_access()?;
        if is_administrator() && !self.allows_administrator() {
            return Err(format!(
                "Sepulkit doesn't run as administrator, because its agents could then change \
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

    /// New folders and empty ones get the right rules, see [`create`]. All others have those of the
    /// folder above them, and that's often open to everybody. If there has been a host before, it has to
    /// go on, or an update would take all sessions away.
    #[cfg(windows)]
    fn check_access(&self) -> Result<(), String> {
        let access = crate::windows::access(&self.folder);
        if self.had_host() || !matches!(access, Ok(Access::Open)) {
            return Ok(());
        }
        Err(format!(
            "Other users can open {}. Choose a folder that's new or empty.",
            self.folder.display()
        ))
    }

    /// Whether other users may be able to read or change what's in here. Elsewhere, no host runs then.
    pub fn may_be_open(&self) -> bool {
        #[cfg(windows)]
        return crate::windows::access(&self.folder).is_ok_and(|it| it != Access::Closed);
        #[cfg(not(windows))]
        false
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
        lock(&self.folder.join(SERVICE))
    }

    /// Keeps all supervisors and hosts away for as long as the result lives. `None` if there's one.
    pub fn occupy(&self) -> io::Result<Option<[fs::File; 2]>> {
        let Some(service) = self.become_service()? else {
            return Ok(None);
        };
        let host = lock(&self.folder.join(LOCK))?;
        Ok(host.map(|host| [service, host]))
    }

    /// The files that keep others away. If they go, they have to go last and in this order: as soon
    /// as the second one is gone, somebody else can start.
    pub fn locks(&self) -> [PathBuf; 2] {
        [LOCK, SERVICE].map(|name| self.folder.join(name))
    }

    /// Whether somebody starts hosts whenever there's none.
    pub fn has_service(&self) -> bool {
        let file = fs::File::open(self.folder.join(SERVICE));
        file.is_ok_and(|file| matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)))
    }

    /// Whether there has ever been a host here.
    pub fn had_host(&self) -> bool {
        self.folder.join(LOCK).exists()
    }

    /// Waits until no host uses the folder. Returns false if that takes too long. Blocks.
    pub fn wait_until_unused(&self, patience: Duration) -> io::Result<bool> {
        let lock = match fs::File::open(self.folder.join(LOCK)) {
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

/// `None` if somebody else has locked it.
fn lock(path: &Path) -> io::Result<Option<fs::File>> {
    let (mut locked, mut denied) = (0, 0);
    loop {
        let file = match fs::File::create(path) {
            // Windows says that about a file that's just being deleted.
            Err(error) if is_denied(&error) && cfg!(windows) && denied < 50 => {
                denied += 1;
                thread::sleep(Duration::from_millis(10));
                continue;
            }
            file => file?,
        };
        match file.try_lock() {
            Ok(()) => locked += 1,
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        }
        // Whoever removes Sepulkit deletes the file and lets go of it then. Others would make a new one,
        // and not see this lock. A strange file system may always say no, so this has an end.
        if locked == 3 || is_at(&file, path) {
            return Ok(Some(file));
        }
    }
}

fn is_denied(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied
}

/// Whether this file is still the one with this path.
fn is_at(file: &fs::File, path: &Path) -> bool {
    let own = file.try_clone().and_then(Handle::from_file);
    match (own, Handle::from_path(path)) {
        (Ok(own), Ok(there)) => own == there,
        (_, Err(error)) => error.kind() != io::ErrorKind::NotFound && !is_denied(&error),
        _ => true,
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

/// The folder of the Sepulkit that this program is a part of. `None` if it isn't installed.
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

fn variable(name: &str) -> Option<OsString> {
    env::var_os(name).filter(|value| !value.is_empty())
}

fn usual_folder(set: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let home = || set("HOME").map(PathBuf::from).or_else(env::home_dir);
    if cfg!(windows) {
        Some(PathBuf::from(set("LOCALAPPDATA")?).join("Sepulkit"))
    } else if cfg!(target_os = "macos") {
        Some(home()?.join("Library/Application Support/Sepulkit"))
    } else {
        let data = match set("XDG_DATA_HOME").map(PathBuf::from) {
            // The specification says to ignore relative paths.
            Some(data) if data.is_absolute() => data,
            _ => home()?.join(".local/share"),
        };
        Some(data.join("sepulkit"))
    }
}

/// Makes Sepulkit's folder if there's none. Other users have no business in there.
#[cfg(unix)]
pub fn create(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700).create(folder)
}

/// Makes Sepulkit's folder if there's none. Other users have no business in there.
#[cfg(windows)]
pub fn create(folder: &Path) -> io::Result<()> {
    if folder.is_dir() {
        // Somebody has made it for this. If it can't be changed, `check` finds out.
        let is_empty = fs::read_dir(folder).is_ok_and(|mut inside| inside.next().is_none());
        if is_empty && matches!(crate::windows::access(folder), Ok(Access::Open)) {
            let _ = crate::windows::close_folder(&fs::canonicalize(folder)?);
        }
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

/// Whether nobody else can open this folder. If the disk has no rules for that, everybody can.
pub fn is_private(folder: &Path) -> bool {
    #[cfg(windows)]
    return matches!(crate::windows::access(folder), Ok(Access::Closed));
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let user = rustix::process::geteuid().as_raw();
        fs::metadata(folder).is_ok_and(|it| it.uid() == user && it.mode() & 0o077 == 0)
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
        format!(r"\\.\pipe\sepulkit-{:016x}", hash(name.as_bytes())).into()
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
        let program = version.join("sepulkit");
        // Somebody has only called their folder like that.
        assert_eq!(installed_in(&program), None);
        fs::write(version.join(ABOUT_VERSION), "{}").unwrap();
        assert_eq!(installed_in(&program), Some(base.path()));
        // The folder of a release that somebody has unpacked.
        let unpacked = base.path().join("sepulkit-linux-x86_64");
        fs::create_dir(&unpacked).unwrap();
        fs::write(unpacked.join(ABOUT_VERSION), "{}").unwrap();
        assert_eq!(installed_in(&unpacked.join("sepulkit")), None);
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

    #[cfg(windows)]
    #[test]
    fn a_folder_that_others_can_open_is_closed_or_refused() {
        let base = tempfile::tempdir().unwrap();
        let open = |name: &str| {
            let folder = base.path().join(name);
            fs::create_dir(&folder).unwrap();
            let mut icacls = std::process::Command::new("icacls");
            let output = icacls.arg(&folder).args(["/grant", "*S-1-5-11:(OI)(CI)M"]);
            assert!(output.output().unwrap().status.success());
            folder
        };
        let empty = Place::new(&open("empty")).unwrap();
        assert!(!empty.may_be_open());
        assert_eq!(empty.check_access(), Ok(()));
        fs::write(empty.folder.join("file"), "").unwrap();

        // It counts what a link leads to.
        let (real, link) = (open("real"), base.path().join("link"));
        let mut mklink = std::process::Command::new("cmd");
        let mklink = mklink.args(["/c", "mklink", "/j"]).arg(&link).arg(&real);
        assert!(mklink.output().unwrap().status.success());
        let linked = Place::new(&link).unwrap();
        assert!(!linked.may_be_open());
        assert_eq!(linked.check_access(), Ok(()));

        let used = open("used");
        fs::write(used.join("file"), "").unwrap();
        let used = Place::new(&used).unwrap();
        assert!(used.may_be_open());
        assert!(used.check_access().unwrap_err().contains("Other users"));
        // Whoever has their sessions in there keeps them.
        fs::write(used.folder.join(LOCK), "").unwrap();
        assert_eq!(used.check_access(), Ok(()));
        assert!(used.may_be_open());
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

    /// A folder can have something in it that only sounds like Sepulkit.
    #[test]
    fn only_what_sepulkit_writes_is_its_own() {
        let is_own = |name: &str| PROGRAMS.iter().chain(&DATA).any(|own| own.is(name));
        for name in [
            "bin",
            "devices.damaged.json",
            "device-key",
            "device-key.0123456789abcdef0123456789abcdef.new",
            "host.json",
            "host.new",
            "index.db",
            "index.db-wal",
            "index.db.damaged-shm",
            "remote-hosts.lock",
            "sessions",
        ] {
            assert!(is_own(name), "{name}");
        }
        for name in [
            "desktop.ini",
            "device-key.pub",
            "import.csv",
            "index.html",
            "room.json",
            "sessions.zip",
            "settings.xml",
            "versions.txt",
        ] {
            assert!(!is_own(name), "{name}");
        }
    }

    #[test]
    fn whoever_occupies_the_folder_keeps_the_others_away() {
        let base = tempfile::tempdir().unwrap();
        let place = Place::new(base.path()).unwrap();
        let locks = place.occupy().unwrap();
        assert!(locks.is_some() && place.has_service());
        assert!(place.become_service().unwrap().is_none());
        assert!(!place.wait_until_unused(Duration::ZERO).unwrap());
        drop(locks);
        // One of the two is enough to know that somebody is there.
        let service = place.become_service().unwrap();
        assert!(place.occupy().unwrap().is_none());
        drop(service);
        let host = fs::File::create(base.path().join(LOCK)).unwrap();
        host.lock().unwrap();
        assert!(place.occupy().unwrap().is_none());
        assert!(!place.has_service(), "it lets go again");
    }

    /// Somebody has removed Sepulkit between the two steps.
    #[test]
    fn a_lock_on_a_deleted_file_isnt_one() {
        let base = tempfile::tempdir().unwrap();
        let place = Place::new(base.path()).unwrap();
        let [_, path] = place.locks();
        let file = fs::File::create(&path).unwrap();
        file.try_lock().unwrap();
        assert!(is_at(&file, &path));
        fs::remove_file(&path).unwrap();
        assert!(!is_at(&file, &path));
        let next = place.become_service().unwrap().unwrap();
        assert!(!is_at(&file, &path) && is_at(&next, &path));
        assert!(place.become_service().unwrap().is_none());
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
