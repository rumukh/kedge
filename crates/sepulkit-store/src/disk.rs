//! Files, with other programs around that hold on to them for a moment.

use std::{
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use rusqlite::{
    Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior,
    backup::{Backup, StepResult},
    config::DbConfig,
};

use crate::StoreError;

/// How long a virus scanner or a backup may keep us from a file.
const PATIENCE: Duration = Duration::from_secs(3);
const PAUSE: Duration = Duration::from_millis(20);

/// Tries again for a while if something else is using the file.
pub(crate) fn retry<T>(mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let start = Instant::now();
    loop {
        match action() {
            Err(error) if is_in_use(&error) && start.elapsed() < PATIENCE => thread::sleep(PAUSE),
            result => return result,
        }
    }
}

fn is_in_use(error: &io::Error) -> bool {
    // On Windows, 32 and 33 mean that another program has the file open or locked. A file that is
    // just being deleted answers with "access denied".
    cfg!(windows)
        && (matches!(error.raw_os_error(), Some(32 | 33))
            || error.kind() == io::ErrorKind::PermissionDenied)
}

pub fn remove_folder(folder: &Path) -> io::Result<()> {
    if folder.exists() {
        retry(|| fs::remove_dir_all(folder))?;
    }
    Ok(())
}

/// Something that can't be deleted now.
#[derive(Debug)]
pub struct Obstacle {
    pub path: PathBuf,
    pub problem: io::Error,
}

/// Looks for something in this folder that can't be deleted now, for example because a program has it open. That may
/// only be for a moment, so this waits a little. If there's nothing, all of it can go. Otherwise, half of it would be
/// gone before [`remove_folder`] notices that. What's behind a link doesn't count, because it stays.
pub fn look_for_obstacle(folder: &Path) -> Result<(), Obstacle> {
    let start = Instant::now();
    loop {
        match look_once(folder) {
            Err(found) if is_in_use(&found.problem) && start.elapsed() < PATIENCE => {
                thread::sleep(PAUSE);
            }
            result => return result,
        }
    }
}

fn look_once(folder: &Path) -> Result<(), Obstacle> {
    let mut rest = vec![folder.to_owned()];
    while let Some(path) = rest.pop() {
        let looked = look_at(&path, folder).and_then(|is_folder| {
            let before = rest.len();
            if is_folder {
                for entry in fs::read_dir(&path)? {
                    rest.push(entry?.path());
                }
            }
            match rest.len() > before {
                true => can_take_from(&path),
                false => Ok(()),
            }
        });
        match looked {
            // Somebody else has just deleted it.
            Err(problem) if problem.kind() == io::ErrorKind::NotFound => {}
            Err(problem) => return Err(Obstacle { path, problem }),
            Ok(()) => {}
        }
    }
    Ok(())
}

/// Fails if this can't be deleted now. Returns whether it's a folder.
#[cfg(windows)]
fn look_at(path: &Path, _: &Path) -> io::Result<bool> {
    use std::os::windows::fs::OpenOptionsExt as _;

    const DELETE: u32 = 0x0001_0000;
    const WRITE: u32 = 2;
    const SHARE_ALL: u32 = 7;
    const ALSO_FOLDERS: u32 = 0x0200_0000;
    const LINKS_THEMSELVES: u32 = 0x0020_0000;
    const IN_USE: i32 = 32;
    let open = |access| {
        let mut options = OpenOptions::new();
        options.access_mode(access).share_mode(SHARE_ALL);
        options.custom_flags(ALSO_FOLDERS | LINKS_THEMSELVES);
        options.open(path)
    };
    let is_folder = open(DELETE)?.metadata()?.is_dir();
    // A program that runs can't be deleted either, or a library that's loaded. But Windows only says so to whoever wants
    // to write into it.
    match open(WRITE) {
        Err(problem) if !is_folder && problem.raw_os_error() == Some(IN_USE) => Err(problem),
        _ => Ok(is_folder),
    }
}

/// Fails if nothing in this folder can be deleted. On Windows, that depends on each file.
#[cfg(windows)]
fn can_take_from(_: &Path) -> io::Result<()> {
    Ok(())
}

/// The same. `top` is the folder that all of it is in.
#[cfg(unix)]
fn look_at(path: &Path, top: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;

    let (found, top) = (fs::symlink_metadata(path)?, fs::symlink_metadata(top)?);
    // Somebody may have mounted the folder of a server there, and all that would be deleted as well.
    if found.dev() != top.dev() {
        return Err(io::Error::other("it's on another disk"));
    }
    Ok(found.is_dir())
}

/// The same. It may be from a container, or from a tool that protects its cache.
#[cfg(unix)]
fn can_take_from(folder: &Path) -> io::Result<()> {
    use rustix::fs::{Access, access};

    Ok(access(folder, Access::WRITE_OK | Access::EXEC_OK)?)
}

/// Makes sure that new names in a folder survive a power cut. Windows has no such call, and NTFS
/// takes care of it.
pub(crate) fn sync_folder(folder: &Path) -> io::Result<()> {
    if cfg!(unix) {
        std::fs::File::open(folder)?.sync_all()?;
    }
    Ok(())
}

/// How long a change waits if something else has the file locked.
pub(crate) const LOCK_PATIENCE: Duration = Duration::from_secs(5);

/// What a saved change survives.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Safety {
    PowerCut,
    /// Not even that, because nobody waits for the disk. Only for simulations.
    None,
}

/// How a change is saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Care {
    /// It's on the disk when this returns.
    Sync,
    /// It survives everything but a power cut. That's enough for a click, and much faster. The next change of the same
    /// file with [`Care::Sync`] takes it along.
    Quick,
}

/// From now on, changes of this database are saved like this. Doesn't work in the middle of one.
pub(crate) fn set_care(db: &Connection, safety: Safety, care: Care) -> rusqlite::Result<()> {
    match (safety, care) {
        (Safety::None, _) => Ok(()),
        (Safety::PowerCut, Care::Sync) => db.execute_batch("PRAGMA synchronous = FULL"),
        (Safety::PowerCut, Care::Quick) => db.execute_batch("PRAGMA synchronous = NORMAL"),
    }
}

/// Whether somebody is waiting for the end of this process, see [`Store::leave_logs`](crate::Store::leave_logs).
#[derive(Clone, Default)]
pub(crate) struct Hurry(Arc<AtomicBool>);

impl Hurry {
    pub fn begin(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// For a database that's about to be closed.
    pub fn leave_log(&self, db: &Connection) {
        if self.0.load(Ordering::Relaxed)
            && let Err(error) = db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        {
            tracing::warn!(%error, "somebody has to wait until a database is tidied up");
        }
    }
}

/// Opens a database for writing.
///
/// If something else has the file locked at this moment, SQLite opens it read-only without saying
/// so, and only the first write fails. That counts as a failure here.
pub(crate) fn open_database(
    path: &Path,
    create: bool,
    safety: Safety,
) -> Result<Connection, StoreError> {
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if create {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let start = Instant::now();
    loop {
        match try_open(path, flags, safety) {
            // If somebody has deleted it in the meantime, waiting doesn't help.
            Err(StoreError::Disk(_)) if start.elapsed() < PATIENCE && (create || path.exists()) => {
                thread::sleep(PAUSE);
            }
            result => return result,
        }
    }
}

fn try_open(path: &Path, flags: OpenFlags, safety: Safety) -> Result<Connection, StoreError> {
    let db = Connection::open_with_flags(path, flags)?;
    if db.is_readonly("main")? {
        return Err(StoreError::Disk("the file can't be written".into()));
    }
    db.busy_timeout(LOCK_PATIENCE)?;
    // The small cache is for the many sessions that can be open at once. The system caches the
    // files anyway. What SQLite only needs for a moment stays in memory, because it would put it
    // into the user's temporary folder.
    db.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA cache_size = -500;
         PRAGMA temp_store = MEMORY;
         PRAGMA synchronous = FULL;
         PRAGMA fullfsync = ON;
         PRAGMA checkpoint_fullfsync = ON;
         PRAGMA trusted_schema = OFF;",
    )?;
    if safety == Safety::None {
        db.execute_batch("PRAGMA synchronous = OFF")?;
    }
    Ok(db)
}

const UNFINISHED: &str = "
    PRAGMA journal_mode = OFF;
    PRAGMA synchronous = OFF;
    PRAGMA cache_size = -4000;
    PRAGMA temp_store = MEMORY;
    PRAGMA trusted_schema = OFF;
";

/// Creates a database that nobody else knows yet. That's fast, because nothing in it is safe.
/// After a failure, only [`remove_database`] helps.
pub(crate) fn create_unfinished(path: &Path) -> Result<Connection, StoreError> {
    remove_database(path)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(path, flags)?;
    db.execute_batch(UNFINISHED)?;
    Ok(db)
}

/// Turns it into one like all others, still under its unfinished name.
pub(crate) fn close_unfinished(db: Connection) -> Result<(), StoreError> {
    db.execute_batch("PRAGMA journal_mode = WAL")?;
    db.close().map_err(|(_, error)| error.into())
}

/// Opens it once more, to go on.
pub(crate) fn open_unfinished(path: &Path) -> Result<Connection, StoreError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(path, flags)?;
    db.execute_batch(UNFINISHED)?;
    Ok(db)
}

/// Gives a complete database its name. If there's one already, that one gets the new content.
pub(crate) fn publish(unfinished: &Path, path: &Path, safety: Safety) -> Result<(), StoreError> {
    if path.exists() {
        match open_database(path, false, safety) {
            Ok(old) => return replace(unfinished, old),
            // Nobody can read it anyway.
            Err(StoreError::Damaged(_)) => remove_database(path)?,
            Err(error) => return Err(error),
        }
    } else {
        // If somebody has deleted it by hand, its log may still be there, and would count for the new one.
        remove_database(path)?;
    }
    if safety == Safety::PowerCut {
        let file = retry(|| OpenOptions::new().write(true).open(unfinished))?;
        file.sync_all()?;
    }
    retry(|| fs::rename(unfinished, path))?;
    if let Some(folder) = path.parent() {
        sync_folder(folder)?;
    }
    Ok(())
}

/// Writes everything into the database that's there, in one transaction. Others may be reading it,
/// and a file that's open can't be replaced by another one.
fn replace(unfinished: &Path, mut old: Connection) -> Result<(), StoreError> {
    let new = open_database(unfinished, false, Safety::None)?;
    // This writes all pages at once.
    let result = Backup::new(&new, &mut old)?.step(-1)?;
    if result != StepResult::Done {
        return Err(StoreError::Disk("someone else is writing to it".into()));
    }
    old.close().map_err(|(_, error)| error)?;
    new.close().map_err(|(_, error)| error)?;
    Ok(remove_database(unfinished)?)
}

/// The log goes first. Alone, it could be taken for the log of a new file with the same name.
pub(crate) fn remove_database(path: &Path) -> io::Result<()> {
    for suffix in ["-wal", "-shm", ""] {
        let file = with_suffix(path, suffix);
        match retry(|| fs::remove_file(&file)) {
            // Whoever has read it and closes it at this moment deletes the first two as well.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
    }
    Ok(())
}

/// Makes room for a new database. The damaged one gets another name.
pub(crate) fn set_aside(path: &Path) -> io::Result<()> {
    let to = with_suffix(path, ".damaged");
    for suffix in ["-wal", "-shm", ""] {
        let from = with_suffix(path, suffix);
        if from.exists() {
            retry(|| fs::rename(&from, with_suffix(&to, suffix)))?;
        }
    }
    Ok(())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

pub(crate) fn begin(db: &mut Connection) -> rusqlite::Result<Transaction<'_>> {
    db.transaction_with_behavior(TransactionBehavior::Immediate)
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        use rusqlite::Error;
        let is_damage = match &error {
            Error::SqliteFailure(failure, _) => matches!(
                failure.code,
                ErrorCode::DatabaseCorrupt
                    | ErrorCode::NotADatabase
                    // Our statements are fixed, so if one is wrong, the file has other tables.
                    | ErrorCode::Unknown
            ),
            Error::SqlInputError { .. }
            | Error::QueryReturnedNoRows
            | Error::FromSqlConversionFailure(..)
            | Error::IntegralValueOutOfRange(..)
            | Error::InvalidColumnType(..)
            | Error::Utf8Error(..) => true,
            _ => false,
        };
        if is_damage {
            Self::Damaged(error.to_string())
        } else {
            Self::Disk(error.to_string())
        }
    }
}

/// A column has something else in it than it should.
impl From<rusqlite::types::FromSqlError> for StoreError {
    fn from(error: rusqlite::types::FromSqlError) -> Self {
        Self::Damaged(error.to_string())
    }
}

impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        Self::Disk(error.to_string())
    }
}

/// To see what really gets to the disk.
#[cfg(test)]
pub(crate) mod testing {
    use sepulkit_core::{agent::Status, id::SessionId, time::Timestamp};

    use super::*;
    use crate::SessionInfo;

    /// How much there is in the log of a database. SQLite waits for the disk after it has written something there, and
    /// only then.
    pub fn written(path: &Path) -> u64 {
        fs::metadata(path.with_extension("db-wal")).map_or(0, |log| log.len())
    }

    /// Whether it does so after each change.
    pub fn is_careful(db: &Connection) -> bool {
        let level = db.query_row("PRAGMA synchronous", [], |row| row.get::<_, i64>(0));
        level.unwrap() == 2
    }

    pub fn info() -> SessionInfo {
        SessionInfo {
            id: SessionId::new(),
            title: String::new(),
            folder: "somewhere".into(),
            created: Timestamp(1),
            changed: Timestamp(1),
            status: Status::Idle,
            grants: Vec::new(),
            extra: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_goes_if_something_is_in_the_way() {
        let root = tempfile::tempdir().unwrap();
        let (folder, other) = (root.path().join("chat"), root.path().join("other"));
        for folder in [folder.join("deep/er"), other.clone()] {
            fs::create_dir_all(folder).unwrap();
        }
        let file = folder.join("deep/er/report.txt");
        for file in [file.clone(), other.join("mine.txt")] {
            fs::write(file, "text").unwrap();
        }
        let link = folder.join("link");
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt as _, symlink};

            symlink(&other, &link).unwrap();
            let protect = |folder: &Path, mode: u32| {
                fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
            };
            let inner = folder.join("deep/er");
            protect(&inner, 0o555);
            // Nothing keeps root from it.
            if let Err(found) = look_for_obstacle(&folder) {
                assert_eq!(found.path, inner);
            }
            protect(&inner, 0o755);
            fs::create_dir(inner.join("empty")).unwrap();
            protect(&inner.join("empty"), 0o555);
        }
        #[cfg(windows)]
        {
            use std::os::windows::{fs::OpenOptionsExt as _, process::CommandExt as _};
            let mut make = std::process::Command::new("cmd");
            make.raw_arg(format!(
                "/d /c mklink /J \"{}\" \"{}\"",
                link.display(),
                other.display()
            ));
            assert!(make.output().unwrap().status.success());

            // Others can read it, but nobody can delete it.
            let open = |path: &Path, share: u32| {
                let mut options = OpenOptions::new();
                options.read(true).share_mode(share);
                options.custom_flags(0x0200_0000).open(path).unwrap()
            };
            let held = open(&file, 3);
            let found = look_for_obstacle(&folder).unwrap_err();
            assert_eq!(found.path, file);
            drop(held);
            let program = folder.join("deep/ping.exe");
            fs::copy(r"C:\Windows\System32\ping.exe", &program).unwrap();
            let mut runs = std::process::Command::new(&program);
            runs.args(["-n", "60", "127.0.0.1"])
                .creation_flags(0x0800_0000);
            let mut runs = runs.stdout(std::process::Stdio::null()).spawn().unwrap();
            let found = look_for_obstacle(&folder).unwrap_err();
            assert_eq!(found.path, program);
            runs.kill().unwrap();
            runs.wait().unwrap();
            // Whoever only watches what changes in there isn't in the way.
            let _watched = open(&folder.join("deep"), 7);
            look_for_obstacle(&folder).unwrap();
        }
        look_for_obstacle(&folder).unwrap();
        assert!(file.exists());
        remove_folder(&folder).unwrap();
        assert!(!folder.exists());
        assert!(other.join("mine.txt").exists(), "only the link goes");
    }
}
