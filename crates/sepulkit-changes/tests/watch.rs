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
    disk::{Disk, Wish},
    git::Git,
    others::Others,
    report::Report,
    rules::Undone,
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
        if has_git {
            let run = |arguments: &[&str]| {
                let mut git = git();
                git.args(["-c", "user.name=a", "-c", "user.email=a@example.com"]);
                let done = git.args(arguments).current_dir(&project).status();
                assert!(done.unwrap().success(), "{arguments:?}");
            };
            run(&["init", "-q", "--template="]);
            run(&["add", "-A"]);
            run(&["commit", "-q", "-m", "x"]);
        }
        Self {
            tools: Tools::new(Vec::new()).unwrap(),
            runtime: Runtime::new().unwrap(),
            others: Others::default(),
            delay: Duration::ZERO,
            hidden: Hidden::default(),
            root,
            project,
            _temporary: temporary,
        }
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
            let outcome = tool.run(arguments, context).await;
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

    /// Takes something back on the disk, or puts it back again. `first` is the first turn that the report is about.
    fn undo(
        &self,
        report: &Report,
        first: PromptId,
        name: &str,
        what: What,
        by_agent: bool,
    ) -> Undone {
        let disk = Disk {
            git: Arc::new(git),
            net: &Store::new(self.world.root.join("saved")),
        };
        let done = disk.undo(&Wish {
            reports: std::slice::from_ref(report),
            at: 0,
            name,
            what,
            is_sure: false,
            session: String::new(),
            command: String::new(),
        });
        let done = Undone {
            by_agent,
            ..done.unwrap()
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

fn as_text(report: &Report) -> String {
    let around = Surroundings {
        top: &report.top,
        folder: &report.folder,
        output: &|_| None,
        can_undo: true,
    };
    words::list(&report.evidence, &around).to_text(false)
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
    (session.watcher, session.found) = world.watcher("A", Arc::new(git));
    session.watcher.go_on(Left {
        turn: Some(session.as_turn(last, true)),
        ..Left::default()
    });
    session.think();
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
    (session.watcher, session.found) = world.watcher("A", Arc::new(git));
    session.watcher.go_on(Left {
        turn: Some(session.as_turn(last, true)),
        ..Left::default()
    });
    session.think();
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
