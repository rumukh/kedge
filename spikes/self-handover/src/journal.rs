//! The supervisor's memory: a file that only ever grows.
//!
//! Appending avoids replacing a file, which is where the virus scanner tends to get in the way.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{hash, now_ms, retry};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Preflight,
    Draining,
    Releasing,
    TakingOver,
    Probation,
    RollingBack,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "record", rename_all = "snake_case")]
pub enum Record {
    /// A supervisor started, for the first time or again.
    Supervisor {
        pid: u32,
        created: u64,
    },
    /// The version to run at the very beginning.
    Current {
        version: String,
    },
    /// A host was started. Saved before the job that would kill it is defused.
    Host {
        instance: String,
        version: String,
        pid: u32,
        created: u64,
        standby: bool,
    },
    Requested {
        swap: String,
        version: String,
    },
    /// `detail` is the reason when rolling back.
    Stage {
        swap: String,
        stage: Stage,
        detail: String,
    },
    /// The current version kept failing after its probation, so `to` is the current one again.
    Reverted {
        swap: String,
        version: String,
        to: String,
        detail: String,
    },
    /// With `ok`, this version is the current one from here on. One record, so it can't be half done.
    Finished {
        swap: String,
        version: String,
        ok: bool,
        detail: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub at_ms: u64,
    #[serde(flatten)]
    pub record: Record,
}

/// Reads the complete records of a journal that may be in use. Changes nothing.
pub fn read(path: &Path) -> io::Result<Vec<Entry>> {
    let content = std::fs::read(path)?;
    Ok(content
        .split_inclusive(|byte| *byte == b'\n')
        .map_while(parse)
        .collect())
}

pub struct Journal(File);

impl Journal {
    /// Reads all complete records and cuts off one that was only partly written when the power went.
    pub fn open(path: &Path) -> io::Result<(Journal, Vec<Entry>)> {
        let mut file = retry("open journal", || {
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)
        })?;
        let mut content = Vec::new();
        file.read_to_end(&mut content)?;

        let mut entries = Vec::new();
        let mut valid = 0;
        for line in content.split_inclusive(|byte| *byte == b'\n') {
            let Some(entry) = parse(line) else { break };
            entries.push(entry);
            valid += line.len();
        }
        if valid < content.len() {
            eprintln!(
                "journal: dropped {} bytes of an incomplete record",
                content.len() - valid
            );
            file.set_len(valid as u64)?;
        }
        file.seek(SeekFrom::Start(valid as u64))?;
        Ok((Journal(file), entries))
    }

    /// The record is on the disk when this returns.
    pub fn append(&mut self, record: Record) -> io::Result<()> {
        let json = serde_json::to_string(&Entry {
            at_ms: now_ms(),
            record,
        })?;
        self.0
            .write_all(format!("{} {json}\n", &hash(json.as_bytes())[..8]).as_bytes())?;
        self.0.sync_data()
    }
}

fn parse(line: &[u8]) -> Option<Entry> {
    let line = std::str::from_utf8(line).ok()?.strip_suffix('\n')?;
    let (sum, json) = line.split_once(' ')?;
    (hash(json.as_bytes())[..8] == *sum).then(|| serde_json::from_str(json).ok())?
}
