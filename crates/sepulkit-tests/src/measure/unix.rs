use std::{io, process::Command};

use super::Process;

pub fn processes() -> io::Result<Vec<Process>> {
    let columns = "pid=,ppid=,stat=,comm=";
    let output = Command::new("ps").args(["-axo", columns]).output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let read = |line: &str| {
        let mut rest = line.trim_start();
        let mut next = || {
            let (word, after) = rest.split_once(char::is_whitespace)?;
            rest = after.trim_start();
            Some(word)
        };
        let id = next()?.parse().ok()?;
        let parent = next()?.parse().ok()?;
        let is_dead = next()?.starts_with('Z');
        // macOS has the whole path here.
        let name = rest.trim_end().rsplit('/').next()?;
        let name = name.trim_end_matches(" <defunct>").to_owned();
        Some(Process {
            id,
            parent,
            name,
            is_dead,
            // It takes so long until somebody else gets a number again that it doesn't matter.
            started: 0,
        })
    };
    let all: Vec<Process> = text.lines().filter_map(read).collect();
    match all.is_empty() {
        true => Err(io::Error::other(format!("`ps` says nothing: {output:?}"))),
        // `ps` itself is gone by now.
        false => Ok(all.into_iter().filter(|it| it.name != "ps").collect()),
    }
}
