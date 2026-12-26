//! The SQLite file of one session.
//!
//! `log` is the truth. Everything else can be derived from it and only makes reading fast.
//!
//! **The format may only grow.** Add tables, columns with a default and rows in `info`, but never
//! change what's there. A file from a newer version is opened like any other, so there's no check
//! for one.

use std::{collections::BTreeMap, path::Path, time::Duration};

use kedge_core::{
    agent::{CallEnded, Ended, Entry, KnownPrompt, Record, Saved, Status, Turn, TurnEnd, TurnHead},
    id::{ExecutionId, PromptId, SessionId},
    message::{Part, Usage},
    time::Timestamp,
};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, named_params, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    SessionInfo, StoreError,
    disk::{Safety, begin, open_database},
    row::{from_row, to_row},
};

const SCHEMA: &str = "
    PRAGMA application_id = 0x4b656467; -- Kedg
    PRAGMA user_version = 1;

    CREATE TABLE log (
        seq INTEGER PRIMARY KEY,
        at INTEGER NOT NULL,
        -- The number of the turn it belongs to.
        turn INTEGER,
        kind TEXT NOT NULL,
        body TEXT NOT NULL,
        -- What's large and not needed to show a turn. The last column, so that nobody has to read
        -- past it.
        bulk TEXT
    );
    CREATE INDEX stretches ON log (seq) WHERE kind = 'stretch_started';

    CREATE TABLE turns (
        number INTEGER PRIMARY KEY,
        id TEXT NOT NULL UNIQUE,
        -- The first and the last record in the log.
        first INTEGER NOT NULL,
        last INTEGER NOT NULL,
        ended TEXT,
        usage TEXT NOT NULL
    );
    CREATE TABLE prompts (
        id TEXT PRIMARY KEY,
        hash INTEGER NOT NULL,
        removed INTEGER NOT NULL
    ) WITHOUT ROWID;
    -- Where the result of each call is.
    CREATE TABLE calls (
        id TEXT PRIMARY KEY,
        seq INTEGER NOT NULL
    ) WITHOUT ROWID;
    -- Which blobs this session needs.
    CREATE TABLE blobs (id TEXT PRIMARY KEY) WITHOUT ROWID;
    CREATE TABLE info (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
";

/// Prefix of the [host's own values](SessionInfo::extra) in `info`.
const EXTRA: &str = "extra:";

pub(crate) struct SessionFile {
    db: Connection,
    /// The newest turn, which new records belong to.
    turn: Option<NewestTurn>,
}

struct NewestTurn {
    number: i64,
    started: Timestamp,
    usage: Usage,
}

/// What changes with almost every record.
#[derive(Serialize, Deserialize)]
struct Now {
    changed: Timestamp,
    status: Status,
    unfinished: bool,
}

#[derive(Serialize, Deserialize)]
struct StoredEnd {
    end: TurnEnd,
    millis: u64,
}

impl SessionFile {
    pub fn create(
        path: &Path,
        info: &SessionInfo,
        entries: &[Entry],
        safety: Safety,
    ) -> Result<Self, StoreError> {
        let mut db = open_database(path, true, safety)?;
        // All or nothing. A file without tables is one that was never finished.
        let tx = begin(&mut db)?;
        tx.execute_batch(SCHEMA)?;
        set(&tx, "id", &info.id)?;
        set(&tx, "created", &info.created)?;
        set(&tx, "folder", &info.folder)?;
        set(&tx, "title", &info.title)?;
        for (key, value) in &info.extra {
            set(&tx, &format!("{EXTRA}{key}"), value)?;
        }
        let mut turn = None;
        append(&tx, &mut turn, entries, info, false)?;
        tx.commit()?;
        Ok(Self { db, turn })
    }

    /// `None` if the file was never finished, because Kedge died while creating it.
    pub fn open(path: &Path, safety: Safety) -> Result<Option<Self>, StoreError> {
        let db = open_database(path, false, safety)?;
        if !is_finished(&db)? {
            return Ok(None);
        }
        let turn = db
            .prepare_cached(
                "SELECT turns.number, log.at, turns.usage FROM turns
                 JOIN log ON log.seq = turns.first
                 ORDER BY turns.number DESC LIMIT 1",
            )?
            .query_row([], |row| {
                Ok(NewestTurn {
                    number: row.get(0)?,
                    started: timestamp(row, 1)?,
                    usage: from_json(row, 2)?,
                })
            })
            .optional()?;
        Ok(Some(Self { db, turn }))
    }

    pub fn db(&self) -> &Connection {
        &self.db
    }

    /// Saves the entries and what follows from them, or nothing at all.
    pub fn append(
        &mut self,
        entries: &[Entry],
        info: &SessionInfo,
        unfinished: bool,
    ) -> Result<(), StoreError> {
        let mut turn = self.turn.as_ref().map(|turn| NewestTurn { ..*turn });
        let tx = begin(&mut self.db)?;
        append(&tx, &mut turn, entries, info, unfinished)?;
        tx.commit()?;
        self.turn = turn;
        Ok(())
    }

    pub fn set_title(&mut self, title: &str) -> Result<(), StoreError> {
        let tx = begin(&mut self.db)?;
        set(&tx, "title", &title)?;
        Ok(tx.commit()?)
    }

    pub fn set_extra(&mut self, key: &str, value: Option<&Value>) -> Result<(), StoreError> {
        let key = format!("{EXTRA}{key}");
        let tx = begin(&mut self.db)?;
        match value {
            Some(value) => set(&tx, &key, value)?,
            None => tx
                .execute("DELETE FROM info WHERE key = ?1", [&key])
                .map(drop)?,
        }
        Ok(tx.commit()?)
    }

    /// What an agent needs to go on. Reads nothing that's older than the current stretch.
    pub fn saved(&self) -> Result<Saved, StoreError> {
        let first: Option<i64> = self.db.query_row(
            "SELECT max(seq) FROM log WHERE kind = 'stretch_started'",
            [],
            |row| row.get(0),
        )?;
        Ok(Saved {
            prompts: self.prompts()?,
            entries: self.entries(first.unwrap_or(0))?,
        })
    }

    /// All records from this one on, complete.
    pub fn entries(&self, first: i64) -> Result<Vec<Entry>, StoreError> {
        let mut statement = self
            .db
            .prepare("SELECT seq, at, kind, body, bulk FROM log WHERE seq >= ?1 ORDER BY seq")?;
        let mut rows = statement.query([first])?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next()? {
            let (kind, body) = (text(row, 2)?, text(row, 3)?);
            let bulk = row.get_ref(4)?.as_str_or_null()?;
            let record = from_row(kind, body, bulk).map_err(|error| {
                let seq: i64 = row.get(0).unwrap_or_default();
                StoreError::Damaged(format!("record {seq} can't be read: {error}"))
            })?;
            let at = timestamp(row, 1)?;
            entries.extend(record.map(|record| Entry { at, record }));
        }
        Ok(entries)
    }

    fn prompts(&self) -> Result<Vec<KnownPrompt>, StoreError> {
        let prompts = self
            .db
            .prepare("SELECT id, hash, removed FROM prompts")?
            .query_map([], |row| {
                Ok(KnownPrompt {
                    id: PromptId(id(row, 0)?),
                    hash: row.get::<_, i64>(1)? as u64,
                    removed: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(prompts)
    }
}

/// A file is created in one transaction. So if there's anything in it, everything is.
fn is_finished(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row("SELECT count(*) > 0 FROM sqlite_schema", [], |row| {
        row.get(0)
    })
}

fn append(
    tx: &Transaction<'_>,
    turn: &mut Option<NewestTurn>,
    entries: &[Entry],
    info: &SessionInfo,
    unfinished: bool,
) -> Result<(), StoreError> {
    let mut insert = tx.prepare_cached(
        "INSERT INTO log (at, turn, kind, body, bulk) VALUES (?1, ?2, ?3, ?4, ?5) RETURNING seq",
    )?;
    for Entry { at, record } in entries {
        if let Record::TurnStarted { .. } = record {
            *turn = Some(NewestTurn {
                number: turn.as_ref().map_or(1, |turn| turn.number + 1),
                started: *at,
                usage: Usage::default(),
            });
        }
        let row = to_row(record).map_err(|error| StoreError::Disk(error.to_string()))?;
        let number = turn.as_ref().map(|turn| turn.number);
        let number = number.filter(|_| belongs_to_turn(record));
        let at_millis = at.0 as i64;
        let seq: i64 = insert.query_row(
            params![at_millis, number, row.kind, row.body, row.bulk],
            |row| row.get(0),
        )?;
        note_prompt(tx, record)?;
        note_blobs(tx, record)?;
        if let (Some(turn), Some(_)) = (turn.as_mut(), number) {
            note_turn(tx, turn, *at, seq, record)?;
        }
    }
    let now = Now {
        changed: info.changed,
        status: info.status,
        unfinished,
    };
    set(tx, "now", &now)
}

fn belongs_to_turn(record: &Record) -> bool {
    !matches!(
        record,
        Record::ModelChosen(_)
            | Record::PromptAccepted(_)
            | Record::PromptRemoved { .. }
            | Record::PromptsOrdered { .. }
    )
}

fn note_prompt(tx: &Transaction<'_>, record: &Record) -> rusqlite::Result<()> {
    match record {
        Record::PromptAccepted(prompt) => {
            let hash = KnownPrompt::hash_of(&prompt.message) as i64;
            tx.prepare_cached(
                "INSERT INTO prompts (id, hash, removed) VALUES (?1, ?2, 0)
                 ON CONFLICT (id) DO UPDATE SET hash = excluded.hash",
            )?
            .execute(params![prompt.id.to_string(), hash])?;
        }
        Record::PromptRemoved { id } => {
            tx.prepare_cached("UPDATE prompts SET removed = 1 WHERE id = ?1")?
                .execute([id.to_string()])?;
        }
        _ => {}
    }
    Ok(())
}

fn note_blobs(tx: &Transaction<'_>, record: &Record) -> rusqlite::Result<()> {
    let parts = match record {
        Record::PromptAccepted(prompt) => &prompt.message.parts,
        Record::Noted { message, .. } => &message.parts,
        Record::CallEnded(ended) => &ended.parts,
        _ => return Ok(()),
    };
    for part in parts {
        if let Part::Image { blob, .. } = part {
            tx.prepare_cached("INSERT OR IGNORE INTO blobs (id) VALUES (?1)")?
                .execute([&blob.0])?;
        }
    }
    Ok(())
}

fn note_turn(
    tx: &Transaction<'_>,
    turn: &mut NewestTurn,
    at: Timestamp,
    seq: i64,
    record: &Record,
) -> Result<(), StoreError> {
    let used = match record {
        Record::TurnStarted { turn: id, .. } => {
            // Fails if this prompt was already started. That must never happen, and if it does,
            // nothing gets saved.
            tx.prepare_cached(
                "INSERT INTO turns (number, id, first, last, usage) VALUES (?1, ?2, ?3, ?3, ?4)",
            )?
            .execute(params![
                turn.number,
                id.to_string(),
                seq,
                json(&turn.usage)?
            ])?;
            return Ok(());
        }
        Record::Replied { reply, .. } => reply.usage,
        Record::RequestFailed { usage, .. } => *usage,
        Record::StretchStarted(stretch) => stretch.summary,
        _ => None,
    };
    if let Some(used) = used {
        turn.usage += used;
    }
    let ended = match record {
        Record::TurnEnded { end, .. } => Some(json(&StoredEnd {
            end: end.clone(),
            millis: at.since(turn.started).as_millis() as u64,
        })?),
        _ => None,
    };
    tx.prepare_cached(
        "UPDATE turns SET last = :last, usage = :usage, ended = :ended WHERE number = :number",
    )?
    .execute(named_params! {
        ":last": seq,
        ":usage": json(&turn.usage)?,
        ":ended": ended,
        ":number": turn.number,
    })?;
    if let Record::CallEnded(ended) = record {
        tx.prepare_cached("INSERT INTO calls (id, seq) VALUES (?1, ?2)")?
            .execute(params![ended.call.to_string(), seq])?;
    }
    Ok(())
}

// Reading. Also used by readers, which have a connection of their own.

/// `None` if the file was never finished.
pub(crate) fn read_info(db: &Connection) -> Result<Option<(SessionInfo, bool)>, StoreError> {
    if !is_finished(db)? {
        return Ok(None);
    }
    let mut values: BTreeMap<String, Value> = db
        .prepare_cached("SELECT key, value FROM info")?
        .query_map([], |row| Ok((row.get(0)?, from_json(row, 1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    fn take<T: serde::de::DeserializeOwned>(
        values: &mut BTreeMap<String, Value>,
        key: &str,
    ) -> Result<T, StoreError> {
        let value = values.remove(key).unwrap_or_default();
        serde_json::from_value(value)
            .map_err(|error| StoreError::Damaged(format!("its \"{key}\" can't be read: {error}")))
    }
    let now: Now = take(&mut values, "now")?;
    let info = SessionInfo {
        id: take(&mut values, "id")?,
        title: take(&mut values, "title")?,
        folder: take(&mut values, "folder")?,
        created: take(&mut values, "created")?,
        changed: now.changed,
        status: now.status,
        extra: values
            .into_iter()
            .filter_map(|(key, value)| Some((key.strip_prefix(EXTRA)?.to_owned(), value)))
            .collect(),
    };
    Ok(Some((info, now.unfinished)))
}

pub(crate) fn read_heads(
    db: &Connection,
    before: Option<PromptId>,
    newest: usize,
) -> Result<Vec<TurnHead>, StoreError> {
    let end = match before {
        None => i64::MAX,
        Some(id) => match turn_range(db, id)? {
            Some(range) => range.number,
            None => return Ok(Vec::new()),
        },
    };
    let mut statement = db.prepare_cached(
        "SELECT log.at, log.body, turns.ended, turns.usage FROM turns
         JOIN log ON log.seq = turns.first
         WHERE turns.number < ?1 ORDER BY turns.number DESC LIMIT ?2",
    )?;
    let newest = i64::try_from(newest).unwrap_or(i64::MAX);
    let mut rows = statement.query(params![end, newest])?;
    let mut heads = Vec::new();
    while let Some(row) = rows.next()? {
        let record = from_row("turn_started", text(row, 1)?, None);
        let Ok(Some(Record::TurnStarted {
            turn,
            message,
            model,
            effort,
            extra,
        })) = record
        else {
            continue;
        };
        let ended: Option<StoredEnd> = match row.get_ref(2)?.as_str_or_null()? {
            Some(json) => serde_json::from_str(json).ok(),
            None => None,
        };
        heads.push(TurnHead {
            id: turn,
            message,
            model,
            effort,
            extra,
            started: timestamp(row, 0)?,
            ended: ended.map(|ended| Ended {
                end: ended.end,
                took: Duration::from_millis(ended.millis),
            }),
            usage: from_json(row, 3)?,
        });
    }
    heads.reverse();
    Ok(heads)
}

struct Range {
    number: i64,
    first: i64,
    last: i64,
}

fn turn_range(db: &Connection, id: PromptId) -> rusqlite::Result<Option<Range>> {
    db.prepare_cached("SELECT number, first, last FROM turns WHERE id = ?1")?
        .query_row([id.to_string()], |row| {
            Ok(Range {
                number: row.get(0)?,
                first: row.get(1)?,
                last: row.get(2)?,
            })
        })
        .optional()
}

pub(crate) fn read_turn(db: &Connection, id: PromptId) -> Result<Option<Turn>, StoreError> {
    let Some(range) = turn_range(db, id)? else {
        return Ok(None);
    };
    let mut statement = db.prepare_cached(
        "SELECT at, kind, body FROM log WHERE seq BETWEEN ?1 AND ?2 AND turn = ?3 ORDER BY seq",
    )?;
    let mut rows = statement.query([range.first, range.last, range.number])?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next()? {
        // Better to show a turn with a gap than none.
        if let Ok(Some(record)) = from_row(text(row, 1)?, text(row, 2)?, None) {
            let at = timestamp(row, 0)?;
            entries.push(Entry { at, record });
        }
    }
    Ok(Turn::from_entries(id, entries))
}

pub(crate) fn read_call(db: &Connection, id: ExecutionId) -> Result<Option<CallEnded>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT log.kind, log.body, log.bulk FROM calls
         JOIN log ON log.seq = calls.seq WHERE calls.id = ?1",
    )?;
    let mut rows = statement.query([id.to_string()])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let bulk = row.get_ref(2)?.as_str_or_null()?;
    match from_row(text(row, 0)?, text(row, 1)?, bulk) {
        Ok(Some(Record::CallEnded(ended))) => Ok(Some(ended)),
        Ok(_) => Ok(None),
        Err(error) => Err(StoreError::Damaged(format!(
            "a result can't be read: {error}"
        ))),
    }
}

// Small conversions.

fn set(tx: &Transaction<'_>, key: &str, value: &impl Serialize) -> Result<(), StoreError> {
    tx.prepare_cached(
        "INSERT INTO info (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
    )?
    .execute(params![key, json(value)?])?;
    Ok(())
}

fn json(value: &impl Serialize) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|error| StoreError::Disk(error.to_string()))
}

fn text<'a>(row: &'a Row<'_>, column: usize) -> rusqlite::Result<&'a str> {
    Ok(row.get_ref(column)?.as_str()?)
}

fn timestamp(row: &Row<'_>, column: usize) -> rusqlite::Result<Timestamp> {
    Ok(Timestamp(row.get::<_, i64>(column)? as u64))
}

fn from_json<T: serde::de::DeserializeOwned>(row: &Row<'_>, column: usize) -> rusqlite::Result<T> {
    serde_json::from_str(text(row, column)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

fn id(row: &Row<'_>, column: usize) -> rusqlite::Result<uuid::Uuid> {
    from_text(row, column)
}

fn from_text<T: std::str::FromStr<Err: std::error::Error + Send + Sync + 'static>>(
    row: &Row<'_>,
    column: usize,
) -> rusqlite::Result<T> {
    text(row, column)?.parse().map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

pub(crate) fn parse_session_id(name: &str) -> Option<SessionId> {
    name.parse().ok().map(SessionId)
}
