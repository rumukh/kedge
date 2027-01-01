use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{ChildStdout, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use sepulkit_contain::{Contained, Limits};

const HOG: &str = env!("CARGO_BIN_EXE_sepulkit-contain-hog");
const MIB: u64 = 1 << 20;

/// Starts it and gives the order once it's ready, so that a slow start doesn't count.
fn hog(order: &str) -> (Contained, BufReader<ChildStdout>) {
    let limits = Limits { memory: 64 * MIB };
    let mut hog = Contained::spawn(Path::new(HOG), limits).unwrap();
    let (mut stdin, stdout) = hog.pipes().unwrap();
    let mut stdout = BufReader::new(stdout);
    stdout.read_line(&mut String::new()).unwrap();
    writeln!(stdin, "{order}").unwrap();
    (hog, stdout)
}

fn answer(mut stdout: impl Read) -> String {
    let mut text = String::new();
    stdout.read_to_string(&mut text).unwrap();
    text.trim().to_owned()
}

/// macOS can't do this, see `Contained::is_too_large`.
#[cfg(not(target_os = "macos"))]
#[test]
fn memory_stops_at_the_limit() {
    let (mut hog, stdout) = hog("memory");
    let reached: u64 = answer(stdout).lines().last().unwrap().parse().unwrap();
    let status = hog.wait().unwrap();
    // The process may say so itself, or the system may have ended it without a word.
    let said_so = status.code() == Some(sepulkit_contain::inside::OUT_OF_MEMORY);
    assert!(said_so || hog.ran_out_of_memory(), "{status:?}");
    assert!(reached > 32 * MIB && reached <= 64 * MIB, "{reached}");
}

#[cfg(target_os = "macos")]
#[test]
fn too_much_memory_is_noticed() {
    let (hog, _stdout) = hog("memory");
    let start = Instant::now();
    while !hog.is_too_large() {
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn an_endless_loop_can_be_ended() {
    let (mut hog, _stdout) = hog("loop");
    let start = Instant::now();
    while hog.usage().unwrap().cpu < Duration::from_millis(50) {
        assert!(start.elapsed() < Duration::from_secs(9), "it isn't looping");
        thread::sleep(Duration::from_millis(5));
    }
    hog.kill().unwrap();
    hog.wait().unwrap();
}

#[test]
fn it_cannot_start_other_programs() {
    let (_hog, stdout) = hog("spawn");
    // As root, Linux and macOS don't count processes. Nobody should run the host as root anyway.
    let answer = answer(stdout);
    #[cfg(unix)]
    if rustix::process::geteuid().is_root() {
        return;
    }
    assert_eq!(answer, "refused");
}

#[test]
fn crashes_are_noticed_at_once() {
    for order in ["panic", "abort", "segfault", "overflow"] {
        let (mut hog, stdout) = hog(order);
        let start = Instant::now();
        assert_eq!(answer(stdout), "", "{order}");
        let status = hog.wait().unwrap();
        assert!(!status.success(), "{order}");
        // Windows would otherwise keep the process for its error report.
        let took = start.elapsed();
        assert!(took < Duration::from_secs(5), "{order} took {took:?}");
    }
}

/// Windows still lets it run for a moment, but it can't do much then.
#[cfg(windows)]
#[test]
fn nobody_hears_what_fails_while_a_process_ends() {
    for _ in 0..20 {
        let mut hog = Command::new(HOG);
        let hog = hog.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut hog = hog.spawn().unwrap();
        writeln!(hog.stdin.as_mut().unwrap(), "threads").unwrap();
        let mut stdout = BufReader::new(hog.stdout.take().unwrap());
        for expected in ["ready", "busy"] {
            let mut line = String::new();
            stdout.read_line(&mut line).unwrap();
            assert_eq!(line.trim(), expected);
        }
        hog.kill().unwrap();
        hog.wait().unwrap();
        assert_eq!(answer(stdout), "");
    }
}

#[test]
fn it_ends_when_the_host_dies() {
    let mut host = Command::new(HOG);
    let host = host.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut host = host.spawn().unwrap();
    writeln!(host.stdin.take().unwrap(), "abandon").unwrap();
    let mut stdout = BufReader::new(host.stdout.take().unwrap());
    stdout.read_line(&mut String::new()).unwrap();
    let mut orphan = String::new();
    stdout.read_line(&mut orphan).unwrap();
    assert!(!host.wait().unwrap().success());
    let start = Instant::now();
    while is_running(orphan.trim()) {
        let waited = start.elapsed();
        assert!(waited < Duration::from_secs(5), "{orphan} is still there");
        thread::sleep(Duration::from_millis(10));
    }
}

fn is_running(process: &str) -> bool {
    if cfg!(windows) {
        let filter = format!("PID eq {process}");
        let mut list = Command::new("tasklist");
        let list = list.args(["/NH", "/FI", &filter]).output().unwrap();
        String::from_utf8_lossy(&list.stdout).contains(process)
    } else {
        let mut list = Command::new("ps");
        let list = list.args(["-o", "stat=", "-p", process]).output().unwrap();
        let state = String::from_utf8_lossy(&list.stdout).trim().to_owned();
        // One that has ended stays in the list until its parent asks about it.
        !state.is_empty() && !state.starts_with('Z')
    }
}

#[cfg(unix)]
#[test]
fn only_users_of_this_folder_are_ended() {
    let [(folder, mut user), (_, mut other)] = ["folder-1", "folder-12"].map(|name| {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("file");
        std::fs::write(&file, "").unwrap();
        let user = Command::new("tail").arg("-f").arg(file).spawn().unwrap();
        (folder, user)
    });
    sepulkit_contain::end_users_of(&folder);
    // A signal has no code.
    assert_eq!(user.wait().unwrap().code(), None);
    assert!(other.try_wait().unwrap().is_none());
    other.kill().unwrap();
    other.wait().unwrap();
}
