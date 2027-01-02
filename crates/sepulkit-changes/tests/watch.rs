//! The whole chain with the real tools, the real Git and a real shell, as the host uses it.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use bytes::Bytes;
use sepulkit_changes::{
    disk::{Disk, Problem, Wish},
    git::Git,
    others::Others,
    report::Report,
    rules::{Spot, Undone},
    undo::{What, undone},
    watch::{Around, Found, Left, Turn, Watcher},
    words::{self, Surroundings},
};
use sepulkit_core::{
    agent::Work,
    blob::{BlobId, Blobs},
    id::{ExecutionId, PromptId, RequestId, SessionId},
    time::Timestamp,
    tool::{Background, Tool, ToolContext, ToolOutcome, Workplace},
};
use sepulkit_link::changes::Changes;
use sepulkit_saved::Store;
use sepulkit_tools::{Hidden, Tools};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::runtime::Runtime;

/// A look at the files may take 150 s until it's given up. And it lets everybody else go first, so on a busy computer,
/// something comes on top of that.
const PATIENCE: Duration = Duration::from_secs(200);

/// Nobody needs large content here.
struct Nothing;

impl Blobs for Nothing {
    fn read(&self, _: &BlobId) -> io::Result<Bytes> {
        Err(io::ErrorKind::NotFound.into())
    }

    fn write(&self, _: &[u8]) -> io::Result<BlobId> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

fn git() -> process::Command {
    let mut git = process::Command::new("git");
    let nothing = if cfg!(windows) { "NUL" } else { "/dev/null" };
    git.env("GIT_CONFIG_GLOBAL", nothing);
    git.env("GIT_CONFIG_NOSYSTEM", "1");
    git
}

/// A project with one file in it, and everything that all sessions in there have together.
struct World {
    tools: Tools,
    runtime: Runtime,
    others: Others,
    /// How long it takes until something begins elsewhere.
    delay: Duration,
    hidden: Hidden,
    root: PathBuf,
    project: PathBuf,
    /// Goes last, when nobody is in there any more.
    _temporary: TempDir,
}

impl World {
    fn new(has_git: bool) -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let root = sepulkit_paths::real(temporary.path()).unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("main.rs"), "fn main() {}\n").unwrap();
        let world = Self {
            tools: Tools::new(Vec::new()).unwrap(),
            runtime: Runtime::new().unwrap(),
            others: Others::default(),
            delay: Duration::ZERO,
            hidden: Hidden::default(),
            root,
            project,
            _temporary: temporary,
        };
        if has_git {
            world.git(&["init", "-q", "--template="]);
            world.commit();
        }
        world
    }

    fn git(&self, arguments: &[&str]) {
        let mut git = git();
        git.args(["-c", "user.name=a", "-c", "user.email=a@example.com"]);
        let done = git.args(arguments).current_dir(&self.project).status();
        assert!(done.unwrap().success(), "{arguments:?}");
    }

    /// Everything that's there.
    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "x"]);
    }

    fn session(&self, name: &'static str) -> Session<'_> {
        self.session_with(name, Arc::new(git))
    }

    fn session_with(&self, name: &'static str, git: Git) -> Session<'_> {
        let scratch = self.scratch(name);
        fs::create_dir_all(&scratch).unwrap();
        let (watcher, found) = self.watcher(name, git);
        Session {
            world: self,
            name,
            place: Workplace {
                session: SessionId::new(),
                request: RequestId::new(),
                folder: self.project.clone(),
                scratch,
                trusted: true,
                allows_all: false,
                locks: false,
                is_from_trusted: false,
                internet: false,
                time_zone: None,
                work: None,
                trusted_folder: None,
                state: None,
                shell_folder: None,
                temporary: std::env::temp_dir(),
            },
            watcher,
            found,
        }
    }

    fn scratch(&self, name: &str) -> PathBuf {
        self.root.join(format!("scratch {name}"))
    }

    fn watcher(&self, name: &str, git: Git) -> (Watcher, Receiver<Found>) {
        let (sender, found) = mpsc::channel();
        let delay = self.delay;
        let watcher = Watcher::new(Around {
            git,
            elsewhere: Arc::new(move |work| {
                thread::spawn(move || {
                    thread::sleep(delay);
                    work();
                });
            }),
            log: self.root.join(format!("{name}.log")),
            scratch: self.scratch(name),
            others: self.others.clone(),
            hidden: self.hidden.clone(),
            tell: Arc::new(move |found| _ = sender.send(found)),
        });
        (watcher, found)
    }
}

struct Session<'a> {
    world: &'a World,
    name: &'static str,
    place: Workplace,
    watcher: Watcher,
    found: Receiver<Found>,
}

impl Session<'_> {
    fn turn(&self, goes_on: bool) -> PromptId {
        let id = PromptId::new();
        self.watcher.turn_begins(self.as_turn(id, goes_on));
        self.think();
        id
    }

    /// The host has crashed in this turn, and the next one goes on with it.
    fn crash(&mut self, turn: PromptId, goes_on: bool) {
        (self.watcher, self.found) = self.world.watcher(self.name, Arc::new(git));
        self.watcher.go_on(Left {
            turn: Some(self.as_turn(turn, goes_on)),
            ..Left::default()
        });
        self.think();
    }

    /// The model usually takes longer than a look.
    fn think(&self) {
        let start = Instant::now();
        while !self.watcher.is_idle() && start.elapsed() < PATIENCE {
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn as_turn(&self, id: PromptId, goes_on: bool) -> Turn {
        Turn {
            id,
            at: SystemTime::now().into(),
            folder: self.place.folder.clone(),
            is_chat: false,
            goes_on,
        }
    }

    fn tool(&self, name: &str) -> &Arc<dyn Tool> {
        let mut all = self.world.tools.all().iter();
        all.find(|it| it.spec().name == name).unwrap()
    }

    fn work(&self, tool: &str, arguments: Value) -> Work {
        let tool = self.tool(tool);
        let check = tool.check(&arguments, &self.place).unwrap();
        Work {
            call: ExecutionId::new(),
            request: self.place.request,
            tool: tool.spec().name.clone(),
            arguments,
            state: None,
            approved: None,
            title: check.title,
            read_only: check.read_only,
        }
    }

    fn call(&self, tool: &str, arguments: Value) -> (ExecutionId, ToolOutcome) {
        let work = Arc::new(self.work(tool, arguments.clone()));
        let (tool, call) = (self.tool(tool), work.call);
        let context = ToolContext {
            execution: call,
            approved: None,
            place: self.place.clone(),
            scratch: self.place.scratch.clone(),
            blobs: Arc::new(Nothing),
            cancel: Default::default(),
            detach: Default::default(),
            live_output: Arc::new(|_| {}),
            instructions: Arc::new(|_| Vec::new()),
        };
        let mut watched = self.watcher.call(&work, self.name);
        let outcome = self.world.runtime.block_on(async {
            if let Some(watched) = &mut watched {
                watched.begins(&work, &self.place).await;
            }
            let mut outcome = tool.run(arguments, context).await;
            // Nobody hears more than that from a tool.
            self.world.hidden.hide_in_outcome(&mut outcome);
            if let Some(watched) = watched {
                watched.ends(&outcome).await;
            }
            outcome
        });
        (call, outcome)
    }

    fn write_at_once(&self, name: &str, text: &str) {
        let arguments = json!({ "path": name, "content": text });
        let (_, outcome) = self.call("write", arguments);
        assert!(!outcome.is_error, "{outcome:?}");
    }

    fn write(&self, name: &str, text: &str) {
        self.write_at_once(name, text);
        self.think();
    }

    fn shell(&self, command: &str) -> ToolOutcome {
        let (_, outcome) = self.call("shell", json!({ "command": command }));
        self.think();
        outcome
    }

    /// What's known about the turn that's still running.
    fn until_now(&self) -> Report {
        let (sender, answer) = mpsc::channel();
        self.watcher.show(None, move |found| _ = sender.send(found));
        let found = answer.recv_timeout(PATIENCE).unwrap();
        found.unwrap().report
    }

    /// Takes something back on the disk, or puts it back again.
    fn try_undo(&self, report: &Report, name: &str, what: What) -> Result<Undone, Problem> {
        let disk = Disk {
            git: Arc::new(git),
            net: &Store::new(self.world.root.join("saved")),
            hidden: &self.world.hidden,
        };
        disk.undo(&Wish {
            reports: std::slice::from_ref(report),
            at: 0,
            name,
            what,
            is_sure: true,
            session: String::new(),
            command: String::new(),
        })
    }

    /// The same, and whoever watches hears of it. `first` is the first turn that the report is about.
    fn undo(
        &self,
        report: &Report,
        first: PromptId,
        name: &str,
        what: What,
        by_agent: bool,
    ) -> Undone {
        let done = Undone {
            by_agent,
            ..self.try_undo(report, name, what).unwrap()
        };
        let (project, by) = (&self.world.project, by_agent.then_some(self.name));
        self.watcher
            .has_undone(&done, first, project.join(name), project.clone(), by);
        done
    }

    /// The line, and the list behind it as text.
    fn finish(&self, turn: PromptId) -> (Found, String, String) {
        self.watcher.finish(turn);
        let found = self.found.recv_timeout(PATIENCE).unwrap();
        assert_eq!(found.turn, turn);
        let line = found.line.as_ref().map(|line| match &*line.note {
            "" => line.title.clone(),
            note => format!("{} · {note}", line.title),
        });
        let report: Report = serde_json::from_str(&found.report).unwrap();
        (found, line.unwrap_or_default(), as_text(&report))
    }
}

fn list(report: &Report) -> Changes {
    let around = Surroundings {
        top: &report.top,
        folder: &report.folder,
        output: &|_| None,
        can_undo: true,
    };
    words::list(&report.evidence, &around)
}

fn as_text(report: &Report) -> String {
    list(report).to_text(false)
}

const CHECK: &str = "rustfmt --check main.rs";

#[test]
fn a_turn_says_what_has_come_of_it() {
    let world = World::new(true);
    let session = world.session("A");
    let turn = session.turn(false);
    session.write("main.rs", "fn main() {\n    run();\n}\n");
    // In the same reply. So nobody has the time to look between these two.
    session.write_at_once("ugly.rs", "fn  ugly( ) { }\n");
    // What's in there is only for the agent itself.
    let own = session.place.scratch.join("note.txt");
    session.write(own.to_str().unwrap(), "A note.\n");
    assert_eq!(session.shell("rustfmt ugly.rs").details["exit_code"], 0);
    session.shell("rustfmt --check main.rs ugly.rs");
    let (found, line, list) = session.finish(turn);
    assert_eq!(
        line, "2 files changed +4 −1 · then `rustfmt --check main.rs ugly.rs` passed",
        "{list}"
    );
    assert!(list.contains("main.rs +3 −1\n"), "{list}");
    assert!(list.contains("while `rustfmt ugly.rs` ran"), "{list}");
    assert!(list.contains("with the files as they are now"), "{list}");
    assert_eq!(found.from, None);
    // The commit has what was in there before.
    assert!(!found.report.contains("\"texts\""), "{}", found.report);

    // The next one has nothing to do with that, and somebody else has done something in between.
    fs::write(world.project.join("other.txt"), "a\n").unwrap();
    let turn = session.turn(false);
    session.shell("rustfmt --check main.rs");
    session.write("main.rs", "fn main()  {}\n");
    session.shell("rustfmt --check main.rs; echo done");
    let (_, line, list) = session.finish(turn);
    let (how, tone) = match cfg!(windows) {
        true => ("failed", "failed"),
        // Nobody knows that there yet.
        false => ("ran, but how it ended isn't known", "isn't known"),
    };
    assert_eq!(
        line,
        format!("1 file changed +1 −3 · then `{CHECK}` {how}"),
        "{list}"
    );
    assert!(list.contains(tone) && !list.contains("other.txt"), "{list}");
}

/// A call doesn't wait until somebody has found out everything that's good to know.
#[test]
fn what_is_only_for_the_agent_never_counts() {
    let world = World {
        delay: Duration::from_millis(1_200),
        ..World::new(true)
    };
    let session = world.session("A");
    let turn = session.turn(false);
    session.write("main.rs", "fn main() {\n    run();\n}\n");
    let own = session.place.scratch.join("note.txt");
    session.write(own.to_str().unwrap(), "A note.\n");
    let (_, line, list) = session.finish(turn);
    assert_eq!(line, "1 file changed +3 −1 · no check seen", "{list}");
}

/// On Windows, a copy has the time of the last change of its original, and that one is older than the turn here.
#[test]
fn what_an_agent_copies_is_its_own_work() {
    let world = World::new(true);
    let template = "fn main() {\n    run();\n}\n";
    fs::write(world.project.join("template.rs"), template).unwrap();
    world.commit();
    let session = world.session("A");
    let turn = session.turn(false);
    session.shell("cp template.rs new.rs");
    session.shell(&format!("{CHECK}; cp template.rs main.rs"));
    let (_, line, list) = session.finish(turn);
    // Elsewhere, a copy has a time of its own, but the shell only says how the last one has ended.
    let what = match cfg!(windows) {
        true => "passed, but `main.rs` may have changed since",
        false => "ran, but how it ended isn't known, but `main.rs` has changed since",
    };
    assert_eq!(
        line,
        format!("2 files changed +6 −1 · `{CHECK}` {what}"),
        "{list}"
    );
    assert!(!list.contains("somebody else"), "{list}");
}

/// The lines around a change are saved and shown, and one of them can have a key of the user.
#[test]
fn nobody_sees_a_key_beside_a_change() {
    let (old, new) = (
        "sk-ant-api03-q7Zr_0mXw4TbN9cLhV2sYdKe8uJf",
        "sk-ant-api03-Lw8Kp_2nRt5VxCz7BmQj4HgFd9Sa",
    );
    for has_git in [true, false] {
        let world = World::new(has_git);
        world.hidden.add(old);
        world.hidden.add(new);
        fs::write(world.project.join(".env"), format!("KEY={old}\nPORT=1\n")).unwrap();
        let session = world.session("a");
        let turn = session.turn(false);
        session.write(".env", &format!("KEY={new}\nPORT=2\n"));
        let (found, ..) = session.finish(turn);
        let report = &*found.report;
        assert!(
            !report.contains("q7Zr") && !report.contains("Lw8K"),
            "{report}"
        );
        // The key itself is another one now, and that's no secret.
        let changed =
            r"-KEY=<key hidden by Sepulkit>\n-PORT=1\n+KEY=<key hidden by Sepulkit>\n+PORT=2\n";
        assert!(report.contains(changed), "{report}");
    }
}
/// What's saved of a turn has no key in it, only something that stands for it. That must never get into a file. So if no
/// commit has the file, nobody can take back what was changed next to a key.
#[test]
fn a_key_stays_a_key_if_something_is_taken_back() {
    const KEY: &str = "sk-ant-api03-q7Zr_0mXw4TbN9cLhV2sYdKe8uJf";
    let text = |port: u8, debug: u8| {
        let more: String = (0..9).map(|it| format!("MORE_{it}=0\n")).collect();
        format!("KEY={KEY}\nPORT={port}\n{more}DEBUG={debug}\n")
    };
    let all = [(false, false), (true, false), (true, true)];
    let all = all.map(|it| [(it, false), (it, true)]);
    for ((has_git, is_known), crashes) in all.into_iter().flatten() {
        let world = World::new(has_git);
        world.hidden.add(KEY);
        let file = |name: &str| world.project.join(name);
        let read = |name: &str| fs::read_to_string(file(name)).unwrap_or_default();
        fs::write(file(".env"), text(1, 1)).unwrap();
        fs::write(file("old.env"), text(1, 1)).unwrap();
        if is_known {
            world.commit();
        }
        let mut session = world.session("A");
        let turn = session.turn(false);
        session.write(".env", &text(2, 2));
        session.write("new.env", &text(3, 3));
        let log = fs::read_to_string(world.root.join("A.log")).unwrap();
        if crashes {
            session.crash(turn, false);
        }
        session.shell("rm old.env");
        let (found, ..) = session.finish(turn);
        for saved in [&*log, &*found.report] {
            assert!(!world.hidden.is_in(saved), "{saved}");
        }

        let mut report: Report = serde_json::from_str(&found.report).unwrap();
        let offered = list(&report).files;
        let mut parts = offered.iter().flat_map(|it| &it.differences);
        assert!(!parts.any(|it| it.can_undo), "{offered:?}");
        let offered: Vec<_> = offered.iter().map(|it| (&*it.name, it.can_undo)).collect();
        let expected = [(".env", false), ("new.env", true), ("old.env", true)];
        // Without Git, nobody knows what a command has done.
        let expected = &expected[..if has_git { 3 } else { 2 }];
        assert_eq!(offered, expected);

        let debug = What::Spot(Spot {
            difference: 0,
            head: "@@ -9,4 +9,4 @@".into(),
        });
        let mut undone: Vec<(Undone, String)> = Vec::new();
        for (name, what, is_possible, after) in [
            (".env", debug, is_known, text(2, 1)),
            (".env", What::File, is_known, text(1, 1)),
            ("new.env", What::File, true, String::new()),
            // A host would also have it in the safety net.
            ("old.env", What::File, is_known, text(1, 1)),
        ]
        .into_iter()
        .take(expected.len() + 1)
        {
            let before = read(name);
            match session.try_undo(&report, name, what) {
                Ok(done) if is_possible => {
                    assert_eq!(read(name), after);
                    report.evidence.undone.push(done.clone());
                    undone.push((done, before));
                }
                Err(Problem::No(why)) if !is_possible => {
                    let expected = format!(
                        "Sepulkit can't bring this back, because there's a key in these lines of `{name}`, and it never \
                         saves keys."
                    );
                    assert_eq!(words::why_not(&report.evidence, name, &why), expected);
                    assert_eq!(read(name), before);
                }
                other => panic!("{name}: {other:?}"),
            }
        }
        for (done, before) in undone.iter().rev() {
            let what = What::Undone(done.id.clone());
            let again = session.try_undo(&report, &done.name, what).unwrap();
            assert_eq!(read(&done.name), *before);
            let saved = serde_json::to_string(&[done, &again]).unwrap();
            assert!(!world.hidden.is_in(&saved), "{saved}");
        }
    }
}
#[test]
fn without_git_it_says_what_it_knows() {
    let world = World::new(false);
    let session = world.session("A");
    let turn = session.turn(false);
    session.write("main.rs", "fn main() {\n    run();\n}\n");
    session.shell(CHECK);
    let (_, line, list) = session.finish(turn);
    assert_eq!(
        line,
        format!(
            "1 file edited +3 −1 · then `{CHECK}` passed · without Git, nobody sees other changes"
        )
    );
    assert!(list.contains("This folder has no Git"), "{list}");

    // In a chat, nobody expects any of that.
    let in_a_chat = |file: &str, command: Option<&str>| {
        let turn = PromptId::new();
        session.watcher.turn_begins(Turn {
            is_chat: true,
            ..session.as_turn(turn, false)
        });
        session.think();
        session.write(file, "Once\n");
        command.map(|it| session.shell(it));
        session.finish(turn)
    };
    let (_, line, list) = in_a_chat("poem.txt", None);
    assert_eq!(line, "1 file edited +1 −0");
    assert!(!list.contains("Git"), "{list}");
    let (_, line, _) = in_a_chat("song.txt", Some(CHECK));
    assert_eq!(line, format!("1 file edited +1 −0 · then `{CHECK}` passed"));

    // From then on, it sees everything.
    let turn = session.turn(false);
    session.write("main.rs", "fn main() {}\n");
    session.shell("git init -q --template=; git add -A");
    session.shell("rustfmt --check main.rs");
    let (_, line, list) = session.finish(turn);
    assert!(
        line.starts_with("1 file changed +1 −3 · then"),
        "{line}\n{list}"
    );
}

/// The host ends in the middle, in an orderly way or not.
#[test]
fn the_next_host_goes_on_with_it() {
    for is_orderly in [true, false] {
        let world = World::new(true);
        let mut session = world.session("A");
        let turn = session.turn(false);
        session.write("main.rs", "fn main() {\n    run();\n}\n");
        session.shell("rustfmt --check main.rs");
        if is_orderly {
            session.watcher.close();
        }
        (session.watcher, session.found) = world.watcher("A", Arc::new(git));
        session.watcher.go_on(Left {
            turn: Some(session.as_turn(turn, true)),
            ..Left::default()
        });
        session.write("b.rs", "fn b() {}\n");
        let (_, line, list) = session.finish(turn);
        assert_eq!(
            line,
            format!("2 files changed +4 −1 · `{CHECK}` passed, but `b.rs` has changed since")
        );
        let says_so = list.contains("Sepulkit has ended in the middle of this");
        assert_eq!(says_so, !is_orderly, "{list}");

        // This host has ended before anybody could save that.
        session.watcher.close();
        (session.watcher, session.found) = world.watcher("A", Arc::new(git));
        session.watcher.go_on(Left {
            unsaid: Some(turn),
            ..Left::default()
        });
        let found = session.found.recv_timeout(PATIENCE).unwrap();
        let again = found.line.unwrap();
        assert_eq!(format!("{} · {}", again.title, again.note), line);

        let log = world.root.join("A.log");
        assert!(log.exists());
        session.watcher.is_saved(turn, false);
        let start = Instant::now();
        while log.exists() {
            assert!(start.elapsed() < PATIENCE, "it's still there");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// When a turn began, an earlier version was at work. Or this one, and then the host ended before the agent did anything.
#[test]
fn nobody_hides_that_the_beginning_is_missing() {
    for has_begun_here in [false, true] {
        let world = World::new(true);
        let mut session = world.session("A");
        let log = world.root.join("A.log");
        let turn = PromptId::new();
        if has_begun_here {
            session.watcher.turn_begins(session.as_turn(turn, false));
            session.think();
            session.watcher.close();
            (session.watcher, session.found) = world.watcher("A", Arc::new(git));
        }
        assert_eq!(log.exists(), has_begun_here);
        session.watcher.go_on(Left {
            turn: Some(session.as_turn(turn, true)),
            ..Left::default()
        });
        session.think();
        session.write("b.rs", "fn b() {}\n");
        let (_, line, list) = session.finish(turn);
        let more = if has_begun_here {
            ""
        } else {
            " · some changes may be missing"
        };
        assert_eq!(line, format!("1 file changed +1 −0 · no check seen{more}"));
        assert_eq!(
            list.contains("when this turn began"),
            !has_begun_here,
            "{list}"
        );
        assert!(!list.contains("in the middle"), "{list}");

        // All of that is saved. Then another agent wakes this one up, and the host crashes.
        session.watcher.is_saved(turn, false);
        session.think();
        assert!(!log.exists());
        let turn = session.turn(true);
        session.write("c.rs", "fn c() {}\n");
        assert!(log.exists());
        (session.watcher, session.found) = world.watcher("A", Arc::new(git));
        session.watcher.go_on(Left {
            turn: Some(session.as_turn(turn, true)),
            ..Left::default()
        });
        session.think();
        let (_, line, _) = session.finish(turn);
        assert_eq!(line, format!("2 files changed +2 −0 · no check seen{more}"));

        // If nobody needs it, it's also not there after the host has ended.
        session.watcher.is_saved(turn, false);
        session.watcher.close();
        assert!(!log.exists());
    }
}

#[test]
fn agents_in_the_same_project_know_of_each_other() {
    let world = World::new(true);
    let (a, b) = (world.session("A"), world.session("B"));
    let turn = a.turn(false);
    let other = b.turn(false);
    a.shell(CHECK);
    b.write("main.rs", "fn main() {\n    run();\n}\n");
    let (_, line, list) = a.finish(turn);
    assert_eq!(
        line,
        format!("Nothing changed by this turn · `{CHECK}` passed, but `main.rs` has changed since")
    );
    assert!(list.contains("by the agent in “B”"), "{list}");
    let (_, line, _) = b.finish(other);
    assert_eq!(line, "1 file changed +3 −1 · no check seen");
}

/// The user takes something back while an agent is at work, and the agent does it, too.
#[test]
fn whoever_watches_hears_what_is_taken_back() {
    let world = World::new(true);
    let (a, b) = (world.session("A"), world.session("B"));
    let first = a.turn(false);
    a.write("main.rs", "fn main() {\n    run();\n}\n");
    a.write("new.rs", "fn run() {}\n");
    let (found, ..) = a.finish(first);
    let mut report: Report = serde_json::from_str(&found.report).unwrap();

    // Both of them are at work when the user takes the first thing back.
    let (second, other) = (a.turn(false), b.turn(false));
    a.write("a.txt", "a\n");
    b.write("b.txt", "b\n");
    let done = a.undo(&report, first, "main.rs", What::File, false);
    report.evidence.undone.push(done);
    for (session, turn) in [(&a, second), (&b, other)] {
        let (_, line, list) = session.finish(turn);
        assert_eq!(line, "1 file changed +1 −0 · no check seen");
        let by = "main.rs +1 −3  (by somebody who has taken something back)";
        assert!(list.contains(by), "{list}");
    }

    // And now, the agent does it itself. So that's its own work in this turn.
    let (third, other) = (a.turn(false), b.turn(false));
    b.write("c.txt", "c\n");
    a.undo(&report, first, "new.rs", What::File, true);
    let (_, line, _) = a.finish(third);
    assert_eq!(line, "1 file changed +0 −1 · no check seen");
    let (_, line, list) = b.finish(other);
    assert_eq!(line, "1 file changed +1 −0 · no check seen");
    assert!(
        list.contains("new.rs −1  (gone, by the agent in “A”)"),
        "{list}"
    );
}

/// The agent takes back something of the turn that it's still in. When that's over, the user does it, too. Then something
/// wakes the agent up, and it goes on with this turn. All of it can be put back.
#[test]
fn a_turn_remembers_what_was_taken_back_in_it() {
    let world = World::new(true);
    let mut session = world.session("A");
    let first = session.turn(false);
    let changed = "fn main() {\n    run();\n}\n";
    session.write("main.rs", changed);
    session.write("new.rs", "fn run() {}\n");
    session.undo(&session.until_now(), first, "main.rs", What::File, true);
    let (found, line, list) = session.finish(first);
    assert_eq!(line, "1 file changed +1 −0 · no check seen");
    assert!(!list.contains("main.rs"), "{list}");

    session.watcher.is_saved(first, false);
    let report = serde_json::from_str(&found.report).unwrap();
    session.undo(&report, first, "new.rs", What::File, false);
    let last = session.turn(true);
    session.write("last.rs", "fn last() {}\n");
    session.crash(last, true);
    let (found, line, list) = session.finish(last);
    assert_eq!(found.from, Some(first));
    assert_eq!(
        line,
        "1 file changed +1 −0 · `new.rs` was taken back · no check seen"
    );
    assert!(list.contains("new.rs  (taken back)\n"), "{list}");

    let report: Report = serde_json::from_str(&found.report).unwrap();
    let again = |name: &str| {
        let mut all = undone(&report.evidence.undone, name);
        What::Undone(all.next().unwrap().id.clone())
    };
    for (name, text) in [("main.rs", changed), ("new.rs", "fn run() {}\n")] {
        session.undo(&report, first, name, again(name), false);
        assert_eq!(fs::read_to_string(world.project.join(name)).unwrap(), text);
    }
}

/// Everything about a turn is saved. Then something wakes the agent up, and the host crashes before the agent does anything.
/// So the next one only knows that this turn has begun.
#[test]
fn what_is_saved_already_stays_after_a_crash() {
    let world = World::new(true);
    let mut session = world.session("A");
    let first = session.turn(false);
    session.write("main.rs", "fn main() {\n    run();\n}\n");
    session.finish(first);
    session.watcher.is_saved(first, false);
    let last = session.turn(true);
    session.crash(last, true);
    let (found, line, _) = session.finish(last);
    // Otherwise, it would take the place of what was saved.
    assert_eq!((found.from, &*line), (None, ""));
}

/// A message steers the agent, and a check in the background wakes it up again.
#[test]
fn several_turns_can_be_about_one_prompt() {
    let world = World::new(true);
    let session = world.session("A");
    let first = session.turn(false);
    session.write("main.rs", "fn main() {\n    run();\n}\n");
    session.turn(true);
    let arguments = json!({ "command": CHECK, "background": "task" });
    let (call, outcome) = session.call("shell", arguments);
    if outcome.background.is_some() {
        let ended = session.world.tools.ongoing().end_of(call);
        let ended = session.world.runtime.block_on(ended).unwrap();
        session.watcher.background_ended(call, &ended);
    }
    let last = session.turn(true);
    let (found, line, _) = session.finish(last);
    assert_eq!(
        line,
        format!("1 file changed +3 −1 · then `{CHECK}` passed")
    );
    assert_eq!(found.from, Some(first));
}

/// It ends while a slow look keeps everybody waiting. So the next look has begun by the time that somebody hears of it.
#[test]
fn nobody_takes_late_news_for_a_wrong_clock() {
    let world = World::new(true);
    let session = world.session("A");
    let turn = session.turn(false);
    session.write("main.rs", "fn main() {\n    run();\n}\n");
    let work = Arc::new(session.work("shell", json!({ "command": CHECK })));
    let goes_on = ToolOutcome {
        background: Some(Background::Task),
        ..ToolOutcome::default()
    };
    let mut watched = session.watcher.call(&work, "A").unwrap();
    world.runtime.block_on(async {
        watched.begins(&work, &session.place).await;
        watched.ends(&goes_on).await;
    });
    session.think();
    let slowly = |_| thread::sleep(Duration::from_secs(3));
    session.watcher.show(None, slowly);
    session.watcher.show(None, drop);
    let now: Timestamp = SystemTime::now().into();
    let check = json!({ "name": CHECK, "begun": now, "ended": now, "code": 0 });
    let ended = ToolOutcome {
        details: json!({ "checks": [check] }),
        ..ToolOutcome::default()
    };
    session.watcher.background_ended(work.call, &ended);
    let (_, line, list) = session.finish(turn);
    assert_eq!(
        line,
        format!("1 file changed +3 −1 · then `{CHECK}` passed"),
        "{list}"
    );
}

/// It doesn't even wait for a Git that never ends.
#[test]
fn a_call_doesnt_wait_for_whoever_looks() {
    let world = World::new(true);
    let is_stuck = Arc::new(AtomicBool::new(true));
    let theirs = is_stuck.clone();
    let git: Git = Arc::new(move || match theirs.load(Ordering::Relaxed) {
        true => stuck(),
        false => git(),
    });
    let session = world.session_with("A", git);
    let turn = PromptId::new();
    session.watcher.turn_begins(session.as_turn(turn, false));
    thread::sleep(Duration::from_secs(1));
    assert!(!session.watcher.is_idle(), "it still looks");
    is_stuck.store(false, Ordering::Relaxed);
    let start = Instant::now();
    session.write("main.rs", "fn main() {\n    run();\n}\n");
    // Otherwise, it would have been two minutes.
    assert!(
        start.elapsed() < Duration::from_secs(100),
        "{:?}",
        start.elapsed()
    );
    let (_, line, _) = session.finish(turn);
    assert_eq!(line, "1 file changed +3 −1 · no check seen");
}

/// The next host looks at the files itself. So nobody begins to do that any more when a host ends, and it has time for what
/// the next one has to know.
#[test]
fn a_host_that_ends_doesnt_wait_for_looks() {
    let world = World::new(true);
    // On a busy computer, it can take too long until a Git is gone.
    let names = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"];
    let knows_all = |name: &&'static str| {
        let is_stuck = Arc::new(AtomicBool::new(false));
        let theirs = is_stuck.clone();
        let maybe_stuck: Git = Arc::new(move || match theirs.load(Ordering::Relaxed) {
            true => stuck(),
            false => git(),
        });
        let mut session = world.session_with(name, maybe_stuck);
        let turn = session.turn(false);
        session.write("main.rs", &format!("fn {name}() {{}}\n"));
        is_stuck.store(true, Ordering::Relaxed);
        session.watcher.finish(turn);
        // This would look again, and wait for the next Git.
        session.watcher.finish(turn);
        thread::sleep(Duration::from_secs(1));
        session.watcher.close();
        (session.watcher, session.found) = world.watcher(name, Arc::new(git));
        session.watcher.go_on(Left {
            turn: Some(session.as_turn(turn, true)),
            ..Left::default()
        });
        let (_, _, list) = session.finish(turn);
        !list.contains("Sepulkit has ended in the middle of this")
    };
    assert!(names.iter().any(knows_all));
}

/// This is instead of Git, and never ends. It doesn't care what it's asked.
fn stuck() -> process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        let mut command = process::Command::new("cmd");
        command.raw_arg("/d /c ping -n 120 127.0.0.1 & rem");
        command
    }
    #[cfg(unix)]
    {
        let mut command = process::Command::new("sh");
        command.args(["-c", "sleep 120; true", "git"]);
        command
    }
}

/// What `show` says in the middle of a turn, also to the command that asks for it.
#[test]
fn somebody_can_ask_at_any_time() {
    let world = World::new(true);
    let session = world.session("A");
    session.turn(false);
    session.write("main.rs", "fn main() {\n    run();\n}\n");
    let report = session.until_now();
    let ask = |by| {
        let (sender, answer) = mpsc::channel();
        let answers = move |found| _ = sender.send(found);
        session.watcher.show(by, answers);
        let found = answer.recv_timeout(PATIENCE).unwrap();
        found.unwrap().report
    };
    let list = as_text(&report);
    assert!(list.contains("main.rs +3 −1"), "{list}");
    assert!(
        Path::new(&report.top).ends_with("project"),
        "{}",
        report.top
    );

    // Nobody knows yet how the test in there has ended. So it mustn't look as if there was none.
    let command = "cargo test; sepulkit changes";
    let work = Arc::new(session.work("shell", json!({ "command": command })));
    let mut watched = session.watcher.call(&work, "A").unwrap();
    world
        .runtime
        .block_on(watched.begins(&work, &session.place));
    let list = as_text(&ask(Some(work.call)));
    assert!(list.contains("cargo test: no result yet"), "{list}");
}
