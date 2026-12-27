//! The record of what commands have really done. Only the commands themselves write it.

use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
    thread,
    time::Duration,
};

/// Written by a command as its first and its last act.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Started,
    Ended,
}

pub fn write(ledger: &Path, id: &str, act: Act) -> io::Result<()> {
    let line = format!("{id} {act:?}\n");
    let mut tries = 0;
    loop {
        // One write in append mode, so that the lines of several processes don't mix.
        let mut options = OpenOptions::new();
        let file = options.create(true).append(true).open(ledger);
        match file.and_then(|mut file| file.write_all(line.as_bytes())) {
            // A virus scanner may be looking at the file.
            Err(_) if tries < 50 => thread::sleep(Duration::from_millis(5)),
            result => return result,
        }
        tries += 1;
    }
}

/// How often each command has started and ended.
pub fn read(ledger: &Path) -> BTreeMap<String, (u32, u32)> {
    let mut counts = BTreeMap::new();
    for line in fs::read_to_string(ledger).unwrap_or_default().lines() {
        let (id, act) = line.rsplit_once(' ').expect("every line has two parts");
        let count: &mut (u32, u32) = counts.entry(id.to_owned()).or_default();
        match act {
            "Started" => count.0 += 1,
            "Ended" => count.1 += 1,
            other => panic!("the ledger has something strange: {other}"),
        }
    }
    counts
}
