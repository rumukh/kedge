//! Everything around the rules: what a restart finds, and how a look stops.

use std::{
    fs,
    process::Command,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use sepulkit_changes::{
    git::{Checkout, Problem, Stop},
    log::{Begun, Entry, Log},
    look::{Observer, Project},
    rules::{Blind, Edit, Evidence, Gap, Who},
    span::Span,
    state::File,
};
use sepulkit_core::{id::PromptId, time::Timestamp};
use tempfile::TempDir;

use crate::{
    fake::Fake,
    real::run,
    world::{Git, World},
};

fn begun(at: u64) -> Begun {
    Begun {
        turn: PromptId::new(),
        at: Timestamp(at),
        folder: "/project".into(),
        top: None,
        blind: Blind::NoRepository,
        after_gap: false,
        came_late: false,
    }
}

/// What's in a log after some steps with changes in them.
fn some_log(folder: &TempDir) -> Vec<u8> {
    let path = folder.path().join("log");
    let mut world = Fake::new(false);
    world.write("a.txt", "one\n");
    world.git(Git::Commit);
    let mut span = Span::new(begun(1), Observer::default(), Vec::new(), Some(&path));
    for text in ["one\n", "one\ntwo\n", "one\ntwo\nüben\n", ""] {
        world.wait(30);
        world.write("a.txt", text);
        world.write("b.txt", &format!("new {text}"));
        let (mut observer, wanted) = (span.observer.clone(), span.wanted());
        let look = observer
            .look(&mut world, &wanted.edited, wanted.since)
            .unwrap();
        span.look(look, observer);
        let edit = Edit {
            name: "c.txt".into(),
            has_worked: true,
            after: Some(File::on_disk(format!("mine {text}").as_bytes())),
            ..Edit::default()
        };
        span.edits("1", vec![edit]);
    }
    drop(span);
    fs::read(path).unwrap()
}

/// What the entries say, without the times at which somebody has opened it.
fn read(path: &std::path::Path) -> Option<Vec<String>> {
    let (_, entries, _) = Log::open(path).ok()?;
    let said = entries
        .iter()
        .filter(|it| !matches!(it, Entry::Opened { .. }));
    Some(said.map(|entry| format!("{entry:?}")).collect())
}

#[test]
fn what_came_before_a_damaged_end_still_counts() {
    let folder = TempDir::new().unwrap();
    let whole = some_log(&folder);
    let path = folder.path().join("log");
    fs::write(&path, &whole).unwrap();
    let all = read(&path).unwrap();
    assert!(all.len() > 8, "{}", all.len());

    for end in (0..whole.len()).step_by(13) {
        fs::write(&path, &whole[..end]).unwrap();
        let some = read(&path).unwrap();
        assert_eq!(some, all[..some.len()], "{end}");
        // Nothing may come after half an entry, and after that, it goes on as usual.
        Log::open(&path)
            .unwrap()
            .0
            .write(&Entry::ClockWasSetBack)
            .unwrap();
        let more = read(&path).unwrap();
        assert_eq!(more.len(), some.len() + 1, "{end}");
        assert_eq!(more[some.len()], "ClockWasSetBack");
    }

    // After a power cut, the last piece can be there, with nothing in it.
    for start in (whole.len() / 2..whole.len()).step_by(29) {
        let mut damaged = whole.clone();
        damaged[start..].fill(0);
        fs::write(&path, &damaged).unwrap();
        let some = read(&path).unwrap();
        assert_eq!(some, all[..some.len()], "{start}");
    }
}

#[test]
fn another_version_may_know_more() {
    let folder = TempDir::new().unwrap();
    let whole = String::from_utf8(some_log(&folder)).unwrap();
    let path = folder.path().join("log");
    let (first, rest) = whole.split_once('\n').unwrap();
    fs::write(
        &path,
        format!("{first}\n{{\"dream\":{{\"about\":\"sheep\"}}}}\n{rest}"),
    )
    .unwrap();
    let (_, entries, is_cut) = Log::open(&path).unwrap();
    assert!(entries.len() > 8 && !is_cut, "{}", entries.len());

    let evidence = r#"{"files": {"a.txt": [{"who": "robot", "name": 5, "mood": 1}]}, "blind": "fog",
        "gaps": [{"gap": "sleep", "about": {"hours": 8}}], "weather": "rain"}"#;
    let evidence: Evidence = serde_json::from_str(evidence).unwrap();
    assert_eq!(evidence.files["a.txt"][0].who, Who::Unknown);
    assert_eq!(evidence.blind, Some(Blind::NoRepository));
    assert_eq!(evidence.gaps, [Gap::Other]);
}

#[test]
fn what_programs_leave_behind_for_themselves_does_not_count() {
    let folder = TempDir::new().unwrap();
    let top = sepulkit_paths::real(folder.path()).unwrap();
    run(&top, &["init", "-q", "--template="]);
    let write = |name: &str, text: &str| {
        let path = top.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write("node_modules/known/index.js", "1");
    write("src/__pycache__/main.pyc", "1");
    write("src/main.py", "1");
    run(&top, &["add", "-A"]);
    let about = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
    run(&top, &[&about[..], &["commit", "-q", "-m", "x"]].concat());
    // Git has this one, so it's a part of the project.
    write("node_modules/known/index.js", "2");
    write("src/__pycache__/main.pyc", "2");

    const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55";
    write("web/node_modules/new/lib/index.js", "1");
    write("web/index.js", "1");
    write("web/node_modules.md", "1");
    write("made/CACHEDIR.TAG", TAG);
    write("made/debug/deps/a.o", "1");
    write("notes/CACHEDIR.TAG", "I only write about these.");
    write("env/pyvenv.cfg", "1");
    write("env/Lib/site-packages/a.py", "1");
    write("odd/pyvenv.cfg", "1");
    write("odd/mine.py", "1");

    let git = crate::real::git();
    let mut checkout = Checkout::of(&top, git, Stop::default()).unwrap();
    let mut files = checkout.status().unwrap().files;
    files.sort();
    let files: Vec<&str> = files.iter().map(|name| &**name).collect();
    let expected = [
        "node_modules/known/index.js",
        "notes/CACHEDIR.TAG",
        "odd/mine.py",
        "odd/pyvenv.cfg",
        "web/index.js",
        "web/node_modules.md",
    ];
    assert_eq!(files, expected);

    // The folders of `src` and the top only have another time because of these.
    let since = checkout.now();
    thread::sleep(Duration::from_millis(300));
    fs::remove_dir_all(top.join("src/__pycache__")).unwrap();
    write("src/__pycache__/main.pyc", "3");
    write(".pytest_cache/CACHEDIR.TAG", TAG);
    let folders = |checkout: &mut Checkout| {
        let written = checkout.written_since(since).unwrap();
        let folders = written.folders.into_keys().map(String::from);
        folders.collect::<Vec<_>>()
    };
    assert_eq!(folders(&mut checkout), [""; 0]);
    thread::sleep(Duration::from_millis(300));
    write("src/try.py", "1");
    fs::remove_file(top.join("src/try.py")).unwrap();
    assert_eq!(folders(&mut checkout), ["src"]);
}

/// A program that has started another one and waits for it, as the `git` in the `PATH` does on Windows. It never ends.
fn stuck() -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        let mut command = Command::new("cmd");
        command.raw_arg("/d /c ping -n 120 127.0.0.1 & rem");
        command
    }
    #[cfg(unix)]
    {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 120; true", "git"]);
        command
    }
}

#[test]
fn whoever_looks_lets_go_at_once() {
    let folder = TempDir::new().unwrap();
    run(folder.path(), &["init", "-q", "--template="]);
    let stop = Stop::default();
    let mut checkout = Checkout::of(folder.path(), Arc::new(stuck), stop.clone()).unwrap();
    let looks = thread::spawn(move || checkout.status());
    thread::sleep(Duration::from_millis(500));
    assert!(!looks.is_finished());
    let start = Instant::now();
    stop.stop();
    assert!(matches!(looks.join().unwrap(), Err(Problem::Stopped)));
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );

    let mut checkout = Checkout::of(folder.path(), Arc::new(stuck), stop).unwrap();
    assert!(
        matches!(checkout.status(), Err(Problem::Stopped)),
        "it stays stopped"
    );
}
