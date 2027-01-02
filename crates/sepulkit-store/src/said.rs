//! A copy of what was said in all sessions, so that somebody can find it.
//!
//! Everything in here is somewhere else as well, in the files of the sessions or in those of another program.
//! So nobody waits for the disk, and if the file is damaged, it goes and is written again. Nobody keeps the
//! damaged one: it may have texts from sessions that the user deletes later.
//!
//! What's in here goes [together with its session](crate::Store::delete). If that didn't work, somebody has to
//! [forget](Said::forget) it later, and compare what's [there](Said::marks) with the sessions for that.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Mutex, PoisonError},
};

use rusqlite::{Connection, OptionalExtension, params};
use sepulkit_core::{id::SessionId, time::Timestamp};

use crate::{
    StoreError,
    disk::{Hurry, Safety, begin, open_database, remove_database},
    file::parse_session_id,
};

const VERSION: i64 = 1;

const SCHEMA: &str = "
    PRAGMA application_id = 0x4b656473; -- Keds
    PRAGMA user_version = 1;
    CREATE TABLE sources (
        number INTEGER PRIMARY KEY,
        session TEXT NOT NULL UNIQUE,
        -- See [`News::mark`] and [`News::state`].
        mark TEXT NOT NULL,
        state TEXT NOT NULL
    );
    CREATE TABLE texts (
        id INTEGER PRIMARY KEY,
        source INTEGER NOT NULL,
        branch TEXT,
        turn TEXT NOT NULL,
        part TEXT,
        at INTEGER NOT NULL,
        who INTEGER NOT NULL,
        text TEXT NOT NULL
    );
    CREATE INDEX of_source ON texts (source);
";

/// Any thread can use it, one after the other.
pub struct Said {
    path: PathBuf,
    safety: Safety,
    /// `None` until somebody needs it.
    db: Mutex<Option<Connection>>,
}

/// A prompt, a text of an answer, or what the user has said to a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaidText {
    pub at: Timestamp,
    pub who: Speaker,
    /// The sub-agent in whose chat it is. `None` for the one of the session itself.
    pub branch: Option<SessionId>,
    /// What clients call the turn, and the part of the answer or the call. Without a part, it's the prompt.
    pub turn: String,
    pub part: Option<String>,
    pub text: String,
}

/// The same without its words. That's enough to choose among many.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaidHead {
    pub at: Timestamp,
    pub who: Speaker,
    /// It's in the chat of a sub-agent.
    pub is_in_branch: bool,
}

impl SaidText {
    pub fn head(&self) -> SaidHead {
        SaidHead {
            at: self.at,
            who: self.who,
            is_in_branch: self.branch.is_some(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speaker {
    User,
    /// Whoever else has written a prompt, such as another agent or an automation.
    Other,
    /// The agent of the chat.
    Agent,
}

/// What somebody has found in a session since the last time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct News {
    /// It's everything, so what was there before goes.
    pub is_all: bool,
    pub texts: Vec<SaidText>,
    /// Up to where they've read. It's short, and if it isn't what it would be now, there may be more.
    pub mark: String,
    /// What they need to go on from there.
    pub state: String,
}

impl Said {
    pub(crate) fn new(path: PathBuf, safety: Safety) -> Self {
        Self {
            path,
            safety,
            db: Mutex::default(),
        }
    }

    /// After [`StoreError::Damaged`], there's nothing in here any more.
    fn with<T>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        // If somebody has crashed in the middle of a change, SQLite has taken it back.
        let mut db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        let open = match db.take() {
            Some(open) => Ok(open),
            None => self.open(),
        };
        let result = open.and_then(|open| work(db.insert(open)));
        if let Err(StoreError::Damaged(problem)) = &result {
            tracing::warn!(problem, "the copy of what was said is damaged");
            *db = None;
            remove_database(&self.path)?;
        }
        result
    }

    fn open(&self) -> Result<Connection, StoreError> {
        match open_checked(self) {
            Err(StoreError::Damaged(problem)) => {
                tracing::warn!(problem, "the copy of what was said is written again");
                remove_database(&self.path)?;
                open_checked(self)
            }
            result => result,
        }
    }

    /// Right before it's closed.
    pub(crate) fn leave_log(&mut self, hurry: &Hurry) {
        let db = self.db.get_mut().unwrap_or_else(PoisonError::into_inner);
        if let Some(db) = db {
            hurry.leave_log(db);
        }
    }

    /// All sessions that are in here, and the [marks](News::mark) of whoever has read them.
    pub fn marks(&self) -> Result<HashMap<SessionId, String>, StoreError> {
        self.with(|db| {
            let mut statement = db.prepare_cached("SELECT session, mark FROM sources")?;
            let mut rows = statement.query([])?;
            let mut marks = HashMap::new();
            while let Some(row) = rows.next()? {
                if let Some(session) = parse_session_id(row.get_ref(0)?.as_str()?) {
                    marks.insert(session, row.get(1)?);
                }
            }
            Ok(marks)
        })
    }

    /// See [`News::state`]. `None` if this session isn't in here.
    pub fn state(&self, session: SessionId) -> Result<Option<String>, StoreError> {
        self.with(|db| {
            let mut statement =
                db.prepare_cached("SELECT state FROM sources WHERE session = ?1")?;
            let state = statement.query_row([session.to_string()], |row| row.get(0));
            Ok(state.optional()?)
        })
    }

    /// Adds what's new, all of it or nothing. Returns the number that each text has from now on.
    ///
    /// `is_there` is asked when nobody can delete anything from here at the same time. If it says that the
    /// session is gone, nothing happens, and the result is `None`.
    pub fn add(
        &self,
        session: SessionId,
        news: &News,
        is_there: impl FnOnce() -> bool,
    ) -> Result<Option<Vec<i64>>, StoreError> {
        self.with(|db| {
            if !is_there() {
                return Ok(None);
            }
            let tx = begin(db)?;
            let source: i64 = tx
                .prepare_cached(
                    "INSERT INTO sources (session, mark, state) VALUES (?1, ?2, ?3)
                     ON CONFLICT (session) DO UPDATE SET mark = excluded.mark, state = excluded.state
                     RETURNING number",
                )?
                .query_row(
                    params![session.to_string(), news.mark, news.state],
                    |row| row.get(0),
                )?;
            if news.is_all {
                tx.execute("DELETE FROM texts WHERE source = ?1", [source])?;
            }
            let mut insert = tx.prepare_cached(
                "INSERT INTO texts (source, branch, turn, part, at, who, text)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            let mut numbers = Vec::with_capacity(news.texts.len());
            for it in &news.texts {
                let branch = it.branch.map(|branch| branch.to_string());
                let (at, who) = (it.at.0 as i64, it.who.number());
                let said = params![source, branch, it.turn, it.part, at, who, it.text];
                numbers.push(insert.insert(said)?);
            }
            drop(insert);
            tx.commit()?;
            Ok(Some(numbers))
        })
    }

    /// Removes everything that was said in a session, also from what was deleted in the file.
    pub fn forget(&self, session: SessionId) -> Result<(), StoreError> {
        if !self.path.exists() {
            return Ok(());
        }
        self.with(|db| {
            let tx = begin(db)?;
            let source = tx
                .prepare_cached("DELETE FROM sources WHERE session = ?1 RETURNING number")?
                .query_row([session.to_string()], |row| row.get::<_, i64>(0))
                .optional()?;
            let Some(source) = source else { return Ok(()) };
            tx.execute("DELETE FROM texts WHERE source = ?1", [source])?;
            tx.commit()?;
            // Otherwise it would stay in the log next to the file until somebody writes over it.
            db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
            Ok(())
        })
    }

    /// Goes through all texts with their sessions and numbers, in the order in which they were added.
    pub fn read_all(
        &self,
        mut take: impl FnMut(SessionId, i64, SaidHead, &str),
    ) -> Result<(), StoreError> {
        self.with(|db| {
            let mut sources = db.prepare_cached("SELECT number, session FROM sources")?;
            let mut rows = sources.query([])?;
            let mut sessions: HashMap<i64, SessionId> = HashMap::new();
            while let Some(row) = rows.next()? {
                if let Some(session) = parse_session_id(row.get_ref(1)?.as_str()?) {
                    sessions.insert(row.get(0)?, session);
                }
            }
            let mut texts = db.prepare_cached(
                "SELECT id, source, at, who, branch IS NOT NULL, text FROM texts ORDER BY id",
            )?;
            let mut rows = texts.query([])?;
            while let Some(row) = rows.next()? {
                if let Some(session) = sessions.get(&row.get(1)?) {
                    let head = SaidHead {
                        at: Timestamp(row.get::<_, i64>(2)? as u64),
                        who: Speaker::of(row.get(3)?),
                        is_in_branch: row.get(4)?,
                    };
                    take(*session, row.get(0)?, head, row.get_ref(5)?.as_str()?);
                }
            }
            Ok(())
        })
    }

    /// The text in this session with this number. `None` if it's gone by now, also if another session has
    /// that number since.
    pub fn text(&self, session: SessionId, number: i64) -> Result<Option<SaidText>, StoreError> {
        self.with(|db| {
            let mut statement = db.prepare_cached(
                "SELECT at, who, branch, turn, part, text FROM texts
                 WHERE id = ?1 AND source = (SELECT number FROM sources WHERE session = ?2)",
            )?;
            let text = statement.query_row(params![number, session.to_string()], |row| {
                let branch: Option<String> = row.get(2)?;
                Ok(SaidText {
                    at: Timestamp(row.get::<_, i64>(0)? as u64),
                    who: Speaker::of(row.get(1)?),
                    branch: branch.and_then(|branch| parse_session_id(&branch)),
                    turn: row.get(3)?,
                    part: row.get(4)?,
                    text: row.get(5)?,
                })
            });
            Ok(text.optional()?)
        })
    }
}

impl Speaker {
    fn number(self) -> i64 {
        match self {
            Self::User => 0,
            Self::Other => 1,
            Self::Agent => 2,
        }
    }

    fn of(number: i64) -> Self {
        match number {
            0 => Self::User,
            1 => Self::Other,
            _ => Self::Agent,
        }
    }
}

fn open_checked(said: &Said) -> Result<Connection, StoreError> {
    let mut db = open_database(&said.path, true, said.safety)?;
    db.execute_batch("PRAGMA secure_delete = ON")?;
    if said.safety == Safety::PowerCut {
        // The last changes may get lost then, but never half of one.
        db.execute_batch("PRAGMA synchronous = NORMAL")?;
    }
    match db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))? {
        0 => {
            let tx = begin(&mut db)?;
            tx.execute_batch(SCHEMA)?;
            tx.commit()?;
        }
        VERSION => {}
        other => return Err(StoreError::Damaged(format!("it has the version {other}"))),
    }
    Ok(db)
}
