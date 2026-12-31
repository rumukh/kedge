//! A real process with real files gets killed at random moments while it imports.
//!
//! `SEPULKIT_KILLS` sets the number of kills.

use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    ops::ControlFlow,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use sepulkit_import::{Importer, What};
use sepulkit_store::Store;

use crate::{
    Sepulkit, assert_same,
    copilot::{Copilot, Log, write_everything},
};

const SEPULKIT: &str = "SEPULKIT_KILL_SEPULKIT";
const COPILOT: &str = "SEPULKIT_KILL_COPILOT";

/// Not a test. It's the process that the test below starts and kills.
#[test]
fn the_importing_process() {
    let (Some(sepulkit), Some(copilot)) = (env::var_os(SEPULKIT), env::var_os(COPILOT)) else {
        return;
    };
    let sepulkit = PathBuf::from(sepulkit);
    let store = Store::open(&sepulkit, Duration::from_secs(10)).unwrap();
    let copilot = Path::new(&copilot);
    let importer = Importer::with_home(store, &sepulkit.join("import"), copilot).unwrap();
    // The test harness has started a line that it only ends after the test.
    say("\nready");
    loop {
        for found in importer.list().unwrap().sessions {
            say("starts");
            // At first, there's nothing in them.
            let _ = importer.import(found.id, |_| ControlFlow::Continue(()));
            say("done");
        }
    }
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}").unwrap();
    out.flush().unwrap();
}

#[test]
fn killing_an_import_does_no_harm() {
    let kills = env::var("SEPULKIT_KILLS").map_or(15, |kills| kills.parse().unwrap());
    let copilot = Copilot::new();
    // What Copilot is going to write.
    let logs = [1, 2, 3].map(|number| {
        let mut log = copilot.session(number);
        for _ in 0..3 {
            write_everything(&mut log);
        }
        let text = log.text();
        log.go_back_to(b"");
        (log, text)
    });
    let sepulkit = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    // Always the same, because the moments differ anyway.
    let mut random: u64 = 7;
    let mut hits = 0;
    for kill in 1..=kills {
        let mut process = Command::new(env::current_exe().unwrap())
            .args(["--exact", "kill::the_importing_process", "--nocapture"])
            .env(SEPULKIT, sepulkit.path())
            .env(COPILOT, copilot.home())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
        let is_ready = lines.any(|line| line.unwrap() == "ready");
        assert!(is_ready, "it can't start any more");
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        let end = Instant::now() + Duration::from_millis((random >> 33) % 300);
        while Instant::now() < end {
            for (log, text) in &logs {
                write_more(log, text, text.len() * kill / kills);
            }
            thread::sleep(Duration::from_millis(3));
        }
        process.kill().unwrap();
        process.wait().unwrap();
        hits += usize::from(
            lines
                .map_while(Result::ok)
                .last()
                .is_some_and(|it| it == "starts"),
        );
    }
    println!("{hits} of {kills} kills were in the middle of an import");
    assert!(hits > 0);

    for (log, text) in &logs {
        write_more(log, text, text.len());
        while log.text().len() < text.len() {
            write_more(log, text, text.len());
        }
    }
    let at_once = Sepulkit::new(&copilot);
    let survivor = Sepulkit::start(sepulkit, &copilot);
    for (log, _) in &logs {
        assert_eq!(at_once.import(log.id).unwrap().what, What::New);
        survivor.import(log.id).unwrap();
    }
    assert_same(&survivor, &at_once, "");
    let unfinished = fs::read_dir(survivor.folder.path().join("unfinished"));
    assert_eq!(unfinished.map_or(0, |files| files.count()), 0);
}

/// Copilot writes a bit more, but not beyond this.
fn write_more(log: &Log, text: &[u8], end: usize) {
    let written = log.text().len();
    log.raw(&text[written..end.max(written).min(written + 700)]);
}
