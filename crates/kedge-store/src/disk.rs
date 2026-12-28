//! Files, with other programs around that hold on to them for a moment.

use std::{
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use rusqlite::{
    Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior,
    backup::{Backup, StepResult},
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

/// Makes sure that new names in a folder survive a power cut. Windows has no such call, and NTFS
/// takes care of it.
pub(crate) fn sync_folder(folder: &Path) -> io::Result<()> {
    if cfg!(unix) {
        std::fs::File::open(folder)?.sync_all()?;
    }
    Ok(())
}

/// What a saved change survives.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Safety {
    PowerCut,
    /// Not even that, because nobody waits for the disk. Only for simulations.
    None,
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
    db.busy_timeout(Duration::from_secs(5))?;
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
