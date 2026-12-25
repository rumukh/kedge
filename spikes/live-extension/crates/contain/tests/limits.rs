use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use spike_contain::{Contained, Limits};

const HOG: &str = env!("CARGO_BIN_EXE_hog");
const MIB: u64 = 1 << 20;

/// Starts it and gives the order once it's ready, so a slow start doesn't count.
fn hog(order: &str) -> (Contained, BufReader<ChildStdout>) {
    let start = Instant::now();
    let mut hog = Contained::spawn(Path::new(HOG), &[], Limits { memory: 64 * MIB }).unwrap();
    let (mut stdin, stdout) = hog.pipes();
    let mut stdout = BufReader::new(stdout);
    stdout.read_line(&mut String::new()).unwrap();
    println!("started in {:?}", start.elapsed());
    writeln!(stdin, "{order}").unwrap();
    (hog, stdout)
}

fn answer(mut stdout: impl Read) -> String {
    let mut text = String::new();
    stdout.read_to_string(&mut text).unwrap();
    text.trim().to_owned()
}

fn is_running(process: u32) -> bool {
    if cfg!(windows) {
        let filter = format!("PID eq {process}");
        let output = Command::new("tasklist")
            .args(["/NH", "/FI", &filter])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).contains(&process.to_string())
    } else {
        // An ended process stays listed as a zombie until its parent asks about it.
        std::fs::read_to_string(format!("/proc/{process}/stat"))
            .is_ok_and(|stat| !stat.contains(") Z "))
    }
}

fn wait_until(what: &str, limit: Duration, mut done: impl FnMut() -> bool) -> Duration {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < limit, "{what} took longer than {limit:?}");
        std::thread::sleep(Duration::from_millis(1));
    }
    start.elapsed()
}

#[test]
fn memory_stops_at_the_limit() {
    let (mut hog, stdout) = hog("memory");
    let reached: u64 = answer(stdout).lines().last().unwrap().parse().unwrap();
    let status = hog.wait().unwrap();
    println!("got {} MiB, ended with {status:?}", reached / MIB);
    // The process may say so itself, or the system may have ended it without a word.
    let said_so = status.code() == Some(spike_contain::inside::OUT_OF_MEMORY);
    assert!(
        said_so || hog.ran_out_of_memory(),
        "the host can't tell why it ended"
    );
    assert!(reached > 32 * MIB && reached <= 64 * MIB);
}

#[test]
fn an_endless_loop_can_be_ended() {
    let (mut hog, _stdout) = hog("loop");
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        hog.usage().unwrap().cpu > Duration::from_millis(50),
        "it isn't looping"
    );
    let start = Instant::now();
    hog.kill().unwrap();
    hog.wait().unwrap();
    println!("ended after {:?}", start.elapsed());
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn it_cannot_start_other_programs() {
    let (_hog, stdout) = hog("spawn");
    assert_eq!(answer(stdout), "refused");
}

#[test]
fn crashes_are_noticed_at_once() {
    for order in ["panic", "c-abort", "segfault", "overflow"] {
        let (mut hog, stdout) = hog(order);
        let start = Instant::now();
        assert_eq!(answer(stdout), "");
        let status = hog.wait().unwrap();
        println!("{order}: noticed after {:?}, {status:?}", start.elapsed());
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{order} took {:?}",
            start.elapsed()
        );
    }
}

#[test]
fn it_ends_when_the_host_crashes() {
    let mut host = Command::new(HOG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(host.stdin.take().unwrap(), "abandon").unwrap();
    let mut line = String::new();
    let mut stdout = BufReader::new(host.stdout.take().unwrap());
    stdout.read_line(&mut String::new()).unwrap();
    stdout.read_line(&mut line).unwrap();
    let orphan: u32 = line.trim().parse().unwrap();
    let start = Instant::now();
    assert!(
        !host.wait().unwrap().success(),
        "the host was supposed to crash"
    );
    // On Windows, a crash that nobody handles goes through error reporting first.
    println!("the host needed {:.1?} to crash", start.elapsed());
    wait_until("ending the orphan", Duration::from_secs(5), || {
        !is_running(orphan)
    });
}
