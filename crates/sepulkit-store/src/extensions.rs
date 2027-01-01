//! Extensions on disk: every version that was ever live, what the user has decided, and the states.
//!
//! A version never changes once it's here. Only which one counts does. What an extension adds and
//! needs is JSON that this module doesn't look into.
//!
//! While a new version proves itself, this keeps what each state was before the version first
//! changed it. So [`Extensions::take_back`] can undo everything it has done.

use std::{
    path::Path,
    sync::{Mutex, MutexGuard, PoisonError},
};

use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use sepulkit_core::{id::SessionId, time::Timestamp};

use crate::{
    StoreError,
    disk::{Safety, begin, open_database, set_aside},
};

// Later versions may only add columns with a default value and tables.
const SCHEMA: &str = "
    PRAGMA application_id = 0x4b656465; -- Kede
    PRAGMA user_version = 1;
    CREATE TABLE extensions (
        name TEXT PRIMARY KEY,
        -- The version that counts, also while the extension is off.
        version INTEGER NOT NULL,
        -- Since when it does. Every change makes it later, so it's different for each `Term`.
        since INTEGER NOT NULL,
        -- Why it's off. Empty if the user wants it that way.
        off TEXT,
        -- What Sepulkit had to do about it, until somebody does something about that.
        trouble TEXT
    ) WITHOUT ROWID;
    CREATE TABLE versions (
        name TEXT NOT NULL,
        number INTEGER NOT NULL,
        created INTEGER NOT NULL,
        author TEXT NOT NULL,
        change TEXT NOT NULL,
        manifest TEXT NOT NULL,
        source TEXT NOT NULL,
        javascript TEXT NOT NULL,
        map TEXT NOT NULL,
        -- The version that it has replaced.
        follows INTEGER,
        -- Why it can't be used.
        broken TEXT,
        -- What it was checked with. After an update of Sepulkit, that's something else.
        checked TEXT NOT NULL,
        PRIMARY KEY (name, number)
    );
    CREATE TABLE states (
        name TEXT NOT NULL,
        -- Whose it is: a session by its ID, or something else by the name that the caller has for it.
        -- Empty for the one that all sessions share.
        session TEXT NOT NULL,
        -- Which version has saved it.
        version INTEGER NOT NULL,
        changed INTEGER NOT NULL,
        json TEXT NOT NULL,
        PRIMARY KEY (name, session)
    );
    CREATE TABLE states_before (
        name TEXT NOT NULL,
        session TEXT NOT NULL,
        version INTEGER,
        changed INTEGER,
        -- Missing if there was none.
        json TEXT,
        PRIMARY KEY (name, session)
    );
    -- What the agent of a session has been told about, see `Extensions::known`.
    CREATE TABLE known (
        session TEXT PRIMARY KEY,
        json TEXT NOT NULL
    );
";

/// The highest number that an extension had when it was removed. If there's another one with this
/// name later, it goes on from there, because agents may still know the old ones.
const REMOVED: &str = "
    CREATE TABLE IF NOT EXISTS removed (
        name TEXT PRIMARY KEY,
        newest INTEGER NOT NULL
    ) WITHOUT ROWID;
";

pub struct Extensions {
    db: Mutex<Connection>,
    safety: Safety,
    problem: Option<String>,
}

/// An extension and the version of it that counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub name: String,
    pub version: u32,
    /// The highest number there is.
    pub newest: u32,
    /// Since when this version counts.
    pub since: Timestamp,
    /// When it was published.
    pub created: Timestamp,
    pub author: String,
    /// Why it's off. Empty if the user wants it that way.
    pub off: Option<String>,
    /// What Sepulkit had to do about it, until somebody does something about that.
    pub trouble: Option<String>,
    pub manifest: String,
    /// See [`NewVersion::checked`].
    pub checked: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionInfo {
    pub number: u32,
    pub created: Timestamp,
    pub author: String,
    /// What it changes, in the author's words.
    pub change: String,
    pub manifest: String,
    pub follows: Option<u32>,
    /// Why it can't be used.
    pub broken: Option<String>,
    /// See [`NewVersion::checked`].
    pub checked: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Code {
    pub source: String,
    pub javascript: String,
    /// The source map.
    pub map: String,
}

#[derive(Clone, Debug)]
pub struct NewVersion<'a> {
    pub name: &'a str,
    pub author: &'a str,
    pub change: &'a str,
    pub manifest: &'a str,
    pub code: &'a Code,
    /// Names what it was checked with. With something else, it may not work any more.
    pub checked: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedState {
    /// See [`Extensions::state`].
    pub owner: String,
    /// Which version has saved it.
    pub version: u32,
    pub json: String,
}

/// A time in which a version counts. The same version can count again later, but that's another one.
/// Whoever runs it then has read the states anew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Term {
    pub version: u32,
    pub since: Timestamp,
}

/// What somebody has made of a state.
#[derive(Clone, Copy, Debug)]
pub struct Change<'a> {
    /// Whose state it is, see [`Extensions::state`].
    pub owner: &'a str,
    /// As it was before, if there was one.
    pub before: Option<&'a str>,
    pub after: &'a str,
}

/// How a state is saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Care {
    /// It's on the disk when this returns.
    Sync,
    /// It survives everything but a power cut. That's enough for a click, and much faster.
    Quick,
}

impl Extensions {
    /// Everything else in Sepulkit works without extensions. So whatever is wrong with the file, this
    /// only fails if nothing works any more.
    pub(crate) fn open(path: &Path, safety: Safety) -> Result<Self, StoreError> {
        let mut problem = None;
        let file = path.display();
        let opened = match open_checked(path, safety) {
            Err(StoreError::Damaged(damage)) => {
                tracing::error!(damage, "the file with the extensions is damaged");
                problem = Some(format!(
                    "{file} was damaged, so your extensions are gone. What's left of it is in \
                     {file}.damaged."
                ));
                set_aside(path)
                    .map_err(StoreError::from)
                    .and_then(|()| open_checked(path, safety))
            }
            opened => opened,
        };
        let db = opened.or_else(|error| {
            tracing::error!(%error, "the file with the extensions can't be used");
            problem = Some(format!(
                "Sepulkit runs without your extensions, because it can't use {file}: {error}"
            ));
            let db = Connection::open_in_memory()?;
            db.execute_batch(SCHEMA)?;
            db.execute_batch(REMOVED)?;
            Ok::<_, StoreError>(db)
        });
        Ok(Self {
            db: Mutex::new(db?),
            safety,
            problem,
        })
    }

    /// Why there are no extensions, although there were some. For the user.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        // A panic can't leave anything half done, because every change is a transaction.
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs a change that's on the disk when this returns.
    fn change<T>(
        &self,
        act: impl FnOnce(&Transaction) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        self.change_with(Care::Sync, act)
    }

    fn change_with<T>(
        &self,
        care: Care,
        act: impl FnOnce(&Transaction) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let mut db = self.db();
        if self.safety == Safety::PowerCut {
            db.execute_batch(match care {
                Care::Sync => "PRAGMA synchronous = FULL",
                Care::Quick => "PRAGMA synchronous = NORMAL",
            })?;
        }
        let tx = begin(&mut db)?;
        let done = act(&tx)?;
        tx.commit()?;
        Ok(done)
    }

    pub fn all(&self) -> Result<Vec<Installed>, StoreError> {
        let db = self.db();
        let mut statement = db.prepare_cached(&format!("{INSTALLED} ORDER BY e.name"))?;
        let rows = statement.query_map([], installed)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn get(&self, name: &str) -> Result<Option<Installed>, StoreError> {
        Ok(find(&self.db(), name)?)
    }

    /// The number that the next version gets.
    pub fn next_number(&self, name: &str) -> Result<u32, StoreError> {
        let newest = "SELECT max(newest) FROM (
                          SELECT max(number) AS newest FROM versions WHERE name = ?1
                          UNION ALL SELECT newest FROM removed WHERE name = ?1
                      )";
        let newest: Option<u32> = self.db().query_row(newest, [name], |row| row.get(0))?;
        Ok(newest.unwrap_or(0) + 1)
    }

    /// The newest one first.
    pub fn versions(&self, name: &str) -> Result<Vec<VersionInfo>, StoreError> {
        let db = self.db();
        let mut statement = db.prepare_cached(
            "SELECT number, created, author, change, manifest, follows, broken, checked
             FROM versions WHERE name = ?1 ORDER BY number DESC",
        )?;
        let rows = statement.query_map([name], |row| {
            Ok(VersionInfo {
                number: row.get(0)?,
                created: time(row, 1)?,
                author: row.get(2)?,
                change: row.get(3)?,
                manifest: row.get(4)?,
                follows: row.get(5)?,
                broken: row.get(6)?,
                checked: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn code(&self, name: &str, version: u32) -> Result<Option<Code>, StoreError> {
        let db = self.db();
        let mut statement = db.prepare_cached(
            "SELECT source, javascript, map FROM versions WHERE name = ?1 AND number = ?2",
        )?;
        let code = statement.query_row(params![name, version], |row| {
            Ok(Code {
                source: row.get(0)?,
                javascript: row.get(1)?,
                map: row.get(2)?,
            })
        });
        Ok(code.optional()?)
    }

    /// Adds a version and makes it the one that counts. Returns its number.
    ///
    /// `known` is the newest one that the author knew about. If there's another one by now, this
    /// changes nothing and returns `None`.
    pub fn publish(
        &self,
        new: &NewVersion,
        known: Option<u32>,
        now: Timestamp,
    ) -> Result<Option<u32>, StoreError> {
        self.change(|tx| {
            let before = find(tx, new.name)?;
            if before.as_ref().map(|it| it.newest) != known {
                return Ok(None);
            }
            let removed = || {
                let newest = "SELECT newest FROM removed WHERE name = ?1";
                let newest = tx.query_row(newest, [new.name], |row| row.get(0));
                newest.optional()
            };
            let last = match known {
                Some(known) => known,
                None => removed()?.unwrap_or(0),
            };
            let number = last + 1;
            let Code {
                source,
                javascript,
                map,
            } = new.code;
            tx.execute(
                "INSERT INTO versions (name, number, created, author, change, manifest, source,
                                       javascript, map, follows, checked)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    new.name,
                    number,
                    millis(now),
                    new.author,
                    new.change,
                    new.manifest,
                    source,
                    javascript,
                    map,
                    before.map(|it| it.version),
                    new.checked,
                ],
            )?;
            tx.execute(
                "INSERT INTO extensions (name, version, since) VALUES (?1, ?2, ?3)
                 ON CONFLICT (name) DO UPDATE
                 SET version = excluded.version, since = max(excluded.since, since + 1),
                     off = NULL, trouble = NULL",
                params![new.name, number, millis(now)],
            )?;
            forget_before(tx, new.name)?;
            Ok(Some(number))
        })
    }

    /// The user wants another version, or has switched the extension on or off. The states stay as
    /// they are.
    pub fn switch(
        &self,
        name: &str,
        version: u32,
        off: Option<&str>,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        self.change(|tx| {
            let is_other = "SELECT 1 FROM extensions WHERE name = ?1 AND version != ?2";
            let is_other = tx
                .prepare_cached(is_other)?
                .exists(params![name, version])?;
            tx.execute(
                "UPDATE extensions SET version = ?2, off = ?4, trouble = NULL,
                     since = CASE WHEN version = ?2 AND off IS NULL AND ?4 IS NULL THEN since
                             ELSE max(?3, since + 1) END
                 WHERE name = ?1",
                params![name, version, millis(now), off],
            )?;
            if is_other {
                forget_before(tx, name)?;
            }
            Ok(())
        })
    }

    /// Notes that the version that counts is broken, and goes on with another one. Without, the
    /// extension is off.
    ///
    /// With `undo`, the states become what they were before the version has changed them. This
    /// returns the ones that get lost by that. If another version counts by now, or the user has
    /// switched the extension off, it returns `None` and only the note is there.
    pub fn take_back(
        &self,
        name: &str,
        broken: u32,
        next: Option<u32>,
        undo: bool,
        trouble: &str,
        now: Timestamp,
    ) -> Result<Option<Vec<SavedState>>, StoreError> {
        self.change(|tx| {
            tx.execute(
                "UPDATE versions SET broken = ?3 WHERE name = ?1 AND number = ?2",
                params![name, broken, trouble],
            )?;
            let changed = tx.execute(
                "UPDATE extensions SET version = ?2, since = max(?3, since + 1), off = ?4,
                                       trouble = ?5
                 WHERE name = ?1 AND version = ?6 AND off IS NULL",
                params![
                    name,
                    next.unwrap_or(broken),
                    millis(now),
                    next.is_none().then_some(trouble),
                    trouble,
                    broken,
                ],
            )?;
            if changed == 0 {
                return Ok(None);
            }
            let mut lost = Vec::new();
            if undo {
                let mut statement = tx.prepare(
                    "SELECT s.session, s.version, s.json FROM states s
                     JOIN states_before b ON b.name = s.name AND b.session = s.session
                     WHERE s.name = ?1 AND s.json IS NOT b.json ORDER BY s.session",
                )?;
                let rows = statement.query_map([name], saved_state)?;
                lost = rows.collect::<rusqlite::Result<_>>()?;
                tx.execute(
                    "DELETE FROM states WHERE name = ?1
                     AND session IN (SELECT session FROM states_before WHERE name = ?1)",
                    [name],
                )?;
                tx.execute(
                    "INSERT INTO states (name, session, version, changed, json)
                     SELECT name, session, version, changed, json FROM states_before
                     WHERE name = ?1 AND json IS NOT NULL",
                    [name],
                )?;
            }
            forget_before(tx, name)?;
            Ok(Some(lost))
        })
    }

    /// A version still works after an update. See [`NewVersion::checked`].
    pub fn set_checked(&self, name: &str, version: u32, checked: &str) -> Result<(), StoreError> {
        self.change_with(Care::Quick, |tx| {
            tx.execute(
                "UPDATE versions SET checked = ?3 WHERE name = ?1 AND number = ?2",
                params![name, version, checked],
            )?;
            Ok(())
        })
    }

    /// Everything that can't be used: the name of the extension, its version, and why.
    pub fn broken(&self) -> Result<Vec<(String, u32, String)>, StoreError> {
        let db = self.db();
        let broken = "SELECT name, number, broken FROM versions WHERE broken IS NOT NULL";
        let mut statement = db.prepare(broken)?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A broken version was tried again, and doesn't work for another reason.
    pub fn set_broken(&self, name: &str, version: u32, why: &str) -> Result<(), StoreError> {
        self.change_with(Care::Quick, |tx| {
            tx.execute(
                "UPDATE versions SET broken = ?3 WHERE name = ?1 AND number = ?2",
                params![name, version, why],
            )?;
            Ok(())
        })
    }

    /// A broken version was tried again, and it works. See [`NewVersion::checked`].
    pub fn mend(&self, name: &str, version: u32, checked: &str) -> Result<(), StoreError> {
        self.change(|tx| {
            tx.execute(
                "UPDATE versions SET broken = NULL, checked = ?3 WHERE name = ?1 AND number = ?2",
                params![name, version, checked],
            )?;
            Ok(())
        })
    }

    /// Replaces the note about what Sepulkit had to do.
    pub fn set_trouble(&self, name: &str, trouble: &str) -> Result<(), StoreError> {
        self.change(|tx| {
            tx.execute(
                "UPDATE extensions SET trouble = ?2 WHERE name = ?1",
                params![name, trouble],
            )?;
            Ok(())
        })
    }

    /// Deletes an extension with all its versions and states.
    pub fn remove(&self, name: &str) -> Result<(), StoreError> {
        self.change(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO removed (name, newest)
                 SELECT name, max(number) FROM versions WHERE name = ?1 GROUP BY name",
                [name],
            )?;
            for table in ["extensions", "versions", "states", "states_before"] {
                tx.execute(&format!("DELETE FROM {table} WHERE name = ?1"), [name])?;
            }
            Ok(())
        })
    }

    /// The owner is a session by its ID, or anything else that the caller has a name for. Without a
    /// name, it's the state that all sessions share.
    pub fn state(&self, name: &str, owner: &str) -> Result<Option<SavedState>, StoreError> {
        let db = self.db();
        let mut statement = db.prepare_cached(
            "SELECT session, version, json FROM states WHERE name = ?1 AND session = ?2",
        )?;
        let state = statement.query_row([name, owner], saved_state);
        Ok(state.optional()?)
    }

    /// The state that all sessions share, and then those that have changed last.
    pub fn recent_states(&self, name: &str, most: u32) -> Result<Vec<SavedState>, StoreError> {
        let db = self.db();
        let mut statement = db.prepare_cached(
            "SELECT session, version, json FROM states WHERE name = ?1
             ORDER BY session != '', changed DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![name, most], saved_state)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Saves what a version has changed. Returns `false` and saves nothing if its term is over, because
    /// whoever counts by now has already read the states. The exception is an extension that's
    /// switched off: nobody runs it, so nobody else could take over the changes. Then it's enough that
    /// nobody has changed the same states since. The next one sees that an older version has saved them.
    ///
    /// With `undoable`, [`Extensions::take_back`] can restore what's there now.
    pub fn save_states(
        &self,
        name: &str,
        term: Term,
        changes: &[Change],
        undoable: bool,
        care: Care,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        let Term { version, since } = term;
        self.change_with(care, |tx| {
            let is_off = tx
                .prepare_cached(
                    "SELECT off IS NOT NULL FROM extensions
                     WHERE name = ?1 AND (version = ?2 AND since = ?3 OR off IS NOT NULL)",
                )?
                .query_row(params![name, version, millis(since)], |row| row.get(0))
                .optional()?;
            let Some(is_off) = is_off else {
                return Ok(false);
            };
            if is_off {
                for change in changes {
                    let there: Option<String> = tx
                        .prepare_cached("SELECT json FROM states WHERE name = ?1 AND session = ?2")?
                        .query_row(params![name, change.owner], |row| row.get(0))
                        .optional()?;
                    if there.as_deref() != change.before {
                        return Ok(false);
                    }
                }
            }
            for Change { owner, after, .. } in changes {
                if undoable {
                    // Only the first change of a version counts.
                    tx.prepare_cached(
                        "INSERT OR IGNORE INTO states_before (name, session, version, changed, json)
                         SELECT ?1, ?2, s.version, s.changed, s.json FROM (SELECT 1)
                         LEFT JOIN states s ON s.name = ?1 AND s.session = ?2",
                    )?
                    .execute([name, owner])?;
                }
                tx.prepare_cached(
                    "INSERT INTO states (name, session, version, changed, json)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (name, session) DO UPDATE
                     SET version = excluded.version, changed = excluded.changed,
                         json = excluded.json",
                )?
                .execute(params![name, owner, version, millis(now), after])?;
            }
            Ok(true)
        })
    }

    /// Whether some agent has been told something about extensions.
    pub fn is_known(&self) -> Result<bool, StoreError> {
        let is_known = "SELECT EXISTS (SELECT 1 FROM known)";
        Ok(self.db().query_row(is_known, [], |row| row.get(0))?)
    }

    /// Whatever [`Extensions::set_known`] has saved for this session.
    pub fn known(&self, session: SessionId) -> Result<Option<String>, StoreError> {
        let db = self.db();
        let mut statement = db.prepare_cached("SELECT json FROM known WHERE session = ?1")?;
        let known = statement.query_row([session.to_string()], |row| row.get(0));
        Ok(known.optional()?)
    }

    /// What the agent of a session has been told about extensions. If a power cut undoes this, it's
    /// told again.
    pub fn set_known(&self, session: SessionId, json: &str) -> Result<(), StoreError> {
        self.change_with(Care::Quick, |tx| {
            tx.execute(
                "INSERT INTO known (session, json) VALUES (?1, ?2)
                 ON CONFLICT (session) DO UPDATE SET json = excluded.json",
                params![session.to_string(), json],
            )?;
            Ok(())
        })
    }

    /// The session has been deleted.
    pub fn forget_session(&self, session: SessionId) -> Result<(), StoreError> {
        self.change(|tx| {
            for table in ["states", "states_before", "known"] {
                let statement = format!("DELETE FROM {table} WHERE session = ?1");
                tx.execute(&statement, [session.to_string()])?;
            }
            Ok(())
        })
    }
}

const INSTALLED: &str = "
    SELECT e.name, e.version, (SELECT max(number) FROM versions n WHERE n.name = e.name),
           e.since, e.off, e.trouble, v.manifest, v.created, v.author, v.checked
    FROM extensions e JOIN versions v ON v.name = e.name AND v.number = e.version";

fn installed(row: &Row) -> rusqlite::Result<Installed> {
    Ok(Installed {
        name: row.get(0)?,
        version: row.get(1)?,
        newest: row.get(2)?,
        since: time(row, 3)?,
        off: row.get(4)?,
        trouble: row.get(5)?,
        manifest: row.get(6)?,
        created: time(row, 7)?,
        author: row.get(8)?,
        checked: row.get(9)?,
    })
}

fn find(db: &Connection, name: &str) -> rusqlite::Result<Option<Installed>> {
    let mut statement = db.prepare_cached(&format!("{INSTALLED} WHERE e.name = ?1"))?;
    statement.query_row([name], installed).optional()
}

fn saved_state(row: &Row) -> rusqlite::Result<SavedState> {
    Ok(SavedState {
        owner: row.get(0)?,
        version: row.get(1)?,
        json: row.get(2)?,
    })
}

fn time(row: &Row, column: usize) -> rusqlite::Result<Timestamp> {
    let millis: i64 = row.get(column)?;
    Ok(Timestamp(millis.cast_unsigned()))
}

fn millis(time: Timestamp) -> i64 {
    time.0.cast_signed()
}

/// From now on, nobody can go back to what the states were before.
fn forget_before(tx: &Transaction, name: &str) -> Result<(), StoreError> {
    tx.execute("DELETE FROM states_before WHERE name = ?1", [name])?;
    Ok(())
}

fn open_checked(path: &Path, safety: Safety) -> Result<Connection, StoreError> {
    let mut db = open_database(path, true, safety)?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version == 0 {
        let tx = begin(&mut db)?;
        tx.execute_batch(SCHEMA)?;
        tx.commit()?;
    }
    db.execute_batch(REMOVED)?;
    let check: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if check != "ok" {
        return Err(StoreError::Damaged(check));
    }
    // If something is missing, it's better to know now.
    db.prepare(INSTALLED)?;
    db.prepare("SELECT session, version, changed, json, name FROM states")?;
    db.prepare("SELECT session, version, changed, json, name FROM states_before")?;
    db.prepare("SELECT session, json FROM known")?;
    db.prepare(
        "SELECT created, author, change, source, javascript, map, follows, broken FROM versions",
    )?;
    Ok(db)
}
