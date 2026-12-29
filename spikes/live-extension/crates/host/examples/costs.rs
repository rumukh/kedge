//! What an extension costs: memory, time per call and time per swap.
//!   costs [memory|calls|swaps]

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use spike_host::{Host, Patience, Process, Programs, RUNTIME_MEMORY, Timeline, Update, now};
use spike_protocol::ui::{Event, Panel};
use spike_protocol::{Build, Built, Reply, Request};

const TODO: &str = include_str!("../../../extensions/good/todo.ts");
const PATIENCE: Patience = Patience {
    busy: Duration::from_secs(20),
    total: Duration::from_secs(120),
};

fn program(name: &str) -> PathBuf {
    let this = std::env::current_exe().expect("know this program");
    let release = this.ancestors().nth(2).expect("a build folder");
    release
        .join(name)
        .with_extension(std::env::consts::EXE_EXTENSION)
}

fn summary(mut values: Vec<f64>) -> String {
    values.sort_by(f64::total_cmp);
    let at = |percent: f64| values[((values.len() - 1) as f64 * percent / 100.0).round() as usize];
    let (half, most, worst) = (at(50.0), at(95.0), at(100.0));
    format!("p50 {half:>8.2}  p95 {most:>8.2}  max {worst:>8.2}")
}

fn build(source: &str) -> String {
    let mut builder: Process<Built> =
        Process::start(&program("builder"), 1 << 30, |_| ()).expect("start it");
    let source = source.into();
    let built = builder.call(&Build { source }, PATIENCE).expect("a reply");
    built
        .javascript
        .unwrap_or_else(|| panic!("{:?}", built.problems))
}

/// A list with a button and two texts in every row.
fn list_of(rows: usize) -> String {
    let source = format!(
        r#"import {{ button, column, list, panel, row, text }} from "sepulkit";
        const items = Array.from({{ length: {rows} }}, (_, id) => ({{ id, title: `Item number ${{id}}` }}));
        export default panel({{
          title: "Rows",
          state: {{ clicks: 0 }},
          view: ({{ state, set }}) => column([
            button({{ id: "go", label: "Go", onClick: () => set({{ clicks: state.clicks + 1 }}) }}),
            list({{
              id: "rows",
              items,
              key: (item) => String(item.id),
              row: (item) => row([
                button({{ id: "open", label: "Open", onClick: () => set({{ clicks: item.id }}) }}),
                text(item.title),
                text(`${{state.clicks}} clicks`, {{ tone: "muted" }}),
              ]),
            }}),
          ]),
        }});"#
    );
    build(&source)
}

/// A running extension, and how many bytes its first panel has.
fn start(javascript: &str) -> (Process<Reply>, usize) {
    let mut process =
        Process::start(&program("runtime"), RUNTIME_MEMORY, |_| ()).expect("start it");
    let load = Request::Load {
        javascript: javascript.into(),
        test: true,
    };
    match process.call(&load, PATIENCE).expect("a reply") {
        Reply::Loaded { .. } => {}
        other => panic!("{other:?}"),
    }
    let first = Request::Start { saved: None };
    match process.call(&first, PATIENCE).expect("a reply") {
        Reply::Shown {
            panel: Some(panel), ..
        } => (process, panel.get().len()),
        other => panic!("{other:?}"),
    }
}

fn memory() {
    println!("\n# Memory per extension process (MB)\n");
    let mb = |bytes: u64| bytes as f64 / f64::from(1 << 20);
    let report = |name: &str, process: &mut Process<Reply>| {
        let engine = match process.call(&Request::Memory, PATIENCE) {
            Ok(Reply::Memory(memory)) => mb(memory.engine),
            _ => 0.0,
        };
        let usage = process.usage();
        let (private, resident) = (mb(usage.private), mb(usage.resident));
        println!(
            "{name:24} private {private:>6.2}  resident {resident:>6.2}  engine {engine:>6.2}"
        );
    };
    let mut idle = Process::start(&program("runtime"), RUNTIME_MEMORY, |_| ()).expect("start it");
    report("waiting, no extension", &mut idle);
    let todo = build(TODO);
    report("todo panel", &mut start(&todo).0);
    let mut builder: Process<Built> =
        Process::start(&program("builder"), 1 << 30, |_| ()).expect("start it");
    std::thread::sleep(Duration::from_millis(500));
    let waiting = builder.usage();
    let (private, resident) = (mb(waiting.private), mb(waiting.resident));
    println!(
        "{:24} private {private:>6.2}  resident {resident:>6.2}",
        "builder, waiting"
    );
    let source = TODO.into();
    builder.call(&Build { source }, PATIENCE).expect("a reply");
    let peak = mb(builder.usage().peak);
    // It has ended by now, and Linux forgets this together with the process.
    if peak > 0.0 {
        println!("{:24} private {peak:>6.2}", "builder, at its peak");
    }
    for rows in [100, 1000, 5000] {
        report(&format!("list of {rows}"), &mut start(&list_of(rows)).0);
    }
}

fn calls() {
    println!("\n# One click, from request to checked panel (ms)\n");
    for rows in [0, 10, 100, 1000, 5000] {
        let (mut process, bytes) = start(&list_of(rows));
        let (mut total, mut engine, mut checking) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..if rows > 1000 { 20 } else { 200 } {
            let click = Request::Event(Event::Click { id: "go".into() });
            let begin = Instant::now();
            let reply = process.call(&click, PATIENCE).expect("a reply");
            let answered = begin.elapsed();
            let Reply::Shown {
                panel: Some(panel),
                micros,
                ..
            } = reply
            else {
                panic!("{rows} rows: {reply:?}")
            };
            let begin = Instant::now();
            Panel::parse(panel.get()).expect("a valid panel");
            let checked = begin.elapsed();
            total.push((answered + checked).as_secs_f64() * 1000.0);
            engine.push(micros as f64 / 1000.0);
            checking.push(checked.as_secs_f64() * 1000.0);
        }
        let kilobytes = bytes as f64 / 1000.0;
        println!("{rows:>6} rows, {kilobytes:>7.1} kB  {}", summary(total));
        println!("{:>24}  {}", "in the engine", summary(engine));
        println!("{:>24}  {}", "checking the panel", summary(checking));
    }
}

fn wait(updates: &Receiver<Update>) -> Timeline {
    loop {
        let patience = Duration::from_secs(120);
        match updates.recv_timeout(patience).expect("an update") {
            Update::Show {
                timeline: Some(timeline),
                ..
            } => return timeline,
            Update::Rejected {
                problems, failure, ..
            } => panic!("{problems:?} {failure:?}"),
            _ => {}
        }
    }
}

fn swaps(times: usize) {
    println!("\n# From saved text to a checked panel, {times} swaps (ms)\n");
    let programs = Programs {
        builder: program("builder"),
        runtime: program("runtime"),
        runtime_memory: RUNTIME_MEMORY,
    };
    let (sender, updates) = channel();
    let host = Host::new(&programs, sender).expect("start the host");
    let names = [
        "transpile",
        "type check",
        "rest of the build",
        "load and test",
        "wait for the old version",
        "first description",
        "all of it",
    ];
    let mut stages: Vec<Vec<f64>> = vec![Vec::new(); names.len()];
    for number in 0..=times {
        // Never the same text twice, and a pause, because nobody saves a file 20 times a second.
        let text = TODO.replace("Nothing to do", &format!("Nothing to do {number}"));
        host.save(text, now());
        let line = wait(&updates);
        std::thread::sleep(Duration::from_millis(100));
        if number == 0 {
            // The first one also waits for the spares to start.
            continue;
        }
        let ms = |from: u64, to: u64| to.saturating_sub(from) as f64 / 1000.0;
        let (transpile, check) = (ms(0, line.transpile), ms(0, line.check));
        let values = [
            transpile,
            check,
            ms(line.saved, line.built) - transpile - check,
            ms(line.built, line.tested),
            ms(line.tested, line.taken_over),
            ms(line.taken_over, line.described),
            ms(line.saved, line.described),
        ];
        for (stage, value) in stages.iter_mut().zip(values) {
            stage.push(value);
        }
    }
    for (name, values) in names.into_iter().zip(stages) {
        println!("{name:24} {}", summary(values));
    }
}

fn main() {
    let only = std::env::args().nth(1);
    let wanted = |name: &str| only.as_deref().is_none_or(|only| only == name);
    if wanted("memory") {
        memory();
    }
    if wanted("calls") {
        calls();
    }
    if wanted("swaps") {
        swaps(100);
    }
}
