//! The SQLite file of one session.
//!
//! `log` is the truth. Everything else can be derived from it and only makes reading fast.
//!
//! **The format may only grow.** Add tables, columns with a default and rows in `info`, but never
//! change what's there. A file from a newer version is opened like any other, so there's no check
//! for one.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::{Bound, ControlFlow},
    path::Path,
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension, Row, named_params, params};
use sepulkit_core::{
    agent::{
        CallEnded, Changed, Ended, Entry, Kept, KnownPrompt, Record, Saved, Status, Stretch,
        TimesKept, Turn, TurnEnd, TurnHead,
    },
    id::{ExecutionId, GrantId, PromptId, SessionId},
    message::{AssistantPart, Cost, CostUnit, Part, Usage},
    time::Timestamp,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    AllChanged, Branch, CallHead, Care, SessionInfo, Spent, StoreError,
    disk::{
        LOCK_PATIENCE, Safety, begin, close_unfinished, create_unfinished, open_database,
        open_unfinished, set_care,
    },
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

/// The first version didn't have this, so it may be missing.
const BRANCHES: &str = "
    CREATE TABLE IF NOT EXISTS branches (
        id TEXT PRIMARY KEY,
        -- A [`Branch`] as JSON.
        branch TEXT NOT NULL
    ) WITHOUT ROWID;
";

/// Earlier versions didn't have this either. Without it, nobody has said anything about changes.
const CHANGES: &str = "
    -- Where it's said what has changed in a turn.
    CREATE TABLE IF NOT EXISTS changes (
        seq INTEGER PRIMARY KEY,
        -- The IDs of the turn and of the first one that it's about.
        turn TEXT NOT NULL,
        first TEXT NOT NULL
    );
";

/// Prefix of the [host's own values](SessionInfo::extra) in `info`.
const EXTRA: &str = "extra:";

/// How a [`Part::Image`] looks in JSON, up to its hash.
const BLOB: &str = "\"blob\":\"";

/// What an import has left in `info` for the next one.
const IMPORT: &str = "import";

pub(crate) struct SessionFile {
    db: Connection,
    safety: Safety,
    /// How SQLite saves at the moment.
    care: Care,
    /// A power cut could still undo something that was [saved quickly](Care::Quick).
    is_at_risk: bool,
    /// The newest turn, which new records belong to.
    turn: Option<TurnRow>,
}

#[derive(Clone, Copy)]
struct TurnRow {
    number: i64,
    started: Timestamp,
    used: Used,
}

/// What a turn has used. As a `Usage`, it's only the turn itself, also for earlier versions.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Used {
    #[serde(flatten)]
    usage: Usage,
    /// What came after it only to [keep](Record::Refreshed) the conversation in the server's cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kept: Option<Usage>,
}

/// What changes with almost every record.
#[derive(Serialize, Deserialize)]
struct Now {
    changed: Timestamp,
    status: Status,
    unfinished: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    grants: Vec<GrantId>,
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
        set_info(&tx, info, false)?;
        let mut turn = None;
        append(&tx, &mut turn, entries)?;
        tx.commit()?;
        Ok(Self::new(db, safety, turn))
    }

    /// A database starts with [`Care::Sync`].
    fn new(db: Connection, safety: Safety, turn: Option<TurnRow>) -> Self {
        Self {
            db,
            safety,
            care: Care::Sync,
            is_at_risk: false,
            turn,
        }
    }

    /// `None` if the file was never finished, because Sepulkit died while creating it.
    pub fn open(path: &Path, safety: Safety) -> Result<Option<Self>, StoreError> {
        let db = open_database(path, false, safety)?;
        if !is_finished(&db)? {
            return Ok(None);
        }
        let turn = newest_turn(&db)?;
        Ok(Some(Self::new(db, safety, turn)))
    }

    /// Saves all that `change` does, or nothing at all.
    fn save(
        &mut self,
        care: Care,
        change: impl FnOnce(&Connection) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        if self.care != care {
            set_care(&self.db, self.safety, care)?;
            self.care = care;
        }
        let tx = begin(&mut self.db)?;
        change(&tx)?;
        if care == Care::Sync && self.is_at_risk {
            write_something(&tx)?;
        }
        tx.commit()?;
        self.is_at_risk = care == Care::Quick;
        Ok(())
    }

    pub fn is_at_risk(&self) -> bool {
        self.is_at_risk
    }

    /// From now on, a power cut doesn't undo anything that was [saved quickly](Care::Quick) before. That can be done
    /// later, too, so this fails at once if something else has the file locked.
    pub fn settle(&mut self) -> Result<(), StoreError> {
        if !self.is_at_risk {
            return Ok(());
        }
        self.db.busy_timeout(Duration::ZERO)?;
        let settled = self.save(Care::Sync, |_| Ok(()));
        self.db.busy_timeout(LOCK_PATIENCE)?;
        settled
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
        has_moved: bool,
    ) -> Result<(), StoreError> {
        let mut turn = self.turn;
        self.save(Care::Sync, |db| {
            append(db, &mut turn, entries)?;
            set_now(db, info, unfinished)?;
            if has_moved {
                set(db, "folder", &info.folder)?;
                set_extra(db, info)?;
            }
            Ok(())
        })?;
        self.turn = turn;
        Ok(())
    }

    pub fn set_title(&mut self, title: &str, care: Care) -> Result<(), StoreError> {
        self.save(care, |db| set(db, "title", &title))
    }

    pub fn set_extra(
        &mut self,
        key: &str,
        value: Option<&Value>,
        care: Care,
    ) -> Result<(), StoreError> {
        let key = format!("{EXTRA}{key}");
        self.save(care, |db| match value {
            Some(value) => set(db, &key, value),
            None => Ok(db
                .execute("DELETE FROM info WHERE key = ?1", [&key])
                .map(drop)?),
        })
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
            alive: Vec::new(),
        })
    }

    /// All records from this one on, complete.
    pub fn entries(&self, first: i64) -> Result<Vec<Entry>, StoreError> {
        let mut statement = self
            .db
            // An agent never looks at what has changed in its turns, and there can be a lot of it.
            .prepare(
                "SELECT seq, at, kind, body, CASE kind WHEN 'changed' THEN NULL ELSE bulk END
                 FROM log WHERE seq >= ?1 ORDER BY seq",
            )?;
        let mut rows = statement.query([first])?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next()? {
            entries.extend(whole_entry(row)?);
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

/// For [imports](crate::Import). Each is a single transaction, however long it takes.
impl SessionFile {
    /// Starts a new file. It's worth nothing before [`SessionFile::complete`].
    pub fn start_new(path: &Path) -> Result<Self, StoreError> {
        let db = create_unfinished(path)?;
        db.execute_batch("BEGIN")?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch(BRANCHES)?;
        Ok(Self::new(db, Safety::None, None))
    }

    /// Goes on with a new file after a [break](SessionFile::pause).
    pub fn go_on_with_new(path: &Path) -> Result<Self, StoreError> {
        let db = open_unfinished(path)?;
        let turn = newest_turn(&db)?;
        db.execute_batch("BEGIN")?;
        Ok(Self::new(db, Safety::None, turn))
    }

    /// Closes a new file, but only for a while.
    pub fn pause(self) -> Result<(), StoreError> {
        self.commit()?;
        self.db.close().map_err(|(_, error)| error.into())
    }

    /// Everyone else sees the file as it was until [`SessionFile::commit`].
    pub fn start_change(&self) -> Result<(), StoreError> {
        self.db.execute_batch("BEGIN IMMEDIATE")?;
        Ok(self.db.execute_batch(BRANCHES)?)
    }

    pub fn commit(&self) -> Result<(), StoreError> {
        Ok(self.db.execute_batch("COMMIT")?)
    }

    /// Commits a new file and closes it.
    pub fn complete(self) -> Result<(), StoreError> {
        self.commit()?;
        close_unfinished(self.db)
    }

    pub fn add(&mut self, entries: &[Entry]) -> Result<(), StoreError> {
        append(&self.db, &mut self.turn, entries).map_err(|error| match error {
            // A turn or a result that's there already. Trying again wouldn't help.
            StoreError::Disk(text) if text.contains("constraint failed") => {
                StoreError::Damaged(text)
            }
            error => error,
        })
    }

    /// Whether an agent has added more than the choice of a model after this record.
    pub fn has_more_since(&self, last: i64) -> Result<bool, StoreError> {
        let more = "SELECT EXISTS (SELECT 1 FROM log WHERE seq > ?1 AND kind <> 'model_chosen')";
        Ok(self.db.query_row(more, [last], |row| row.get(0))?)
    }

    /// The kind of a record, and all of it as it was saved. `None` if there's none with this
    /// number.
    pub fn raw_record(&self, seq: i64) -> Result<Option<(String, String)>, StoreError> {
        let record = "SELECT kind, at || body || ifnull(bulk, '') FROM log WHERE seq = ?1";
        let record = self
            .db
            .query_row(record, [seq], |row| Ok((row.get(0)?, row.get(1)?)));
        Ok(record.optional()?)
    }

    /// The number of the last record. Zero if there's none.
    pub fn last(&self) -> Result<i64, StoreError> {
        let last = "SELECT ifnull(max(seq), 0) FROM log";
        Ok(self.db.query_row(last, [], |row| row.get(0))?)
    }

    /// Removes this record and all after it.
    pub fn take_back(&mut self, first: i64) -> Result<(), StoreError> {
        for change in [
            "DELETE FROM calls WHERE seq >= ?1",
            "DELETE FROM log WHERE seq >= ?1",
            "DELETE FROM turns WHERE first >= ?1",
            // Whatever is left of the newest turn, its end was among them.
            "UPDATE turns SET ended = NULL, last = (
                 SELECT seq FROM log WHERE turn = turns.number ORDER BY seq DESC LIMIT 1
             ) WHERE last >= ?1",
        ] {
            self.db.execute(change, [first])?;
        }
        self.turn = newest_turn(&self.db)?;
        Ok(())
    }

    /// Goes through the complete records, the newest first, for as long as `visit` wants to.
    pub fn go_back(
        &self,
        mut visit: impl FnMut(Entry) -> ControlFlow<()>,
    ) -> Result<(), StoreError> {
        let mut statement = self
            .db
            .prepare("SELECT seq, at, kind, body, bulk FROM log ORDER BY seq DESC")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            if let Some(entry) = whole_entry(row)?
                && visit(entry).is_break()
            {
                break;
            }
        }
        Ok(())
    }

    /// The newest [`Record::StretchStarted`].
    pub fn newest_stretch(&self) -> Result<Option<Stretch>, StoreError> {
        let mut statement = self.db.prepare(
            "SELECT seq, at, kind, body, bulk FROM log
             WHERE kind = 'stretch_started' ORDER BY seq DESC LIMIT 1",
        )?;
        let mut rows = statement.query([])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        Ok(match whole_entry(row)?.map(|entry| entry.record) {
            Some(Record::StretchStarted(stretch)) => Some(*stretch),
            _ => None,
        })
    }

    /// The IDs of all turns, oldest first.
    pub fn turns(&self) -> Result<Vec<PromptId>, StoreError> {
        let mut statement = self.db.prepare("SELECT id FROM turns ORDER BY number")?;
        let turns = statement.query_map([], |row| Ok(PromptId(id(row, 0)?)))?;
        Ok(turns.collect::<rusqlite::Result<_>>()?)
    }

    /// See [`IMPORT`].
    pub fn import_state(&self) -> Result<Option<Value>, StoreError> {
        let mut statement = self
            .db
            .prepare_cached("SELECT value FROM info WHERE key = ?1")?;
        let state = statement.query_row([IMPORT], |row| from_json(row, 0));
        Ok(state.optional()?)
    }

    pub fn set_import_state(&self, state: &Value) -> Result<(), StoreError> {
        set(&self.db, IMPORT, state)
    }

    pub fn set_info(&self, info: &SessionInfo) -> Result<(), StoreError> {
        set_info(&self.db, info, false)
    }

    /// Adds the hashes of all content that this session has.
    pub fn add_blobs(&self, all: &mut HashSet<String>) -> Result<(), StoreError> {
        let mut query = self.db.prepare("SELECT id FROM blobs")?;
        for id in query.query_map([], |row| row.get(0))? {
            all.insert(id?);
        }
        // The prompts of imported sessions aren't in that table. What a stretch has comes from
        // records that are, but it's better to look once too often. Reading the JSON would take much
        // longer than this.
        let mut query = self.db.prepare(
            "SELECT body, bulk FROM log WHERE seq IN (SELECT first FROM turns)
             UNION ALL SELECT body, bulk FROM log WHERE kind = 'stretch_started'",
        )?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            for column in 0..2 {
                let text: Option<String> = row.get(column)?;
                let text = text.unwrap_or_default();
                for (at, name) in text.match_indices(BLOB) {
                    let id = text[at + name.len()..].split('"').next();
                    all.extend(id.map(str::to_owned));
                }
            }
        }
        Ok(())
    }

    pub fn remove_branch(&self, id: SessionId) -> Result<(), StoreError> {
        let sql = "DELETE FROM branches WHERE id = ?1";
        self.db.execute(sql, [id.to_string()])?;
        Ok(())
    }

    pub fn add_branch(&self, branch: &Branch) -> Result<(), StoreError> {
        self.db
            .prepare_cached(
                "INSERT INTO branches (id, branch) VALUES (?1, ?2)
                 ON CONFLICT (id) DO UPDATE SET branch = excluded.branch",
            )?
            .execute(params![branch.id.to_string(), json(branch)?])?;
        Ok(())
    }
}

/// A file is created in one transaction. So if there's anything in it, everything is.
fn is_finished(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row("SELECT count(*) > 0 FROM sqlite_schema", [], |row| {
        row.get(0)
    })
}

fn append(
    db: &Connection,
    turn: &mut Option<TurnRow>,
    entries: &[Entry],
) -> Result<(), StoreError> {
    let mut insert = db.prepare_cached(
        "INSERT INTO log (at, turn, kind, body, bulk) VALUES (?1, ?2, ?3, ?4, ?5) RETURNING seq",
    )?;
    for Entry { at, record } in entries {
        if let Record::TurnStarted { .. } = record {
            *turn = Some(TurnRow {
                number: turn.as_ref().map_or(1, |turn| turn.number + 1),
                started: *at,
                used: Used::default(),
            });
        }
        // What a command of an earlier turn has used counts for that one. And a request that was sent once more
        // during a turn may have ended after it.
        let mut earlier = match record {
            Record::Spent { turn: Some(id), .. } | Record::Refreshed { turn: Some(id), .. } => {
                let newest = turn.as_ref().map(|turn| turn.number);
                let found = turn_row(db, "WHERE turns.id = ?1", [id.to_string()])?;
                found.filter(|it| Some(it.number) != newest)
            }
            _ => None,
        };
        let mut turn = earlier.as_mut().or(turn.as_mut());
        let row = to_row(record).map_err(|error| StoreError::Disk(error.to_string()))?;
        let number = turn.as_ref().map(|turn| turn.number);
        let number = number.filter(|_| belongs_to_turn(record));
        let at_millis = at.0 as i64;
        let seq: i64 = insert.query_row(
            params![at_millis, number, row.kind, row.body, row.bulk],
            |row| row.get(0),
        )?;
        note_prompt(db, record)?;
        note_blobs(db, record)?;
        note_changes(db, seq, record)?;
        if let (Some(turn), Some(_)) = (turn.as_mut(), number) {
            note_turn(db, turn, *at, seq, record)?;
        }
        if let (Some(turn), Record::Refreshed { usage, .. }, None) = (turn.as_mut(), record, number)
        {
            note_kept(db, turn, usage.as_ref())?;
        }
    }
    Ok(())
}

fn set_info(db: &Connection, info: &SessionInfo, unfinished: bool) -> Result<(), StoreError> {
    set(db, "id", &info.id)?;
    set(db, "created", &info.created)?;
    set(db, "folder", &info.folder)?;
    set(db, "title", &info.title)?;
    set_extra(db, info)?;
    set_now(db, info, unfinished)
}

fn set_extra(db: &Connection, info: &SessionInfo) -> Result<(), StoreError> {
    for (key, value) in &info.extra {
        set(db, &format!("{EXTRA}{key}"), value)?;
    }
    Ok(())
}

fn set_now(db: &Connection, info: &SessionInfo, unfinished: bool) -> Result<(), StoreError> {
    let now = Now {
        changed: info.changed,
        status: info.status,
        unfinished,
        grants: info.grants.clone(),
    };
    set(db, "now", &now)
}

fn belongs_to_turn(record: &Record) -> bool {
    match record {
        Record::ModelChosen(_)
        | Record::PromptAccepted(_)
        | Record::PromptRemoved { .. }
        | Record::PromptsOrdered { .. }
        | Record::BackgroundEnded { .. }
        | Record::Refreshing { .. }
        | Record::Refreshed { turn: None, .. } => false,
        // By now, another turn may be running.
        Record::Changed(changed) => !changed.is_late,
        _ => true,
    }
}

fn note_prompt(db: &Connection, record: &Record) -> rusqlite::Result<()> {
    match record {
        Record::PromptAccepted(prompt) => {
            let hash = KnownPrompt::hash_of(&prompt.message) as i64;
            db.prepare_cached(
                "INSERT INTO prompts (id, hash, removed) VALUES (?1, ?2, 0)
                 ON CONFLICT (id) DO UPDATE SET hash = excluded.hash",
            )?
            .execute(params![prompt.id.to_string(), hash])?;
        }
        Record::PromptRemoved { id } => {
            db.prepare_cached("UPDATE prompts SET removed = 1 WHERE id = ?1")?
                .execute([id.to_string()])?;
        }
        _ => {}
    }
    Ok(())
}

fn note_blobs(db: &Connection, record: &Record) -> rusqlite::Result<()> {
    let (mut parts, mut pictures) = (&[][..], Vec::new());
    match record {
        Record::PromptAccepted(prompt) => parts = &prompt.message.parts,
        Record::Noted { message, .. } => parts = &message.parts,
        Record::CallEnded(ended) => {
            parts = &ended.parts;
            pictures.extend(&ended.pictures);
        }
        Record::Replied { pictures: all, .. } | Record::CutShort { pictures: all, .. } => {
            pictures.extend(all.values().flatten().map(|it| &it.picture));
        }
        _ => {}
    }
    let sent = parts.iter().filter_map(Part::blob);
    let shown = pictures.into_iter().filter_map(|it| it.blob.as_ref());
    for blob in sent.chain(shown) {
        db.prepare_cached("INSERT OR IGNORE INTO blobs (id) VALUES (?1)")?
            .execute([&blob.0])?;
    }
    Ok(())
}

fn note_changes(db: &Connection, seq: i64, record: &Record) -> rusqlite::Result<()> {
    if let Record::Changed(changed) = record {
        db.execute_batch(CHANGES)?;
        let first = changed.from.unwrap_or(changed.turn);
        db.prepare_cached("INSERT INTO changes (seq, turn, first) VALUES (?1, ?2, ?3)")?
            .execute(params![seq, changed.turn.to_string(), first.to_string()])?;
    }
    Ok(())
}

fn note_turn(
    db: &Connection,
    turn: &mut TurnRow,
    at: Timestamp,
    seq: i64,
    record: &Record,
) -> Result<(), StoreError> {
    let used = match record {
        Record::TurnStarted { turn: id, .. } => {
            // Fails if this prompt was already started. That must never happen, and if it does,
            // nothing gets saved.
            db.prepare_cached(
                "INSERT INTO turns (number, id, first, last, usage) VALUES (?1, ?2, ?3, ?3, ?4)",
            )?
            .execute(params![turn.number, id.to_string(), seq, json(&turn.used)?])?;
            return Ok(());
        }
        Record::Replied { reply, .. } => reply.usage,
        Record::RequestFailed { usage, .. } | Record::Refreshed { usage, .. } => *usage,
        Record::Spent { usage, .. } => Some(*usage),
        Record::StretchStarted(stretch) => stretch.summary,
        _ => None,
    };
    if let Some(used) = used {
        turn.used.usage += used;
    }
    let ended = match record {
        Record::TurnEnded { end, .. } => Some(json(&StoredEnd {
            end: end.clone(),
            millis: at.since(turn.started).as_millis() as u64,
        })?),
        _ => None,
    };
    // Nothing else starts it again. If the session moves, a fresh stretch comes after the end.
    let goes_on = matches!(record, Record::TurnResumed { .. });
    db.prepare_cached(
        "UPDATE turns SET last = :last, usage = :usage,
             ended = iif(:goes_on, NULL, ifnull(:ended, ended)) WHERE number = :number",
    )?
    .execute(named_params! {
        ":last": seq,
        ":goes_on": goes_on,
        ":usage": json(&turn.used)?,
        ":ended": ended,
        ":number": turn.number,
    })?;
    if let Record::CallEnded(ended) = record {
        db.prepare_cached("INSERT INTO calls (id, seq) VALUES (?1, ?2)")?
            .execute(params![ended.call.to_string(), seq])?;
    }
    Ok(())
}

/// It isn't a part of the turn, which may have ended long ago. But it has to count somewhere.
fn note_kept(db: &Connection, turn: &mut TurnRow, usage: Option<&Usage>) -> Result<(), StoreError> {
    let Some(usage) = usage else { return Ok(()) };
    *turn.used.kept.get_or_insert_default() += *usage;
    db.prepare_cached("UPDATE turns SET usage = ?1 WHERE number = ?2")?
        .execute(params![json(&turn.used)?, turn.number])?;
    Ok(())
}

fn newest_turn(db: &Connection) -> Result<Option<TurnRow>, StoreError> {
    turn_row(db, "ORDER BY turns.number DESC LIMIT 1", [])
}

/// `which` is the end of the query.
fn turn_row(
    db: &Connection,
    which: &str,
    params: impl rusqlite::Params,
) -> Result<Option<TurnRow>, StoreError> {
    let query = format!(
        "SELECT turns.number, log.at, turns.usage FROM turns
         JOIN log ON log.seq = turns.first {which}"
    );
    let turn = db
        .prepare_cached(&query)?
        .query_row(params, |row| {
            Ok(TurnRow {
                number: row.get(0)?,
                started: timestamp(row, 1)?,
                used: from_json(row, 2)?,
            })
        })
        .optional()?;
    Ok(turn)
}

/// From `seq, at, kind, body, bulk`. `None` if only a newer version knows this kind.
fn whole_entry(row: &Row<'_>) -> Result<Option<Entry>, StoreError> {
    let (kind, body) = (text(row, 2)?, text(row, 3)?);
    let bulk = row.get_ref(4)?.as_str_or_null()?;
    let record = from_row(kind, body, bulk).map_err(|error| {
        let seq: i64 = row.get(0).unwrap_or_default();
        StoreError::Damaged(format!("record {seq} can't be read: {error}"))
    })?;
    let at = timestamp(row, 1)?;
    Ok(record.map(|record| Entry { at, record }))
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
        grants: now.grants,
        extra: values
            .into_iter()
            .filter_map(|(key, value)| Some((key.strip_prefix(EXTRA)?.to_owned(), value)))
            .collect(),
    };
    Ok(Some((info, now.unfinished)))
}

pub(crate) fn read_cost(db: &Connection) -> Result<Option<Spent>, StoreError> {
    let spent = db
        .prepare_cached(
            "SELECT ifnull(usage ->> '$.cost.unit', usage ->> '$.kept.cost.unit') AS unit,
                 total(usage ->> '$.cost.is_estimate') > 0,
                 total(usage ->> '$.cost.nanos'), total(usage ->> '$.cost.in_dollars'),
                 total(usage ->> '$.kept.cost.nanos'), total(usage ->> '$.kept.cost.in_dollars')
             FROM turns WHERE unit IS NOT NULL
             GROUP BY unit ORDER BY max(number) DESC LIMIT 1",
        )?
        .query_row([], |row| {
            let unit: String = row.get(0)?;
            let cost = |nanos, in_dollars| {
                Ok::<_, rusqlite::Error>(Cost {
                    in_dollars: row.get::<_, f64>(in_dollars)? as u64,
                    ..Cost::credits(row.get::<_, f64>(nanos)? as u64)
                })
            };
            let turns = Cost {
                is_estimate: row.get(1)?,
                ..cost(2, 3)?
            };
            Ok((unit, turns, cost(4, 5)?))
        })
        .optional()?;
    Ok(spent.and_then(|(unit, turns, kept)| {
        // Only a newer version knows other units.
        let unit: CostUnit = serde_json::from_value(unit.into()).ok()?;
        Some(Spent {
            all: Cost { unit, ..turns } + kept,
            kept: (kept.nanos > 0).then_some(kept),
        })
    }))
}

/// What came after turns only to keep the conversation in the server's cache.
pub(crate) fn read_kept(db: &Connection) -> Result<HashMap<PromptId, Cost>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT id, usage -> '$.kept.cost' FROM turns
         WHERE usage ->> '$.kept.cost.unit' IS NOT NULL",
    )?;
    let mut rows = statement.query([])?;
    let mut kept = HashMap::new();
    while let Some(row) = rows.next()? {
        // Only a newer version knows other units.
        if let Ok(cost) = serde_json::from_str(text(row, 1)?) {
            kept.insert(PromptId(id(row, 0)?), cost);
        }
    }
    Ok(kept)
}

/// See [`Reader::times_kept`](crate::Reader::times_kept). A log can be very long, and this is asked after many
/// replies. So it only reads what's close to each of these times.
pub(crate) fn read_times_kept(db: &Connection) -> Result<Vec<Kept>, StoreError> {
    let mut turns = db.prepare_cached(
        "SELECT usage ->> '$.kept.input' AS tokens,
             (SELECT first FROM turns AS next WHERE next.number = turns.number + 1)
         FROM turns WHERE tokens > 0 ORDER BY number",
    )?;
    let mut log = db.prepare_cached(
        "SELECT seq, at, kind, body, NULL FROM log
         WHERE seq >= ?1 AND kind IN ('refreshed', 'asked', 'replied', 'cut_short', 'request_failed',
             'stretch_started')
         ORDER BY seq",
    )?;
    let (mut times, mut seen) = (TimesKept::default(), 0);
    let mut turns = turns.query([])?;
    while let Some(turn) = turns.next()? {
        let end = turn.get::<_, Option<i64>>(1)?.unwrap_or(i64::MAX);
        let Some((first, last)) = find_kept(db, turn.get(0)?, end)? else {
            continue;
        };
        if last <= seen {
            continue;
        }
        let mut rows = log.query([first.max(seen + 1)])?;
        while let Some(row) = rows.next()? {
            seen = row.get(0)?;
            if let Some(entry) = whole_entry(row)? {
                times.see(&entry);
            }
            if seen >= last && !times.is_open() {
                break;
            }
        }
    }
    Ok(times.all())
}

/// The first and the last of the requests that only kept the conversation after a turn. Together, they have as many
/// tokens as that turn knows of. They're mostly close to this `end`. If the turn has gone on after them, they're
/// further up.
fn find_kept(db: &Connection, tokens: i64, end: i64) -> Result<Option<(i64, i64)>, StoreError> {
    let mut log = db.prepare_cached(
        "SELECT seq, body ->> '$.refreshed.usage.input' AS input FROM log
         WHERE seq < ?1 AND turn IS NULL AND kind = 'refreshed' AND input > 0
         ORDER BY seq DESC",
    )?;
    let mut rows = log.query([end])?;
    let (mut left, mut found) = (tokens, None);
    while left > 0
        && let Some(row) = rows.next()?
    {
        let seq = row.get(0)?;
        found.get_or_insert((seq, seq)).0 = seq;
        left -= row.get::<_, i64>(1)?;
    }
    Ok(found)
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
            work,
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
            work,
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
    // What was said late belongs to no turn. It's in between if the turn had failed and then went on.
    let mut statement = db.prepare_cached(
        "SELECT at, kind, body FROM log WHERE seq BETWEEN ?1 AND ?2
         AND (turn = ?3 OR turn IS NULL AND kind = 'changed') ORDER BY seq",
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
    let has_changed = |entry: &Entry| matches!(entry.record, Record::Changed(_));
    if entries.iter().any(has_changed)
        && let Some(place) = newest_changed(db, id)?.filter(|place| *place > range.last)
        && let Some((at, changed)) = read_changed_at(db, place, false)?
    {
        let record = Record::Changed(changed.into());
        entries.push(Entry { at, record });
    }
    Ok(Turn::from_entries(id, entries))
}

/// What has changed in this turn, complete. `None` if nobody has said anything about it.
pub(crate) fn read_changed(db: &Connection, turn: PromptId) -> Result<Option<Changed>, StoreError> {
    let Some(place) = newest_changed(db, turn)? else {
        return Ok(None);
    };
    Ok(read_changed_at(db, place, true)?.map(|(_, changed)| changed))
}

/// A later one replaces the one before.
fn newest_changed(db: &Connection, turn: PromptId) -> rusqlite::Result<Option<i64>> {
    if !has_table(db, "changes")? {
        return Ok(None);
    }
    db.prepare_cached("SELECT max(seq) FROM changes WHERE turn = ?1")?
        .query_row([turn.to_string()], |row| row.get(0))
}

/// The same for all turns up to this one.
pub(crate) fn read_all_changed(
    db: &Connection,
    end: Bound<&PromptId>,
) -> Result<AllChanged, StoreError> {
    let last = match end {
        Bound::Unbounded => i64::MAX,
        Bound::Included(turn) | Bound::Excluded(turn) => match turn_range(db, *turn)? {
            Some(range) => range.number - i64::from(end == Bound::Excluded(turn)),
            None => return Ok(AllChanged::default()),
        },
    };
    // The number of the first turn, and then that of the last one and the place in the log. Of those that begin with the
    // same turn, the one about the most turns counts, and then the latest.
    let mut places: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
    if has_table(db, "changes")? {
        let mut statement = db.prepare_cached(
            "SELECT one.number, other.number, changes.seq FROM changes
             JOIN turns AS one ON one.id = changes.first
             JOIN turns AS other ON other.id = changes.turn
             WHERE other.number <= ?1 ORDER BY changes.seq",
        )?;
        let mut rows = statement.query([last])?;
        while let Some(row) = rows.next()? {
            let new = (row.get(1)?, row.get(2)?);
            let known = places.entry(row.get(0)?).or_insert(new);
            *known = new.max(*known);
        }
    }
    let is_known = |turn: i64| {
        let before = places.range(..=turn).next_back();
        before.is_some_and(|(_, (last, _))| turn <= *last)
    };
    let mut calls = db.prepare_cached("SELECT seq FROM calls")?;
    let calls = calls.query_map([], |row| row.get(0))?;
    let mut calls: Vec<i64> = calls.collect::<rusqlite::Result<_>>()?;
    calls.sort_unstable();
    let mut turns =
        db.prepare_cached("SELECT number, first, last FROM turns WHERE number <= ?1")?;
    let mut rows = turns.query([last])?;
    let mut all = AllChanged::default();
    while let Some(row) = rows.next()? {
        let (number, first, last): (i64, i64, i64) = (row.get(0)?, row.get(1)?, row.get(2)?);
        let next = calls.get(calls.partition_point(|call| *call < first));
        let has_calls = next.is_some_and(|call| *call <= last);
        all.unknown += u64::from(has_calls && !is_known(number));
    }
    for (_, place) in places.into_values() {
        let changed = read_changed_at(db, place, true)?;
        all.known.extend(changed.map(|(_, changed)| changed));
    }
    Ok(all)
}

/// `is_whole`: also what's long.
fn read_changed_at(
    db: &Connection,
    seq: i64,
    is_whole: bool,
) -> Result<Option<(Timestamp, Changed)>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT at, kind, body, CASE WHEN ?2 THEN bulk END FROM log WHERE seq = ?1",
    )?;
    let mut rows = statement.query(params![seq, is_whole])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let at = timestamp(row, 0)?;
    let bulk = row.get_ref(3)?.as_str_or_null()?;
    match from_row(text(row, 1)?, text(row, 2)?, bulk) {
        Ok(Some(Record::Changed(changed))) => Ok(Some((at, *changed))),
        Ok(_) => Ok(None),
        Err(error) => Err(StoreError::Damaged(format!(
            "what has changed in a turn can't be read: {error}"
        ))),
    }
}

pub(crate) fn read_call(
    db: &Connection,
    id: ExecutionId,
) -> Result<Option<(Timestamp, CallEnded)>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT log.kind, log.body, log.bulk, log.at FROM calls
         JOIN log ON log.seq = calls.seq WHERE calls.id = ?1",
    )?;
    let mut rows = statement.query([id.to_string()])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let bulk = row.get_ref(2)?.as_str_or_null()?;
    match from_row(text(row, 0)?, text(row, 1)?, bulk) {
        Ok(Some(Record::CallEnded(ended))) => Ok(Some((timestamp(row, 3)?, ended))),
        Ok(_) => Ok(None),
        Err(error) => Err(StoreError::Damaged(format!(
            "a result can't be read: {error}"
        ))),
    }
}

pub(crate) fn read_call_heads(
    db: &Connection,
    id_ends_with: Option<&str>,
    before: Option<ExecutionId>,
    newest: usize,
) -> Result<Vec<CallHead>, StoreError> {
    let end = match before {
        None => i64::MAX,
        Some(id) => {
            let place = db
                .prepare_cached("SELECT seq FROM calls WHERE id = ?1")?
                .query_row([id.to_string()], |row| row.get(0))
                .optional()?;
            match place {
                Some(place) => place,
                None => return Ok(Vec::new()),
            }
        }
    };
    let Some(id_ends_with) = id_ends_with else {
        return newest_call_heads(db, end, newest);
    };
    let mut statement = db.prepare_cached(
        "SELECT seq FROM calls WHERE seq < ?1 AND substr(id, -length(?2)) = ?2
         ORDER BY seq DESC LIMIT ?3",
    )?;
    let newest = i64::try_from(newest).unwrap_or(i64::MAX);
    let places = statement.query_map(params![end, id_ends_with, newest], |row| row.get(0))?;
    let places: Vec<i64> = places.collect::<rusqlite::Result<_>>()?;
    let mut heads = Vec::with_capacity(places.len());
    for place in places {
        heads.extend(newest_call_heads(db, place + 1, 1)?);
    }
    Ok(heads)
}

/// The newest ones before this place in the log.
///
/// Only what comes before the end of a call says what it was. So this goes on until it knows that
/// for all of them, up to the replies that have made them at most.
fn newest_call_heads(
    db: &Connection,
    end: i64,
    newest: usize,
) -> Result<Vec<CallHead>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT at, kind, body, (SELECT id FROM turns WHERE number = log.turn) FROM log
         WHERE seq < ?1 AND kind IN ('call_ended', 'call_started', 'approval_wanted', 'replied')
         ORDER BY seq DESC",
    )?;
    let mut rows = statement.query([end])?;
    let mut heads: Vec<CallHead> = Vec::new();
    // Where those are that don't have a title yet.
    let mut untitled: HashMap<ExecutionId, usize> = HashMap::new();
    while let Some(row) = rows.next()? {
        let has_all = heads.len() == newest;
        if has_all && untitled.is_empty() {
            break;
        }
        let kind = text(row, 1)?;
        let is_useful = match kind {
            "call_ended" => !has_all,
            _ => !untitled.is_empty(),
        };
        if !is_useful {
            continue;
        }
        let Ok(Some(record)) = from_row(kind, text(row, 2)?, None) else {
            continue;
        };
        let mut name = |call: &ExecutionId, title: &str| {
            if let Some(head) = untitled.remove(call) {
                heads[head].title = title.to_owned();
            }
        };
        match record {
            Record::CallEnded(CallEnded { call: id, .. }) => {
                untitled.insert(id, heads.len());
                heads.push(CallHead {
                    id,
                    turn: self::id(row, 3).ok().map(PromptId),
                    title: String::new(),
                    ended: timestamp(row, 0)?,
                });
            }
            Record::CallStarted { call, title, .. }
            | Record::ApprovalWanted { call, title, .. } => name(&call, &title),
            Record::Replied { reply, calls, .. } => {
                let tools = reply.parts.iter().filter_map(|part| match part {
                    AssistantPart::ToolCall(call) => Some(&call.name),
                    AssistantPart::Text(_) | AssistantPart::Thinking(_) => None,
                });
                calls
                    .iter()
                    .zip(tools)
                    .for_each(|(call, tool)| name(call, tool));
            }
            _ => {}
        }
    }
    Ok(heads)
}

/// See [`Reader::said`](crate::Reader::said).
pub(crate) fn read_said(
    db: &Connection,
    after: i64,
    most: usize,
) -> Result<Vec<(i64, Entry)>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT seq, at, kind, body FROM log
         WHERE seq > ?1 AND (
             kind IN ('turn_started', 'replied', 'cut_short')
             OR kind = 'call_ended' AND instr(body, '\"end\":\"denied\"') > 0
         ) ORDER BY seq",
    )?;
    let mut rows = statement.query([after])?;
    let mut entries = Vec::new();
    while entries.len() < most
        && let Some(row) = rows.next()?
    {
        if let Ok(Some(record)) = from_row(text(row, 2)?, text(row, 3)?, None) {
            let at = timestamp(row, 1)?;
            entries.push((row.get(0)?, Entry { at, record }));
        }
    }
    Ok(entries)
}

/// See [`Reader::starts_of_turns`](crate::Reader::starts_of_turns).
pub(crate) fn read_starts(
    db: &Connection,
    id_ends_with: &str,
) -> Result<Option<(i64, i64)>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT min(first), max(first) FROM turns WHERE substr(id, -length(?1)) = ?1",
    )?;
    let starts = statement.query_row([id_ends_with], |row| {
        let (first, last): (Option<i64>, Option<i64>) = (row.get(0)?, row.get(1)?);
        Ok(first.zip(last))
    })?;
    Ok(starts)
}

/// Earlier versions didn't have all of them.
fn has_table(db: &Connection, name: &str) -> rusqlite::Result<bool> {
    db.prepare_cached("SELECT count(*) > 0 FROM sqlite_schema WHERE name = ?1")?
        .query_row([name], |row| row.get(0))
}

/// The oldest first. Leaves out those that only a newer version understands.
pub(crate) fn read_branches(db: &Connection) -> Result<Vec<Branch>, StoreError> {
    if !has_table(db, "branches")? {
        return Ok(Vec::new());
    }
    let mut statement = db.prepare_cached("SELECT branch FROM branches")?;
    let mut rows = statement.query([])?;
    let mut branches: Vec<Branch> = Vec::new();
    while let Some(row) = rows.next()? {
        branches.extend(serde_json::from_str(text(row, 0)?).ok());
    }
    branches.sort_by_key(|branch: &Branch| (branch.created, branch.id));
    Ok(branches)
}

// Small conversions.

fn set(db: &Connection, key: &str, value: &impl Serialize) -> Result<(), StoreError> {
    db.prepare_cached(
        "INSERT INTO info (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
    )?
    .execute(params![key, json(value)?])?;
    Ok(())
}

/// If nothing changes, SQLite writes nothing, and then it doesn't wait for the disk either. It always writes this.
fn write_something(db: &Connection) -> rusqlite::Result<()> {
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    db.pragma_update(None, "user_version", version)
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

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use serde_json::json;

    use super::*;
    use crate::disk::testing::{info, is_careful, written};

    #[test]
    fn what_was_saved_quickly_gets_to_the_disk_with_the_next_careful_change() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("session.db");
        let info = info();
        let mut file = SessionFile::create(&path, &info, &[], Safety::PowerCut).unwrap();
        let settles = |file: &mut SessionFile| {
            let before = written(&path);
            file.settle().unwrap();
            assert!(!file.is_at_risk() && is_careful(&file.db));
            written(&path) > before
        };
        assert!(!settles(&mut file));

        file.set_title("Quick", Care::Quick).unwrap();
        assert!(file.is_at_risk() && !is_careful(&file.db));
        // The disk is full, for example.
        let failed = file.save(Care::Sync, |_| Err(StoreError::NotFound));
        assert!(failed.is_err() && file.is_at_risk());
        let other = Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let start = Instant::now();
        assert!(file.settle().is_err() && file.is_at_risk());
        assert!(start.elapsed() < LOCK_PATIENCE / 2, "it has waited");
        drop(other);
        assert!(settles(&mut file));
        assert!(!settles(&mut file));

        // It's the same value, but this time, it has to stay.
        file.set_extra("read", Some(&json!(true)), Care::Quick)
            .unwrap();
        let before = written(&path);
        file.set_extra("read", Some(&json!(true)), Care::Sync)
            .unwrap();
        assert!(written(&path) > before && is_careful(&file.db));
        assert!(!settles(&mut file));

        file.set_title("Quick again", Care::Quick).unwrap();
        file.append(&[], &info, false, false).unwrap();
        assert!(!settles(&mut file));
    }
}
