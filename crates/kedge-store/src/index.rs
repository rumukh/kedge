//! The list of sessions.
//!
//! It answers two questions without opening every session: what the list should show, and which
//! sessions may have something left to do.
//!
//! A session is marked here before its file changes, and that mark is on the disk before the
//! change is. The mark goes away only after the file says that nothing is left to do. So a crash
//! can leave too many marks, but never too few. If the whole index is lost, every session counts
//! as marked until someone has looked at it.

use std::{collections::HashSet, fs, path::Path};

use kedge_core::id::SessionId;
use rusqlite::{Connection, params};

use crate::{
    SessionInfo, StoreError,
    disk::{Safety, begin, open_database, retry},
    file::parse_session_id,
};

const SCHEMA: &str = "
    PRAGMA application_id = 0x4b656469; -- Kedi
    PRAGMA user_version = 1;
    CREATE TABLE sessions (
        id TEXT PRIMARY KEY,
        -- It may have something left to do, and what's here may be outdated.
        marked INTEGER NOT NULL,
        -- Unknown until someone has looked into the file.
        info TEXT,
        -- Why it can't be opened.
        damaged TEXT
    ) WITHOUT ROWID;
";

pub(crate) struct Index {
    db: Connection,
    safety: Safety,
}

pub(crate) struct Listing {
    pub id: SessionId,
    pub marked: bool,
    pub info: Option<SessionInfo>,
    pub damaged: Option<String>,
}

impl Index {
    /// Opens the index and brings it in line with the files that are really there.
    pub fn open(
        path: &Path,
        files: &HashSet<SessionId>,
        safety: Safety,
    ) -> Result<Self, StoreError> {
        let mut db = match open_checked(path, safety) {
            Err(StoreError::Damaged(problem)) => {
                tracing::warn!(problem, "the list of sessions is damaged and gets rebuilt");
                set_aside(path)?;
                open_checked(path, safety)?
            }
            result => result?,
        };
        let tx = begin(&mut db)?;
        let known: HashSet<SessionId> = tx
            .prepare("SELECT id FROM sessions")?
            .query_map([], |row| row.get::<_, String>(0))?
            .filter_map(|id| id.map(|id| parse_session_id(&id)).transpose())
            .collect::<rusqlite::Result<_>>()?;
        for id in files.difference(&known) {
            tx.execute(
                "INSERT INTO sessions (id, marked) VALUES (?1, 1)",
                [id.to_string()],
            )?;
        }
        for id in known.difference(files) {
            tx.execute("DELETE FROM sessions WHERE id = ?1", [id.to_string()])?;
        }
        tx.commit()?;
        Ok(Self { db, safety })
    }

    /// Has to be called before the file changes. It's on the disk when this returns.
    pub fn mark(&mut self, id: SessionId) -> Result<(), StoreError> {
        let is_marked = self
            .db
            .prepare_cached("SELECT 1 FROM sessions WHERE id = ?1 AND marked AND damaged IS NULL")?
            .exists([id.to_string()])?;
        if is_marked {
            return Ok(());
        }
        if self.safety == Safety::PowerCut {
            self.db.execute_batch("PRAGMA synchronous = FULL")?;
        }
        self.db
            .prepare_cached(
                "INSERT INTO sessions (id, marked) VALUES (?1, 1)
                 ON CONFLICT (id) DO UPDATE SET marked = 1, damaged = NULL",
            )?
            .execute([id.to_string()])?;
        Ok(())
    }

    /// Has to be called after the file has changed. If a power cut undoes this, it also undoes
    /// the removal of the mark, so somebody will look into the file again.
    pub fn update(&mut self, info: &SessionInfo, marked: bool) -> Result<(), StoreError> {
        let json =
            serde_json::to_string(info).map_err(|error| StoreError::Disk(error.to_string()))?;
        if self.safety == Safety::PowerCut {
            self.db.execute_batch("PRAGMA synchronous = NORMAL")?;
        }
        self.db
            .prepare_cached(
                "INSERT INTO sessions (id, marked, info) VALUES (?1, ?2, ?3)
                 ON CONFLICT (id) DO UPDATE
                 SET marked = excluded.marked, info = excluded.info, damaged = NULL",
            )?
            .execute(params![info.id.to_string(), marked, json])?;
        Ok(())
    }

    /// The session is set aside. Nobody has to look at it when the host starts.
    pub fn set_damaged(&mut self, id: SessionId, problem: &str) -> Result<(), StoreError> {
        self.db
            .execute(
                "INSERT INTO sessions (id, marked, damaged) VALUES (?1, 0, ?2)
                 ON CONFLICT (id) DO UPDATE SET marked = 0, damaged = excluded.damaged",
                params![id.to_string(), problem],
            )
            .map(drop)
            .map_err(StoreError::from)
    }

    pub fn remove(&mut self, id: SessionId) -> Result<(), StoreError> {
        self.db
            .execute("DELETE FROM sessions WHERE id = ?1", [id.to_string()])
            .map(drop)
            .map_err(StoreError::from)
    }

    pub fn all(&self) -> Result<Vec<Listing>, StoreError> {
        let mut statement = self
            .db
            .prepare_cached("SELECT id, marked, info, damaged FROM sessions")?;
        let rows = statement.query_map([], |row| {
            let id: String = row.get(0)?;
            let info: Option<String> = row.get(2)?;
            Ok((id, row.get(1)?, info, row.get(3)?))
        })?;
        let mut listings = Vec::new();
        for row in rows {
            let (id, marked, info, damaged) = row?;
            let Some(id) = parse_session_id(&id) else {
                continue;
            };
            listings.push(Listing {
                id,
                marked,
                // If a newer version wrote something we can't read, look into the file.
                info: info.and_then(|json| serde_json::from_str(&json).ok()),
                damaged,
            });
        }
        Ok(listings)
    }
}

fn open_checked(path: &Path, safety: Safety) -> Result<Connection, StoreError> {
    let mut db = open_database(path, true, safety)?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version == 0 {
        let tx = begin(&mut db)?;
        tx.execute_batch(SCHEMA)?;
        tx.commit()?;
    }
    // Everything in it, because a small damage could hide a session with unfinished work.
    let check: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if check != "ok" {
        return Err(StoreError::Damaged(check));
    }
    db.query_row(
        "SELECT count(id) + count(marked) + count(info) + count(damaged) FROM sessions",
        [],
        |_| Ok(()),
    )?;
    Ok(db)
}

fn set_aside(path: &Path) -> Result<(), StoreError> {
    for suffix in ["-wal", "-shm", ""] {
        let mut from = path.as_os_str().to_owned();
        from.push(suffix);
        let mut to = path.as_os_str().to_owned();
        to.push(".damaged");
        to.push(suffix);
        if Path::new(&from).exists() {
            retry(|| fs::rename(&from, &to))?;
        }
    }
    Ok(())
}
