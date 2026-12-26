//! The host process: watches one extension file and talks to the app over its input and output.

use std::io::{stdin, stdout};
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result};
use notify::{RecursiveMode, Watcher as _};
use serde::{Deserialize, Serialize};
use spike_host::{Host, Programs, RUNTIME_MEMORY, Update};
use spike_protocol::{read, ui, write};

/// A file counts as saved when nothing has happened to it for this long. Editors write in steps.
const QUIET: Duration = Duration::from_millis(10);

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToHost {
    Event(ui::Event),
    /// Answered at once, to see that the host is well.
    Ping(u64),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToApp {
    Update(Update),
    Pong(u64),
}

pub fn run(file: &Path) -> Result<()> {
    let folder = std::env::current_exe()?;
    let program = |name: &str| {
        let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        folder.with_file_name(name)
    };
    let programs = Programs {
        builder: program("builder"),
        runtime: program("runtime"),
        runtime_memory: RUNTIME_MEMORY,
    };
    let (sender, updates) = channel();
    let host = Host::new(&programs, sender)?;

    let (out, to_send) = channel::<ToApp>();
    std::thread::spawn(move || {
        let mut output = stdout().lock();
        for message in to_send {
            if write(&mut output, &message).is_err() {
                // The app is gone, and this process has no other purpose here.
                std::process::exit(0);
            }
        }
    });
    let forward = out.clone();
    std::thread::spawn(move || {
        for update in updates {
            if forward.send(ToApp::Update(update)).is_err() {
                break;
            }
        }
    });

    let (changed, changes) = channel();
    let mut watcher = notify::recommended_watcher(move |event| {
        // Only that something happened matters. What it was, the file itself says.
        let _: Result<(), _> = changed.send(event);
    })?;
    // The folder, because a file that is replaced takes its watch along.
    let folder = file.parent().context("the file has no folder")?;
    watcher.watch(folder, RecursiveMode::NonRecursive)?;

    std::thread::scope(|scope| {
        let saver = &host;
        scope.spawn(move || save_changes(saver, file, &changes));
        let mut input = stdin().lock();
        while let Ok(Some(message)) = read(&mut input) {
            match message {
                ToHost::Event(event) => host.event(event),
                ToHost::Ping(number) => {
                    let _ = out.send(ToApp::Pong(number));
                }
            }
        }
        // The app is gone.
        std::process::exit(0);
    })
}

fn save_changes(host: &Host, file: &Path, changes: &Receiver<notify::Result<notify::Event>>) {
    let mut last = String::new();
    loop {
        // Not there yet is fine. It will be.
        if let Ok(source) = std::fs::read_to_string(file)
            && source != last
        {
            let saved = std::fs::metadata(file).and_then(|data| data.modified());
            host.save(
                source.clone(),
                micros(saved.unwrap_or_else(|_| SystemTime::now())),
            );
            last = source;
        }
        if changes.recv().is_err() {
            return;
        }
        while changes.recv_timeout(QUIET).is_ok() {}
    }
}

fn micros(time: SystemTime) -> u64 {
    let time = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(time.as_micros()).unwrap_or(u64::MAX)
}
