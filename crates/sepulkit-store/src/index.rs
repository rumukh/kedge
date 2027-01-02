//! The list of sessions.
//!
//! It answers two questions without opening every session: what the list should show, and which
//! sessions may have something left to do.
//!
//! A session is marked here before its file changes, and that mark is on the disk before the
//! change is. The mark goes away only after the file says that nothing is left to do. So a crash
//! can leave too many marks, but never too few. If the whole index is lost, every session counts
//! as marked until someone has looked at it.
//!
//! What's [saved quickly](Care::Quick) doesn't wait for the disk here either, because it never leaves anything to do.
//! So after a power cut, the list can say something else about such a value than the file, until somebody opens the
//! session.

use std::{collections::HashSet, path::Path};

use rusqlite::{Connection, params};
use sepulkit_core::id::SessionId;

use crate::{
    Care, SessionInfo, StoreError,
    disk::{Hurry, Safety, begin, open_database, set_aside, set_care},
    file::parse_session_id,
};

const SCHEMA: &str = "
    PRAGMA application_id = 0x4b656469; -- Kedi
    PRAGMA user_version = 1;
    CREATE TABLE sessions (
        id TEXT PRIMARY KEY,
        -- It may have something left to do, and what's here may be outdated. 2 if a power cut could undo this.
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

    /// Has to be called before the file changes, with the same care or more.
    pub fn mark(&mut self, id: SessionId, care: Care) -> Result<(), StoreError> {
        // If a row stays the same, SQLite writes nothing, and then it doesn't wait for the disk either. So these two
        // have to be different.
        let mark = match care {
            Care::Sync => 1,
            Care::Quick => 2,
        };
        let is_marked = self
            .db
            .prepare_cached(
                "SELECT 1 FROM sessions WHERE id = ?1 AND marked IN (1, ?2) AND damaged IS NULL",
            )?
            .exists(params![id.to_string(), mark])?;
        if is_marked {
            return Ok(());
        }
        set_care(&self.db, self.safety, care)?;
        self.db
            .prepare_cached(
                "INSERT INTO sessions (id, marked) VALUES (?1, ?2)
                 ON CONFLICT (id) DO UPDATE SET marked = excluded.marked, damaged = NULL",
            )?
            .execute(params![id.to_string(), mark])?;
        Ok(())
    }

    /// Has to be called after the file has changed. If a power cut undoes this, it also undoes
    /// the removal of the mark, so somebody will look into the file again.
    pub fn update(&mut self, info: &SessionInfo, marked: bool) -> Result<(), StoreError> {
        let json =
            serde_json::to_string(info).map_err(|error| StoreError::Disk(error.to_string()))?;
        set_care(&self.db, self.safety, Care::Quick)?;
        self.db
            .prepare_cached(
                "INSERT INTO sessions (id, marked, info) VALUES (?1, iif(?2, 2, 0), ?3)
                 ON CONFLICT (id) DO UPDATE
                 SET marked = iif(excluded.marked AND marked, marked, excluded.marked),
                     info = excluded.info, damaged = NULL",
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

    /// Right before it's closed.
    pub fn leave_log(&self, hurry: &Hurry) {
        hurry.leave_log(&self.db);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::testing::{info, is_careful, written};

    #[test]
    fn a_mark_is_written_again_if_a_power_cut_could_undo_it() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("index.db");
        let info = info();
        let files = HashSet::from([info.id]);
        let open = || Index::open(&path, &files, Safety::PowerCut).unwrap();
        let writes = |index: &mut Index, care| {
            let before = written(&path);
            index.mark(info.id, care).unwrap();
            let has_written = written(&path) > before;
            assert!(!has_written || is_careful(&index.db) == (care == Care::Sync));
            has_written
        };
        let mut index = open();
        index.update(&info, false).unwrap();
        assert!(writes(&mut index, Care::Quick));
        assert!(!writes(&mut index, Care::Quick));
        // There's still something to do. But that doesn't bring the mark to the disk.
        index.update(&info, true).unwrap();

        // Nor does a kill.
        let mut next = open();
        assert!(next.all().unwrap()[0].marked);
        assert!(writes(&mut next, Care::Sync));
        next.update(&info, true).unwrap();
        assert!(!writes(&mut next, Care::Sync));
        assert!(!writes(&mut next, Care::Quick));

        next.update(&info, false).unwrap();
        assert!(!next.all().unwrap()[0].marked);
        assert!(writes(&mut next, Care::Sync));
    }
}
