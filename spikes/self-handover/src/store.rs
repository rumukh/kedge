//! One SQLite file per session. Everything is saved here before it's acted on, acknowledged or shown.
//!

use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::proto::Event;
use crate::pulse::Disk;
use crate::{BUILD, Flavour, flavour, hash};

pub type Result<T> = rusqlite::Result<T>;

const UNKNOWN: &str =
    "Outcome unknown: Sepulkit stopped while this command was running. Check before repeating it.";

/// How long to wait for a file that something else has locked.
const PATIENCE: Duration = Duration::from_secs(3);

/// One answer of the model: commands to run, or a final text.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Reply {
    pub think_ms: u64,
    pub commands: Vec<String>,
    pub say: String,
}

#[derive(Clone, Debug)]
pub struct Call {
    pub id: String,
    pub command: String,
}

/// What a session has to do next.
pub enum Next {
    Nothing,
    /// Never started, so they're safe to run. Call `start` for each one right before it runs.
    Run(Vec<Call>),
    /// Ask the model. `items` is everything it has been sent so far plus what's new.
    Ask {
        prompt: String,
        items: Vec<String>,
    },
}

/// The sessions that may have unfinished work. It can name too many, but never too few: a session is added before
/// its first prompt is saved, and removed only when a host has seen that everything is done.
pub struct Index(Connection);

impl Index {
    /// Without a complete index, any session might have unfinished work, so it starts with `everything`. In one
    /// transaction, because an empty index would make a host forget work.
    pub fn open(path: &Path, everything: impl FnOnce() -> Vec<String>) -> Result<Index> {
        let _disk = Disk::start();
        let index = Index(connect(path)?);
        let version: i64 = index
            .0
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version < 1 {
            let tx = index.0.unchecked_transaction()?;
            tx.execute_batch(
                "CREATE TABLE unfinished (id TEXT PRIMARY KEY);
                 CREATE TABLE damaged (id TEXT PRIMARY KEY, reason TEXT NOT NULL);
                 CREATE TABLE handovers (id TEXT PRIMARY KEY, session TEXT NOT NULL);
                 PRAGMA user_version = 1;",
            )?;
            for id in everything() {
                tx.execute("INSERT INTO unfinished (id) VALUES (?1)", [id])?;
            }
            tx.commit()?;
        }
        Ok(index)
    }

    pub fn all(&self) -> Result<Vec<String>> {
        let _disk = Disk::start();
        self.0
            .prepare("SELECT id FROM unfinished ORDER BY id")?
            .query_map([], |row| row.get(0))?
            .collect()
    }

    /// The current version can't open this session. That's no reason to reject the next version.
    pub fn set_damaged(&self, id: &str, reason: &str) -> Result<()> {
        let _disk = Disk::start();
        self.0
            .execute(
                "INSERT OR REPLACE INTO damaged (id, reason) VALUES (?1, ?2)",
                [id, reason],
            )
            .map(drop)
    }

    pub fn is_damaged(&self, id: &str) -> Result<bool> {
        let _disk = Disk::start();
        self.0.query_row(
            "SELECT EXISTS (SELECT 1 FROM damaged WHERE id = ?1)",
            [id],
            |row| row.get(0),
        )
    }

    /// Remembers which session asked, because it may be closed by the time the handover ends.
    pub fn add_handover(&self, swap: &str, session: &str) -> Result<()> {
        let _disk = Disk::start();
        self.0
            .execute(
                "INSERT OR REPLACE INTO handovers (id, session) VALUES (?1, ?2)",
                [swap, session],
            )
            .map(drop)
    }

    pub fn who_asked(&self, swap: &str) -> Result<Option<String>> {
        let _disk = Disk::start();
        self.0
            .query_row(
                "SELECT session FROM handovers WHERE id = ?1",
                [swap],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn add(&self, ids: &[String]) -> Result<()> {
        let _disk = Disk::start();
        self.change("INSERT OR IGNORE INTO unfinished (id) VALUES (?1)", ids)
    }

    pub fn remove(&self, ids: &[String]) -> Result<()> {
        let _disk = Disk::start();
        self.change("DELETE FROM unfinished WHERE id = ?1", ids)
    }

    fn change(&self, sql: &str, ids: &[String]) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        for id in ids {
            tx.execute(sql, [id])?;
        }
        tx.commit()
    }
}

/// If something else has the file locked at this moment, SQLite opens it read-only without saying so, and only the
/// first write fails. So that counts as a failure here, and it's tried again for a while.
fn connect(path: &Path) -> Result<Connection> {
    let start = Instant::now();
    let mut failures = 0;
    let db = loop {
        let result = Connection::open(path).and_then(|db| Ok((db.is_readonly("main")?, db)));
        match result {
            Ok((false, db)) => break db,
            Ok((true, _)) if start.elapsed() > PATIENCE => {
                return Err(rusqlite::Error::InvalidQuery);
            }
            Err(error) if start.elapsed() > PATIENCE => return Err(error),
            Ok((true, _)) | Err(_) => {
                failures += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };
    if failures > 0 {
        eprintln!(
            "RETRIED open database: {failures} times, {} ms",
            start.elapsed().as_millis()
        );
    }
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;")?;
    Ok(db)
}

pub struct Store(Connection);

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        let _disk = Disk::start();
        let mut db = connect(path)?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;

        // Changes only ever add. A file from a newer version is fine, so there's no check for one.
        let tx = begin(&mut db)?;
        if version < 1 {
            tx.execute_batch(
                "CREATE TABLE events (seq INTEGER PRIMARY KEY, kind TEXT NOT NULL, body TEXT NOT NULL, build TEXT NOT NULL);
                 CREATE TABLE prompts (id TEXT PRIMARY KEY, seq INTEGER NOT NULL, text TEXT NOT NULL, state TEXT NOT NULL);
                 CREATE TABLE calls (id TEXT PRIMARY KEY, prompt TEXT NOT NULL, step INTEGER NOT NULL,
                     position INTEGER NOT NULL, command TEXT NOT NULL, state TEXT NOT NULL, result TEXT);
                 -- Exactly what the model was sent, piece by piece. Later versions may write new pieces
                 -- differently, but the old ones are sent again as they are.
                 CREATE TABLE items (n INTEGER PRIMARY KEY, text TEXT NOT NULL, build TEXT NOT NULL);
                 CREATE TABLE requests (n INTEGER PRIMARY KEY, items INTEGER NOT NULL, hash TEXT NOT NULL, build TEXT NOT NULL);
                 CREATE TABLE handovers (id TEXT PRIMARY KEY, call TEXT NOT NULL, version TEXT NOT NULL,
                     state TEXT NOT NULL, notice TEXT);
                 PRAGMA user_version = 1;",
            )?;
            tell(&tx, &format!("system: You are Sepulkit, build {BUILD}."))?;
        }
        if version < 2 && flavour() != Flavour::Base {
            tx.execute_batch(
                "ALTER TABLE calls ADD COLUMN duration_ms INTEGER;
                 CREATE TABLE labels (name TEXT PRIMARY KEY, value TEXT NOT NULL);
                 PRAGMA user_version = 2;",
            )?;
            record(
                &tx,
                "labels_added",
                &json!({"about": "a kind of event that the base version doesn't know"}),
            )?;
        }
        tx.commit()?;
        Ok(Store(db))
    }

    /// Called when a host takes the session over. What was running is never run again.
    pub fn recover(&mut self) -> Result<usize> {
        let _disk = Disk::start();
        let tx = begin(&mut self.0)?;
        if flavour() == Flavour::WrongReruns {
            let count = tx.execute(
                "UPDATE calls SET state = 'planned' WHERE state = 'started'",
                [],
            )?;
            tx.commit()?;
            return Ok(count);
        }
        let lost: Vec<String> = tx
            .prepare(
                "SELECT id FROM calls WHERE state = 'started' ORDER BY prompt, step, position",
            )?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_>>()?;
        for call in &lost {
            end(&tx, call, "unknown", &json!(UNKNOWN))?;
        }
        tx.commit()?;
        Ok(lost.len())
    }

    /// Saves a prompt once, however often it's sent. Returns its event number and whether it was a repeat.
    pub fn accept(&mut self, id: &str, text: &str) -> Result<(i64, bool)> {
        let _disk = Disk::start();
        let tx = begin(&mut self.0)?;
        let known = tx
            .query_row("SELECT seq FROM prompts WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?;
        if let Some(seq) = known {
            if flavour() == Flavour::WrongRepeats {
                drop(tx);
                return self.accept(&format!("{id}x"), text);
            }
            return Ok((seq, true));
        }
        let seq = record(&tx, "prompt", &json!({"id": id, "text": text}))?;
        if flavour() == Flavour::WrongForgets && seq % 7 == 0 {
            return Ok((seq, false));
        }
        tx.execute(
            "INSERT INTO prompts (id, seq, text, state) VALUES (?1, ?2, ?3, 'queued')",
            params![id, seq, text],
        )?;
        tx.commit()?;
        Ok((seq, false))
    }

    /// Whether every prompt has been run to its end.
    pub fn is_done(&self) -> Result<bool> {
        let _disk = Disk::start();
        self.0.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM prompts WHERE state != 'done')",
            [],
            |row| row.get(0),
        )
    }

    /// Decides from the saved state alone, so any version of the host comes to the same answer.
    pub fn next_step(&mut self) -> Result<Next> {
        let _disk = Disk::start();
        let tx = begin(&mut self.0)?;
        let running: Option<String> = tx
            .query_row(
                "SELECT id FROM prompts WHERE state = 'running'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let prompt = match running {
            Some(prompt) => prompt,
            None => {
                let queued: Option<(String, String)> = tx
                    .query_row(
                        "SELECT id, text FROM prompts WHERE state = 'queued' ORDER BY seq LIMIT 1",
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?;
                let Some((id, text)) = queued else {
                    return Ok(Next::Nothing);
                };
                tx.execute("UPDATE prompts SET state = 'running' WHERE id = ?1", [&id])?;
                record(&tx, "prompt_started", &json!({"id": id}))?;
                tell(&tx, &format!("user: {text}"))?;
                id
            }
        };

        let planned: Vec<Call> = tx
            .prepare("SELECT id, command FROM calls WHERE prompt = ?1 AND state = 'planned' ORDER BY step, position")?
            .query_map([&prompt], |row| Ok(Call { id: row.get(0)?, command: row.get(1)? }))?
            .collect::<Result<_>>()?;
        if !planned.is_empty() {
            return Ok(Next::Run(planned));
        }
        let started: i64 = tx.query_row(
            "SELECT count(*) FROM calls WHERE prompt = ?1 AND state = 'started'",
            [&prompt],
            |row| row.get(0),
        )?;
        if started > 0 {
            return Ok(Next::Nothing);
        }

        // Between two steps is the only place for a notice: results must directly follow the commands.
        let notices: Vec<String> = tx
            .prepare("SELECT notice FROM handovers WHERE notice IS NOT NULL ORDER BY rowid")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_>>()?;
        for notice in notices {
            tell(&tx, &format!("host: {notice}"))?;
        }
        tx.execute("UPDATE handovers SET notice = NULL", [])?;

        let items: Vec<String> = tx
            .prepare("SELECT text FROM items ORDER BY n")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_>>()?;
        tx.execute(
            "INSERT INTO requests (items, hash, build) VALUES (?1, ?2, ?3)",
            params![items.len() as i64, hash(items.join("\n").as_bytes()), BUILD],
        )?;
        tx.commit()?;
        Ok(Next::Ask { prompt, items })
    }

    /// Saves the model's answer. Its commands are only planned at this point.
    pub fn save_reply(&mut self, prompt: &str, reply: &Reply) -> Result<()> {
        let _disk = Disk::start();
        let tx = begin(&mut self.0)?;
        record(&tx, "reply", &json!({"prompt": prompt, "reply": reply}))?;
        tell(&tx, &format!("assistant: {}", json!(reply)))?;
        let step: i64 = tx.query_row(
            "SELECT coalesce(max(step), 0) + 1 FROM calls WHERE prompt = ?1",
            [prompt],
            |row| row.get(0),
        )?;
        for (position, command) in reply.commands.iter().enumerate() {
            tx.execute(
                "INSERT INTO calls (id, prompt, step, position, command, state) VALUES (?1, ?2, ?3, ?4, ?5, 'planned')",
                params![format!("{prompt}.{step}.{position}"), prompt, step, position as i64, command],
            )?;
        }
        if reply.commands.is_empty() {
            tx.execute("UPDATE prompts SET state = 'done' WHERE id = ?1", [prompt])?;
            record(&tx, "prompt_done", &json!({"id": prompt}))?;
        }
        tx.commit()
    }

    /// Must be on disk before the command runs. From here on it's never run again.
    pub fn start(&mut self, call: &Call) -> Result<()> {
        let _disk = Disk::start();
        let tx = begin(&mut self.0)?;
        let changed = tx.execute(
            "UPDATE calls SET state = 'started' WHERE id = ?1 AND state = 'planned'",
            [&call.id],
        )?;
        if changed != 1 {
            return Err(rusqlite::Error::StatementChangedRows(changed));
        }
        record(
            &tx,
            "call_started",
            &json!({"id": call.id, "command": call.command}),
        )?;
        tx.commit()
    }

    /// `state` is `finished` or `interrupted`.
    pub fn finish(&mut self, call: &str, state: &str, result: &Value) -> Result<()> {
        let _disk = Disk::start();
        let tx = begin(&mut self.0)?;
        end(&tx, call, state, result)?;
        tx.commit()
    }

    pub fn save_handover(&mut self, swap: &str, call: &str, version: &str) -> Result<()> {
        let _disk = Disk::start();
        let tx = begin(&mut self.0)?;
        tx.execute(
            "INSERT INTO handovers (id, call, version, state) VALUES (?1, ?2, ?3, 'pending')",
            params![swap, call, version],
        )?;
        record(
            &tx,
            "handover_requested",
            &json!({"swap": swap, "version": version}),
        )?;
        tx.commit()
    }

    /// The handovers this session asked for that aren't settled yet, as ID and version. There can be two: one on
    /// probation and the next one.
    pub fn open_handovers(&self) -> Result<Vec<(String, String)>> {
        let _disk = Disk::start();
        self.0
            .prepare("SELECT id, version FROM handovers WHERE state IN ('pending', 'arrived') ORDER BY rowid")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    }

    /// The version that was asked for is running now, on probation.
    pub fn arrive(&mut self, swap: &str) -> Result<()> {
        let _disk = Disk::start();
        self.settle_handover(swap, "'pending'", "arrived", |version| {
            Some(format!("Now running version {version}."))
        })
        .map(drop)
    }

    /// How the handover ended. Can still turn into a failure long after it was kept. Returns false if this session
    /// didn't ask for it or already knows.
    pub fn conclude(&mut self, swap: &str, ok: bool, detail: &str) -> Result<bool> {
        let _disk = Disk::start();
        if ok {
            return self.settle_handover(swap, "'pending', 'arrived'", "kept", |_| None);
        }
        self.settle_handover(swap, "'pending', 'arrived', 'kept'", "undone", |version| {
            Some(format!(
                "The handover to version {version} failed, the previous version is running. Reason: {detail}"
            ))
        })
    }
    fn settle_handover(
        &mut self,
        swap: &str,
        from: &str,
        to: &str,
        notice: impl FnOnce(&str) -> Option<String>,
    ) -> Result<bool> {
        let tx = begin(&mut self.0)?;
        let version: Option<String> = tx
            .query_row(
                &format!("SELECT version FROM handovers WHERE id = ?1 AND state IN ({from})"),
                [swap],
                |row| row.get(0),
            )
            .optional()?;
        let Some(version) = version else {
            return Ok(false);
        };
        let notice = notice(&version);
        tx.execute(
            "UPDATE handovers SET state = ?2, notice = CASE WHEN ?3 IS NULL THEN notice
                 ELSE coalesce(notice || ' ', '') || ?3 END WHERE id = ?1",
            params![swap, to, notice],
        )?;
        record(
            &tx,
            &format!("handover_{to}"),
            &json!({"swap": swap, "version": version, "notice": notice}),
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn events_after(&self, seq: i64) -> Result<Vec<Event>> {
        let _disk = Disk::start();
        self.0
            .prepare_cached(
                "SELECT seq, kind, body, build FROM events WHERE seq > ?1 ORDER BY seq",
            )?
            .query_map([seq], |row| {
                let body: String = row.get(2)?;
                Ok(Event {
                    seq: row.get(0)?,
                    kind: row.get(1)?,
                    body: serde_json::from_str(&body).unwrap_or(Value::String(body)),
                    build: row.get(3)?,
                })
            })?
            .collect()
    }

    /// Part of the health check: can this version read the newest event and still write?
    pub fn check(&mut self) -> Result<()> {
        let _disk = Disk::start();
        let tx = begin(&mut self.0)?;
        tx.query_row(
            "SELECT seq FROM events ORDER BY seq DESC LIMIT 1",
            [],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
        record(&tx, "health_check", &json!({}))?;
        // Leaves no trace, but only gets here if writing works.
        tx.rollback()
    }
}

fn begin(db: &mut Connection) -> Result<Transaction<'_>> {
    db.transaction_with_behavior(TransactionBehavior::Immediate)
}

fn record(tx: &Transaction<'_>, kind: &str, body: &Value) -> Result<i64> {
    tx.query_row(
        "INSERT INTO events (seq, kind, body, build)
             VALUES ((SELECT coalesce(max(seq), 0) + 1 FROM events), ?1, ?2, ?3) RETURNING seq",
        params![kind, body.to_string(), BUILD],
        |row| row.get(0),
    )
}

fn tell(tx: &Transaction<'_>, text: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO items (text, build) VALUES (?1, ?2)",
        params![text, BUILD],
    )
    .map(drop)
}

/// Ends a command that was started. When it's the last one of its step, the model gets all results in the order
/// of the commands, not in the order they happened to end.
fn end(tx: &Transaction<'_>, call: &str, state: &str, result: &Value) -> Result<()> {
    let changed = tx.execute(
        "UPDATE calls SET state = ?2, result = ?3 WHERE id = ?1 AND state = 'started'",
        params![call, state, result.to_string()],
    )?;
    if changed == 0 {
        return Ok(());
    }
    record(
        tx,
        &format!("call_{state}"),
        &json!({"id": call, "result": result}),
    )?;

    let (prompt, step): (String, i64) = tx.query_row(
        "SELECT prompt, step FROM calls WHERE id = ?1",
        [call],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let results: Vec<(String, String, Option<String>)> = tx
        .prepare(
            "SELECT id, state, result FROM calls WHERE prompt = ?1 AND step = ?2 ORDER BY position",
        )?
        .query_map(params![prompt, step], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<Result<_>>()?;
    if results
        .iter()
        .all(|(_, state, _)| state != "planned" && state != "started")
    {
        for (id, state, result) in results {
            tell(
                tx,
                &format!("tool: {id} {state} {}", result.unwrap_or_default()),
            )?;
        }
    }
    Ok(())
}
