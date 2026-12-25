//! Reads what's on disk after everything was stopped without warning, and compares it with what the clients were
//! told and with the ledger, which only the commands themselves write to.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::error::Error;
use std::fs;

use rusqlite::{Connection, params};
use self_handover::proto::Event;
use self_handover::store::Reply;
use self_handover::{Root, hash};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::Seen;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Default, Serialize)]
pub struct Totals {
    pub sessions: usize,
    pub events: usize,
    pub prompts: usize,
    pub commands: usize,
    pub unknown: usize,
    pub interrupted: usize,
    /// Prompts that a client sent again although they had been saved.
    pub repeated_prompts: u32,
    /// Times a client had to start the supervisor.
    pub rescues: u32,
}

#[derive(Deserialize)]
pub struct Script {
    pub steps: Vec<Reply>,
}

struct Row {
    id: String,
    command: String,
    state: String,
    result: Value,
}

pub fn ledger(root: &Root) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for line in fs::read_to_string(root.0.join("ledger.txt"))
        .unwrap_or_default()
        .lines()
    {
        *counts
            .entry(line.split(' ').next().unwrap_or_default().to_owned())
            .or_default() += 1;
    }
    counts
}

/// Returns what was found, and every rule that was broken.
pub fn check(root: &Root, clients: &[Seen]) -> Result<(Totals, Vec<String>)> {
    let mut totals = Totals::default();
    let mut broken = Vec::new();
    let mut ledger = ledger(root);

    let sent: BTreeMap<&String, _> = clients.iter().flat_map(|client| &client.prompts).collect();
    let mut stored = HashSet::new();
    for file in fs::read_dir(root.sessions())? {
        let path = file?.path();
        if path.extension().is_none_or(|extension| extension != "db") {
            continue;
        }
        let session = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mut fail = |text: String| broken.push(format!("{session}: {text}"));
        let db = Connection::open(&path)?;
        totals.sessions += 1;

        let sound: String = db.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        if sound != "ok" {
            fail(format!("damaged file: {sound}"));
        }

        let events: Vec<Event> = db
            .prepare("SELECT seq, kind, body, build FROM events ORDER BY seq")?
            .query_map([], |row| {
                let body: String = row.get(2)?;
                let body = serde_json::from_str(&body).unwrap_or(Value::String(body));
                Ok(Event {
                    seq: row.get(0)?,
                    kind: row.get(1)?,
                    body,
                    build: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        totals.events += events.len();
        if events
            .iter()
            .zip(1..)
            .any(|(event, expected)| event.seq != expected)
        {
            fail("event numbers have gaps".into());
        }

        // Everything a client was shown is still there, unchanged.
        for seen in clients
            .iter()
            .filter_map(|client| client.events.get(&session))
        {
            if seen.len() > events.len()
                || seen
                    .iter()
                    .zip(&events)
                    .any(|(seen, stored)| seen != stored)
            {
                fail("a client was shown something that isn't in the file".into());
            }
        }

        // What the model was sent is only ever extended.
        let items: Vec<String> = db
            .prepare("SELECT text FROM items ORDER BY n")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let requests: Vec<(i64, String)> = db
            .prepare("SELECT items, hash FROM requests ORDER BY n")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if requests.windows(2).any(|pair| pair[1].0 < pair[0].0)
            || requests.iter().any(|(count, expected)| {
                hash(items[..*count as usize].join("\n").as_bytes()) != *expected
            })
        {
            fail("what was sent to the model changed afterwards".into());
        }

        let prompts: Vec<(String, i64, String, String)> = db
            .prepare("SELECT id, seq, text, state FROM prompts ORDER BY seq")?
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for (id, seq, text, state) in prompts {
            totals.prompts += 1;
            stored.insert(id.clone());
            let count = |kind: &str| {
                events
                    .iter()
                    .filter(|event| event.kind == kind && event.body["id"] == *id)
                    .count()
            };
            if (
                count("prompt"),
                count("prompt_started"),
                count("prompt_done"),
            ) != (1, 1, 1)
                || state != "done"
            {
                fail(format!("prompt {id} wasn't run exactly once, it's {state}"));
            }
            match sent.get(&id) {
                // Written by the test itself before the first start.
                None if id.starts_with("f-") => {}
                None => fail(format!("prompt {id} was never sent")),
                Some(sent) if sent.text != text || sent.session != session => {
                    fail(format!("prompt {id} was changed"))
                }
                Some(sent)
                    if sent
                        .accepted
                        .as_ref()
                        .is_some_and(|accepted| accepted.seq != seq) =>
                {
                    fail(format!("prompt {id} was acknowledged with another number"));
                }
                Some(_) => {}
            }

            let calls: Vec<Row> = db
                .prepare("SELECT id, command, state, result FROM calls WHERE prompt = ?1 ORDER BY step, position")?
                .query_map(params![id], |row| {
                    let result: Option<String> = row.get(3)?;
                    let result = result.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null);
                    Ok(Row { id: row.get(0)?, command: row.get(1)?, state: row.get(2)?, result })
                })?
                .collect::<rusqlite::Result<_>>()?;
            let script = serde_json::from_str::<Script>(&text)
                .map(|script| script.steps)
                .unwrap_or_default();
            if !script
                .iter()
                .flat_map(|step| &step.commands)
                .eq(calls.iter().map(|call| &call.command))
            {
                fail(format!(
                    "the commands of prompt {id} aren't the ones the model asked for, in that order"
                ));
            }

            for Row {
                id,
                command,
                state,
                result,
            } in calls
            {
                totals.commands += 1;
                let ran = ledger.remove(&id).unwrap_or(0);
                if ran > 1 {
                    fail(format!("command {id} ran {ran} times"));
                }
                match state.as_str() {
                    "finished" => {
                        let recorded = command.starts_with("probe effect") && result["code"] == 0;
                        if recorded && ran != 1 {
                            fail(format!("command {id} is finished but ran {ran} times"));
                        }
                    }
                    "interrupted" => totals.interrupted += 1,
                    "unknown" => {
                        totals.unknown += 1;
                        let start = format!("tool: {id} unknown ");
                        if !items.iter().any(|item| {
                            item.starts_with(&start) && item.contains("Check before repeating")
                        }) {
                            fail(format!(
                                "the model wasn't told that the outcome of {id} is unknown"
                            ));
                        }
                    }
                    _ => fail(format!("command {id} is still {state}")),
                }
            }
        }

        // The last one may still be on probation. Any before that must have come to an end.
        let open: i64 = db.query_row(
            "SELECT count(*) FROM handovers WHERE state = 'pending'
                 OR state = 'arrived' AND rowid < (SELECT max(rowid) FROM handovers)",
            [],
            |row| row.get(0),
        )?;
        if open > 0 {
            fail(format!("{open} handover requests were never answered"));
        }
    }

    for client in clients {
        totals.rescues += client.rescues;
        totals.repeated_prompts += client
            .prompts
            .values()
            .map(|sent| sent.duplicates)
            .sum::<u32>();
        broken.extend(client.faults.iter().cloned());
        for (id, sent) in &client.prompts {
            if sent.accepted.is_some() && !stored.contains(id) {
                broken.push(format!(
                    "{}: prompt {id} was acknowledged and is lost",
                    sent.session
                ));
            } else if sent.accepted.is_none() {
                broken.push(format!(
                    "{}: prompt {id} was never acknowledged",
                    sent.session
                ));
            }
        }
    }
    // Labels that aren't command IDs belong to the scenario.
    for label in ledger.keys().filter(|label| label.starts_with("p-")) {
        broken.push(format!("command {label} ran, but no session knows it"));
    }
    Ok((totals, broken))
}
