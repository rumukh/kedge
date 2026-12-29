//! The whole path with real processes: source text in, panels and rollbacks out.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use spike_host::{Host, Programs, RUNTIME_MEMORY, Update, now};
use spike_protocol::ui::{Event, Node, Panel};
use spike_protocol::{Failure, FailureKind};

/// Plays the app: remembers what is on screen and sends what the user does.
struct App {
    host: Host,
    updates: Receiver<Update>,
    screen: Option<(u32, Panel)>,
    edits: u64,
}

impl App {
    fn new() -> Self {
        Self::with_memory(RUNTIME_MEMORY)
    }

    fn with_memory(runtime_memory: u64) -> Self {
        let runtime = PathBuf::from(env!("CARGO_BIN_EXE_runtime"));
        let builder = runtime.with_file_name(format!("builder{}", std::env::consts::EXE_SUFFIX));
        assert!(
            builder.exists(),
            "build it first: cargo build --release --manifest-path builder/Cargo.toml"
        );
        let programs = Programs {
            builder,
            runtime,
            runtime_memory,
        };
        let (sender, updates) = channel();
        let host = Host::new(&programs, sender).unwrap();
        Self {
            host,
            updates,
            screen: None,
            edits: 0,
        }
    }

    fn next(&mut self) -> Update {
        let update = self
            .updates
            .recv_timeout(Duration::from_secs(60))
            .expect("an update");
        if let Update::Show { version, panel, .. } = &update {
            self.screen = Some((*version, Panel::parse(panel.get()).unwrap()));
        }
        update
    }

    /// Saves a file and waits until it's live, or returns why it isn't.
    fn save(&mut self, source: &str) -> Result<u32, String> {
        let saved = self.host.save(source.into(), now());
        loop {
            match self.next() {
                Update::Show {
                    version,
                    timeline: Some(_),
                    ..
                } if version == saved => {
                    return Ok(version);
                }
                Update::Rejected {
                    version,
                    problems,
                    failure,
                    ..
                } if version == saved => {
                    let problems = problems.iter().map(ToString::to_string);
                    let failure = failure.iter().map(ToString::to_string);
                    return Err(problems.chain(failure).collect::<Vec<_>>().join("\n"));
                }
                _ => {}
            }
        }
    }

    fn click(&self, id: &str) {
        self.host.event(Event::Click { id: id.into() });
    }

    fn type_text(&mut self, id: &str, value: &str) {
        self.edits += 1;
        self.host.event(Event::Change {
            id: id.into(),
            value: value.into(),
            edit: self.edits,
        });
    }

    fn wait_for(&mut self, text: &str) {
        while !self.shows(text) {
            self.next();
        }
    }

    fn shows(&self, text: &str) -> bool {
        self.screen
            .as_ref()
            .is_some_and(|(_, panel)| texts(&panel.root).contains(&text.into()))
    }
}

fn texts(node: &Node) -> Vec<String> {
    match node {
        Node::Text { value, .. } => vec![value.clone()],
        Node::Column { children, .. } | Node::Row { children, .. } => {
            children.iter().flat_map(texts).collect()
        }
        Node::List { items, .. } => items
            .iter()
            .filter_map(|item| item.content.as_ref())
            .flat_map(texts)
            .collect(),
        Node::Button { .. } | Node::Input { .. } => Vec::new(),
    }
}

fn extensions(folder: &str) -> Vec<(String, String)> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../extensions")
        .join(folder);
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "ts"))
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_to_string(path).unwrap())
        })
        .collect()
}

fn todo() -> String {
    extensions("good")
        .into_iter()
        .find(|(name, _)| name == "todo")
        .unwrap()
        .1
}

/// A counter that is easy to tell apart from other versions.
fn counter(name: &str) -> String {
    format!(
        r#"import {{ button, column, panel, text }} from "sepulkit";
        export default panel({{
          title: "Counter",
          state: {{ clicks: 0 }},
          view: ({{ state, set }}) => column([
            text(`{name} ${{state.clicks}}`),
            button({{ id: "count", label: "Count", onClick: () => set({{ clicks: state.clicks + 1 }}) }}),
          ]),
        }});"#
    )
}

#[test]
fn a_saved_file_becomes_a_working_panel() {
    let mut app = App::new();
    assert_eq!(app.save(&todo()), Ok(1));
    assert!(app.shows("0 open"));
    app.type_text("draft", "Buy milk");
    app.click("add");
    app.wait_for("1 open");
    assert!(app.shows("Buy milk"));
    app.click("todos/1/toggle");
    app.wait_for("0 open");
}

#[test]
fn good_extensions_go_live() {
    let mut app = App::new();
    for (name, source) in extensions("good") {
        app.save(&source)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
    }
}

#[test]
fn a_type_error_changes_nothing() {
    let mut app = App::new();
    app.save(&counter("good")).unwrap();
    app.click("count");
    app.wait_for("good 1");
    let error = app.save(&counter("bad").replace("clicks: 0", "clicks: \"0\" as string | number"));
    assert!(error.as_ref().unwrap_err().contains("TS2365"), "{error:?}");
    app.click("count");
    app.wait_for("good 2");
}

/// Ordinary TypeScript can crash the type checker or make it use many gigabytes.
#[test]
fn the_type_checker_cannot_take_the_host_along() {
    let mut app = App::new();
    app.save(&counter("good")).unwrap();
    let deep = format!(
        "export const deep = {}{};",
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    let mut greedy = String::from(
        "type Grow<A extends unknown[]> = A['length'] extends 100000 ? A : Grow<[...A, 0]>;\n",
    );
    for number in 0..200 {
        greedy += &format!("export const n{number}: Grow<[{number}]>['length'] = 1;\n");
    }
    for (name, source) in [("deep", deep), ("greedy", greedy)] {
        let start = Instant::now();
        let error = app.save(&source).unwrap_err();
        println!("{name}: refused after {:.1?}, {error}", start.elapsed());
        assert!(
            error.contains("the type checker couldn't handle it"),
            "{error}"
        );
        app.click("count");
    }
    app.wait_for("good 2");
}

#[test]
fn state_carries_over_and_old_events_reach_the_new_version() {
    let mut app = App::new();
    app.save(&counter("one")).unwrap();
    for _ in 0..3 {
        app.click("count");
    }
    app.wait_for("one 3");
    // Clicks keep coming while the new version is being built. None gets lost.
    app.host.save(counter("two"), now());
    for _ in 0..100 {
        app.click("count");
        std::thread::sleep(Duration::from_millis(5));
    }
    app.wait_for("two 103");
}

#[test]
fn a_new_version_can_change_its_state() {
    let mut app = App::new();
    app.save(&counter("one")).unwrap();
    app.click("count");
    app.wait_for("one 1");
    // A new field starts with its default, and the old one carries over.
    let more = counter("two")
        .replace("state: { clicks: 0 }", "state: { clicks: 0, step: 10 }")
        .replace("state.clicks + 1", "state.clicks + state.step");
    app.save(&more).unwrap();
    app.click("count");
    app.wait_for("two 11");
    // Now the old value is of no use.
    let other = counter("three")
        .replace("state: { clicks: 0 }", "state: { clicks: \"none\" }")
        .replace("state.clicks + 1", "`${state.clicks}!`");
    app.save(&other).unwrap();
    app.click("count");
    app.wait_for("three none!");
}

#[test]
fn a_process_ended_from_outside_comes_back_with_its_state() {
    let mut app = App::new();
    app.save(&counter("one")).unwrap();
    app.click("count");
    app.wait_for("one 1");
    kill(app.host.process().unwrap());
    while !matches!(app.next(), Update::Restarted { version: 1 }) {}
    app.click("count");
    app.wait_for("one 2");
}

fn kill(process: u32) {
    let (program, arguments) = if cfg!(windows) {
        (
            "taskkill",
            vec!["/F".into(), "/PID".into(), process.to_string()],
        )
    } else {
        ("kill", vec!["-9".into(), process.to_string()])
    };
    let output = std::process::Command::new(program)
        .args(arguments)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// What the first line of a hostile extension says will happen.
fn expected(source: &str) -> Option<FailureKind> {
    let line = source.lines().next().unwrap();
    let word = line
        .strip_prefix("// Expect ")
        .unwrap()
        .split(['.', ' '])
        .next()
        .unwrap();
    match word {
        "TooSlow" => Some(FailureKind::TooSlow),
        "NoReply" => Some(FailureKind::NoReply),
        "TooMuchMemory" => Some(FailureKind::TooMuchMemory),
        "BadPanel" => Some(FailureKind::BadPanel),
        "Threw" => Some(FailureKind::Threw),
        "TestFailed" => Some(FailureKind::TestFailed),
        "a" => None,
        other => panic!("{other}"),
    }
}

#[test]
fn hostile_versions_are_rolled_back() {
    let mut failures = Vec::new();
    for (name, source) in extensions("hostile/when-clicked") {
        let mut app = App::new();
        app.save(&counter("good")).unwrap();
        app.click("count");
        app.wait_for("good 1");
        app.save(&source)
            .unwrap_or_else(|error| panic!("{name} didn't go live: {error}"));

        let mut clicks = 0;
        let mut report = String::new();
        let start = Instant::now();
        let outcome = loop {
            app.click("go");
            clicks += 1;
            // One update per click, whatever it is.
            match app.next() {
                Update::RolledBack {
                    from: 2,
                    to: Some(1),
                    why,
                    micros,
                } => {
                    break Some((why, micros));
                }
                Update::Threw { message, .. } => {
                    report = message;
                    break None;
                }
                Update::Show { .. } if clicks < 50 => {}
                other => panic!("{name}: {other:?}"),
            }
        };
        let took = start.elapsed();
        let kind = outcome.as_ref().map(|(why, _)| why.kind);
        match &outcome {
            Some((Failure { kind, message }, micros)) => println!(
                "{name:18} {took:>8.0?} to notice and roll back, {:>5.1} ms of it rolling back  {kind:?}: {}",
                *micros as f64 / 1000.0,
                message.lines().next().unwrap_or_default()
            ),
            None => println!(
                "{name:18} {took:>8.0?} to report, still live  {}",
                report.lines().next().unwrap_or_default()
            ),
        }
        let expected = expected(&source);
        // Getting memory is slow on a busy machine, so the time can be up first.
        let ran_out_of_time =
            expected == Some(FailureKind::TooMuchMemory) && kind == Some(FailureKind::NoReply);
        if kind != expected && !ran_out_of_time {
            failures.push(format!("{name}: {outcome:?}"));
        }
        if outcome.is_some() {
            // Back to the good version, with the state it had before the bad one took over.
            app.wait_for("good 1");
            app.click("count");
            app.wait_for("good 2");
        } else {
            app.click("count");
            app.next();
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// With less than the engine allows itself, only the operating system can stop it.
#[test]
fn the_system_limits_memory_without_the_engine() {
    let mut app = App::with_memory(40 << 20);
    app.save(&counter("good")).unwrap();
    let source = extensions("hostile/when-clicked")
        .into_iter()
        .find(|(name, _)| name == "growing-array")
        .unwrap()
        .1;
    app.save(&source).unwrap();
    app.click("go");
    loop {
        if let Update::RolledBack { why, .. } = app.next() {
            println!("{why}");
            // On Linux the process can get so slow at the limit that the host loses patience first.
            let expected = [FailureKind::TooMuchMemory, FailureKind::NoReply];
            assert!(expected.contains(&why.kind), "{why}");
            break;
        }
    }
    app.wait_for("good 0");
}

#[test]
fn hostile_versions_do_not_go_live() {
    let mut app = App::new();
    app.save(&counter("good")).unwrap();
    let mut clicks = 0;
    let mut failures = Vec::new();
    for (name, source) in extensions("hostile/when-loaded") {
        let start = Instant::now();
        let error = app.save(&source).expect_err(&name);
        println!(
            "{name:18} {:>8.0?}  {}",
            start.elapsed(),
            error.lines().next().unwrap()
        );
        let kind = format!("{:?}: ", expected(&source).unwrap());
        if !error.starts_with(&kind) {
            failures.push(format!("{name}: {error}"));
        }
        // The good version never noticed.
        clicks += 1;
        app.click("count");
        app.wait_for(&format!("good {clicks}"));
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
