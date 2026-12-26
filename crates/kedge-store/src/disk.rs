//! Files, with other programs around that hold on to them for a moment.

use std::{
    io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

use rusqlite::{Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior};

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
            Err(StoreError::Disk(_)) if start.elapsed() < PATIENCE => thread::sleep(PAUSE),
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
    // files anyway.
    db.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA cache_size = -500;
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
