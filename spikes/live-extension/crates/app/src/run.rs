//! Plays the agent and the user, and measures from outside what reaches the screen.

use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use serde::Serialize;
use serde_json::Value;
use spike_host::now;
use spike_measure::marker::{Marker, unwrap_counter};
use spike_measure::record::next_frame;
use spike_measure::screen::use_physical_pixels;
use spike_measure::{
    Analysis, Plan, Recording, ScreenReader, Summary, analyse, clock,
    process::{ProcessMeter, SystemLoad},
    record,
};

use crate::window::{self, Shown};

mod input;

const TODO: &str = include_str!("../../../extensions/good/todo.ts");
const BACKLOG: &str = include_str!("../../../extensions/good/backlog.ts");
const LARGEST: &str = include_str!("../../../extensions/good/largest.ts");
const EXTENSIONS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../extensions");
const KEY_LIMIT_MS: f64 = 33.;
const GAP_LIMIT_MS: f64 = 50.;

#[derive(Clone, Debug)]
pub struct Options {
    swaps: usize,
    every: Duration,
    /// Runs just as long without saving anything, to see what the window does on its own.
    still: bool,
    largest: bool,
    /// Passed on to the window.
    window: Vec<String>,
    label: String,
    out: Option<PathBuf>,
}

impl Options {
    pub fn parse(mut arguments: impl Iterator<Item = String>) -> Result<Self> {
        let mut options = Self {
            swaps: 100,
            every: Duration::from_millis(1200),
            still: false,
            largest: false,
            window: Vec::new(),
            label: String::new(),
            out: None,
        };
        while let Some(name) = arguments.next() {
            let value = arguments
                .next()
                .with_context(|| format!("{name} needs a value"))?;
            match name.as_str() {
                "--swaps" => options.swaps = value.parse()?,
                "--every-ms" => options.every = Duration::from_millis(value.parse()?),
                "--still" => options.still = value == "on",
                "--panel" => options.largest = value == "largest",
                "--pump" | "--priority" | "--rows" => options.window.extend([name, value]),
                "--label" => options.label = value,
                "--out" => options.out = Some(value.into()),
                _ => bail!("unknown option {name}"),
            }
        }
        Ok(options)
    }
}

/// The running app: a window, its host, and the file the extension is in.
struct App {
    window: Child,
    commands: ChildStdin,
    lines: Receiver<String>,
    /// Lines that arrived while waiting for something else.
    notes: Vec<String>,
    hwnd: isize,
    host: u32,
    folder: PathBuf,
}

impl App {
    fn launch(source: &str, arguments: &[String]) -> Result<(Self, ScreenReader)> {
        use_physical_pixels();
        let folder = std::env::temp_dir().join(format!("kedge-extension-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let file = folder.join("extension.ts");
        std::fs::write(&file, source)?;

        let [x, y, ..] = spike_window::Options::default().bounds;
        let mut reader = ScreenReader::new(x as i32, y as i32)?;
        let mut window = Command::new(std::env::current_exe()?)
            .arg("window")
            .arg(&file)
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let commands = window.stdin.take().context("no input")?;
        let output = BufReader::new(window.stdout.take().context("no output")?);
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let mut app = Self {
            window,
            commands,
            lines,
            notes: Vec::new(),
            hwnd: 0,
            host: 0,
            folder,
        };
        app.host = app.wait("host ")?.parse()?;
        app.hwnd = app.wait("window ")?.parse()?;
        let give_up = Instant::now() + Duration::from_secs(30);
        while next_frame(&mut reader, 100, &mut 0)?
            .and_then(|frame| frame.marker)
            .is_none()
        {
            ensure!(Instant::now() < give_up, "the window never became visible");
        }
        Ok((app, reader))
    }

    /// Saves the file the way careful programs do: all at once.
    fn save(&self, source: &str) -> Result<()> {
        let new = self.folder.join("extension.new");
        std::fs::write(&new, source)?;
        std::fs::rename(new, self.folder.join("extension.ts"))?;
        Ok(())
    }

    fn tell(&mut self, command: &str) -> Result<()> {
        writeln!(self.commands, "{command}").context("the window's process is gone")
    }

    /// The rest of the next line that starts like this.
    fn wait(&mut self, start: &str) -> Result<String> {
        self.wait_for(|line| line.strip_prefix(start).map(str::to_owned))
            .with_context(|| format!("waiting for {start:?}"))
    }

    fn wait_for<T>(&mut self, mut wanted: impl FnMut(&str) -> Option<T>) -> Result<T> {
        let give_up = Instant::now() + Duration::from_secs(60);
        loop {
            let line = self
                .lines
                .recv_timeout(give_up.saturating_duration_since(Instant::now()))
                .map_err(|_| anyhow!("no such answer. Before that: {:#?}", self.notes))?;
            if let Some(found) = wanted(&line) {
                return Ok(found);
            }
            self.notes.push(line);
        }
    }

    fn wait_until_shown(&mut self, after: u32) -> Result<Shown> {
        self.wait_for(|line| {
            let shown: Shown = serde_json::from_str(line.strip_prefix("shown ")?).ok()?;
            (shown.version > after).then_some(shown)
        })
    }

    /// What the panel shows, as text.
    fn panel(&mut self) -> Result<String> {
        self.tell(window::PANEL)?;
        self.wait("panel ")
    }

    fn wait_for_text(&mut self, text: &str) -> Result<()> {
        let give_up = Instant::now() + Duration::from_secs(20);
        loop {
            let panel = self.panel()?;
            if panel.contains(text) {
                return Ok(());
            }
            ensure!(
                Instant::now() < give_up,
                "the panel never showed {text:?}: {panel}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// How long the window's process took to end. A PC under full load can need many seconds.
    fn close(mut self) -> Result<Duration> {
        self.tell(window::QUIT)?;
        let start = Instant::now();
        while self.window.try_wait()?.is_none() {
            ensure!(
                start.elapsed() < Duration::from_secs(60),
                "the window's process didn't end by itself"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(start.elapsed())
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // Only still running after an error. Never leave the window on the screen.
        if matches!(self.window.try_wait(), Ok(None)) {
            let _ = self.window.kill();
        }
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// Runs until the window is closed or the time is up.
pub fn demo(time: Option<Duration>) -> Result<()> {
    let (mut app, _reader) = App::launch(TODO, &[])?;
    app.tell(window::STREAM)?;
    println!(
        "window {}\nEdit {}\nClose the window to quit.",
        app.hwnd,
        app.folder.join("extension.ts").display()
    );
    let start = Instant::now();
    while app.window.try_wait()?.is_none() {
        if time.is_some_and(|time| start.elapsed() > time) {
            println!("closed after {:.1?}", app.close()?);
            return Ok(());
        }
        while let Ok(line) = app.lines.try_recv() {
            println!("{line}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// The first criterion, with real clicks and key presses in the window.
pub fn check() -> Result<()> {
    let (mut app, _reader) = App::launch(TODO, &["--track".into(), "on".into()])?;
    let shown = app.wait_until_shown(0)?;
    println!("v{} is on screen", shown.version);

    let mut user = input::User::new(app.hwnd, app.window.id());
    let field = place(&mut app, "draft")?;
    user.click(field)?;
    user.type_letters("milk")?;
    app.wait_for_text(r#""value":"milk""#)?;
    println!("typed into the extension's field: the extension has the text");
    let add = place(&mut app, "add")?;
    user.click(add)?;
    app.wait_for_text(r#""value":"1 open""#)?;
    println!("clicked Add: the extension added the item to its list");
    let done = place(&mut app, "todos/1/toggle")?;
    user.click(done)?;
    app.wait_for_text(r#""value":"0 open""#)?;
    println!("clicked Done in the list row: the extension updated it");

    let field = place(&mut app, "draft")?;
    user.click(field)?;
    user.type_letters("half a")?;
    app.wait_for_text(r#""value":"half a""#)?;
    // Its tests look for the old words, so they have to change along.
    let second = TODO
        .replace(
            " open`, { tone: \"muted\" }",
            " left to do`, { tone: \"accent\" }",
        )
        .replace(" open\")", " left to do\")");
    app.save(&second)?;
    let shown = app.wait_until_shown(1)?;
    app.wait_for_text("0 left to do")?;
    ensure!(
        app.panel()?.contains("milk"),
        "the list is empty after the swap"
    );
    app.tell("field draft")?;
    ensure!(
        app.wait("field ")? == "half a",
        "the unfinished text is gone"
    );
    user.type_letters("b")?;
    app.wait_for_text(r#""value":"half ab""#)?;
    println!(
        "v{} is on screen with the list and the unfinished text. Typing went on",
        shown.version
    );

    app.save(&second.replace("todo.done).length", "todo.finished).length"))?;
    let update = app.wait("update ")?;
    ensure!(
        update.contains("rejected") && update.contains("2339"),
        "{update}"
    );
    app.wait_for_text("0 left to do")?;
    println!(
        "a type error is rejected, and v2 stays: {}",
        first_problem(&update)
    );

    app.save(&std::fs::read_to_string(format!(
        "{EXTENSIONS}/hostile/when-clicked/loop.ts"
    ))?)?;
    app.wait_until_shown(2)?;
    let go = place(&mut app, "go")?;
    user.click(go)?;
    let update = app.wait_for(|line| line.contains("rolledBack").then(|| line.to_owned()))?;
    app.wait_for_text("0 left to do")?;
    ensure!(
        app.panel()?.contains("milk"),
        "the list is empty after rolling back"
    );
    println!("an endless loop is stopped and rolled back to v2: {update}");
    app.close()?;
    println!("passed");
    Ok(())
}

fn place(app: &mut App, id: &str) -> Result<(i32, i32)> {
    let give_up = Instant::now() + Duration::from_secs(10);
    loop {
        app.tell(&format!("{} {id}", window::PLACE))?;
        let answer = app.wait("place ")?;
        if let Some((x, y)) = answer.split_once(' ') {
            return Ok((x.parse()?, y.parse()?));
        }
        ensure!(Instant::now() < give_up, "{id} is nowhere on screen");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn first_problem(update: &str) -> String {
    let update: Value = serde_json::from_str(update).unwrap_or_default();
    let problem = &update["rejected"]["problems"][0];
    format!(
        "{}:{} TS{} {}",
        problem["line"], problem["column"], problem["code"], problem["message"]
    )
}

#[derive(Serialize)]
struct Report {
    label: String,
    window: Vec<String>,
    swaps: usize,
    screen: Analysis,
    /// Key to screen, for keys that waited while a new version was drawn, and for all others.
    keys_during_swaps: Summary,
    other_keys: Summary,
    /// From one step to the next, in milliseconds.
    steps: Vec<(&'static str, Summary)>,
    window_cpu_percent_of_a_core: f64,
    /// Of the whole PC, with everything else that runs on it.
    pc_busy_percent: f64,
    typed_but_missing: i64,
    problems: Vec<String>,
}

/// A version of the panel that no one has seen before.
fn numbered(number: usize, largest: bool) -> String {
    let source = if largest { LARGEST } else { BACKLOG };
    source.replace(
        "VERSION: number = 0",
        &format!("VERSION: number = {number}"),
    )
}

pub fn swaps(options: &Options) -> Result<()> {
    let (mut app, mut reader) = App::launch(&numbered(0, options.largest), &options.window)?;
    app.wait_until_shown(0)?;
    app.tell(window::STREAM)?;
    std::thread::sleep(Duration::from_secs(2));

    let meter = ProcessMeter::new(app.window.id())?;
    let duration = options.every * u32::try_from(options.swaps)? + Duration::from_secs(1);
    let (hwnd, process) = (app.hwnd, app.window.id());
    let typed_before = status(&mut app)?.1;
    let (offset, cpu, load) = (clock_offset(), meter.cpu()?, SystemLoad::now()?);
    let recording = std::thread::scope(|scope| {
        let recording =
            scope.spawn(|| record(&mut reader, hwnd, process, Plan::held_key(duration)));
        let start = Instant::now();
        for number in 1..=options.swaps {
            if !options.still {
                app.save(&numbered(number, options.largest))?;
            }
            let next = options.every * u32::try_from(number)?;
            std::thread::sleep(next.saturating_sub(start.elapsed()));
        }
        recording
            .join()
            .map_err(|_| anyhow!("the recording panicked"))?
    })?;
    let cpu = meter.cpu_since(cpu)?.percent_of_one_core;
    let pc_busy_percent = load.percent_since()?;
    let typed = status(&mut app)?.1 - typed_before;

    let mut problems = Vec::new();
    let shown: Vec<Shown> = app
        .notes
        .iter()
        .filter_map(|line| serde_json::from_str(line.strip_prefix("shown ")?).ok())
        .collect();
    if shown.len() != options.swaps && !options.still {
        problems.push(format!(
            "{} of {} versions were shown",
            shown.len(),
            options.swaps
        ));
    }
    problems.extend(
        app.notes
            .iter()
            .filter(|line| !line.starts_with("shown "))
            .cloned(),
    );

    let screen = analyse(&recording, GAP_LIMIT_MS);
    let shown = visible(shown, &recording, offset);
    let (keys_during_swaps, other_keys) = keys(&shown, &recording, offset);
    let report = Report {
        label: options.label.clone(),
        window: options.window.clone(),
        swaps: shown.len(),
        keys_during_swaps,
        other_keys,
        steps: steps(&shown),
        window_cpu_percent_of_a_core: cpu,
        pc_busy_percent,
        typed_but_missing: screen.key_presses as i64 - typed as i64,
        screen,
        problems,
    };
    print!("{}", describe(&report)?);
    if let Some(path) = &options.out {
        std::fs::write(path, serde_json::to_string_pretty(&report)? + "\n")?;
    }
    println!("the window closed after {:.1?}", app.close()?);
    Ok(())
}

fn status(app: &mut App) -> Result<(u64, u64)> {
    app.tell(window::STATUS)?;
    let answer = app.wait("status ")?;
    let numbers: Vec<u64> = answer
        .split(' ')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .context("reading the status")?;
    Ok((numbers[0], numbers[1]))
}

/// Microseconds of system time at clock tick zero.
fn clock_offset() -> f64 {
    let before = clock::now();
    let time = now();
    let ticks = (before + clock::now()) as f64 / 2.;
    time as f64 - ticks * 1e6 / clock::frequency() as f64
}

/// Adds when the first image with a version reached the screen, in microseconds of system time. If
/// its frame was never presented, a later one counts.
fn visible(shown: Vec<Shown>, recording: &Recording, offset: f64) -> Vec<(Shown, f64)> {
    let find = |shown: Shown| {
        let frame = recording.frames.iter().find(|frame| {
            frame
                .marker
                .is_some_and(|marker| marker.frame >= shown.frame)
        })?;
        Some((shown, system_time(frame.presented_at, recording, offset)))
    };
    shown.into_iter().filter_map(find).collect()
}

fn system_time(ticks: i64, recording: &Recording, offset: f64) -> f64 {
    ticks as f64 * 1e6 / recording.frequency as f64 + offset
}

/// Key to screen in milliseconds: first the keys that were pressed or still waiting while the window
/// had a new version to draw, then all others.
fn keys(shown: &[(Shown, f64)], recording: &Recording, offset: f64) -> (Summary, Summary) {
    let time = |ticks| system_time(ticks, recording, offset);
    let (mut during, mut others) = (Vec::new(), Vec::new());
    let mut count = recording.keys_before;
    let mut waiting = recording.key_presses.iter();
    for frame in &recording.frames {
        let Some(marker) = frame.marker else { continue };
        let before = count;
        count = unwrap_counter(count, marker.keys, Marker::KEY_RANGE);
        for &pressed in waiting.by_ref().take((count - before) as usize) {
            let (pressed, seen) = (time(pressed), time(frame.presented_at));
            let swapping = shown
                .iter()
                .any(|(version, visible)| pressed < *visible && seen > version.received as f64);
            let keys = if swapping { &mut during } else { &mut others };
            keys.push((seen - pressed) / 1000.);
        }
    }
    (Summary::of(during), Summary::of(others))
}

/// How long each step took, for every version that went live.
fn steps(shown: &[(Shown, f64)]) -> Vec<(&'static str, Summary)> {
    let mut steps: Vec<(&'static str, Vec<f64>)> = [
        "saved to noticed",
        "type check",
        "rest of the build",
        "load and test",
        "take over and first view",
        "host to window",
        "window to painted",
        "painted to on screen",
        "saved to on screen",
    ]
    .map(|name| (name, Vec::new()))
    .into();
    for (shown, visible) in shown {
        let Shown {
            timeline: line,
            received,
            painted,
            ..
        } = shown;
        let ms = |from: f64, to: f64| (to - from) / 1000.;
        let [saved, noticed, built, tested, described, received, painted] = [
            line.saved,
            line.noticed,
            line.built,
            line.tested,
            line.described,
            *received,
            *painted,
        ]
        .map(|time| time as f64);
        let check = line.check as f64 / 1000.;
        let values = [
            ms(saved, noticed),
            check,
            ms(noticed, built) - check,
            ms(built, tested),
            ms(tested, described),
            ms(described, received),
            ms(received, painted),
            ms(painted, *visible),
            ms(saved, *visible),
        ];
        for (step, value) in steps.iter_mut().zip(values) {
            step.1.push(value);
        }
    }
    steps
        .into_iter()
        .map(|(name, values)| (name, Summary::of(values)))
        .collect()
}

fn describe(report: &Report) -> Result<String> {
    let mut text = String::new();
    let screen = &report.screen;
    let verdict = |passed: bool| if passed { "pass" } else { "FAIL" };
    writeln!(
        text,
        "== {} ({} swaps) {}",
        report.label,
        report.swaps,
        report.window.join(" ")
    )?;
    for problem in &report.problems {
        writeln!(
            text,
            "NOTE {}",
            problem.chars().take(200).collect::<String>()
        )?;
    }
    writeln!(
        text,
        "{:.0} s, {:.1} frames/s on screen, {} painted but not shown, {} updates missed, {} unreadable, window at {:.0} % of a core, PC {:.0} % busy",
        screen.seconds,
        screen.frames_per_second,
        screen.frames_not_shown,
        screen.updates_missed,
        screen.unreadable,
        report.window_cpu_percent_of_a_core,
        report.pc_busy_percent,
    )?;
    writeln!(
        text,
        "{}",
        line("key to screen, ms", &screen.key_to_present)
    )?;
    writeln!(
        text,
        "{}",
        line("gap between frames, ms", &screen.frame_gap)
    )?;
    writeln!(
        text,
        "key to screen p99 within {KEY_LIMIT_MS} ms: {} ({} keys, {} never seen, {} not typed)",
        verdict(screen.key_to_present.p99 <= KEY_LIMIT_MS && screen.keys_missing == 0),
        screen.key_presses,
        screen.keys_missing,
        report.typed_but_missing,
    )?;
    writeln!(
        text,
        "no gap over {GAP_LIMIT_MS} ms: {} ({} over)",
        verdict(screen.gaps_over_limit == 0),
        screen.gaps_over_limit
    )?;
    if report.swaps > 0 {
        let during = &report.keys_during_swaps;
        writeln!(text, "{}", line("key to screen in a swap", during))?;
        writeln!(text, "{}", line("all other keys", &report.other_keys))?;
        for (name, summary) in &report.steps {
            writeln!(text, "{}", line(name, summary))?;
        }
    }
    Ok(text)
}

fn line(name: &str, summary: &Summary) -> String {
    format!(
        "{name:<26} p50 {:>7.2}  p95 {:>7.2}  p99 {:>7.2}  max {:>7.2}  n {}",
        summary.p50, summary.p95, summary.p99, summary.max, summary.count
    )
}

/// A small panel to go back to.
fn counter() -> String {
    String::from(
        r#"import { button, column, panel, text } from "kedge";
export default panel({
  title: "Counter",
  state: { clicks: 0 },
  view: ({ state, set }) =>
    column([
      text(`good ${state.clicks}`),
      button({ id: "count", label: "Count", onClick: () => set({ clicks: state.clicks + 1 }) }),
    ]),
});
"#,
    )
}

pub fn hostile(options: &Options) -> Result<()> {
    let mut cases: Vec<PathBuf> = std::fs::read_dir(format!("{EXTENSIONS}/hostile/when-clicked"))?
        .map(|entry| Ok(entry?.path()))
        .collect::<Result<_>>()?;
    cases.sort();
    // The ones that end in a rollback.
    cases.retain(|path| {
        std::fs::read_to_string(path).is_ok_and(|source| !source.starts_with("// Expect a report"))
    });
    let (mut app, mut reader) = App::launch(&counter(), &options.window)?;
    let mut version = app.wait_until_shown(0)?.version;
    app.tell(window::STREAM)?;
    std::thread::sleep(Duration::from_secs(2));

    let (hwnd, process) = (app.hwnd, app.window.id());
    let duration = Duration::from_millis(3500) * u32::try_from(cases.len())?;
    let load = SystemLoad::now()?;
    let (recording, outcomes) = std::thread::scope(|scope| -> Result<_> {
        let recording =
            scope.spawn(|| record(&mut reader, hwnd, process, Plan::held_key(duration)));
        let (start, mut outcomes) = (Instant::now(), Vec::new());
        for (number, case) in cases.iter().enumerate() {
            outcomes.push(try_hostile(&mut app, case, &mut version, number)?);
            let next = Duration::from_millis(3500) * u32::try_from(number + 1)?;
            std::thread::sleep(next.saturating_sub(start.elapsed()));
        }
        let recording = recording
            .join()
            .map_err(|_| anyhow!("the recording panicked"))??;
        Ok((recording, outcomes))
    })?;
    let pc_busy_percent = load.percent_since()?;
    ensure!(app.window.try_wait()?.is_none(), "the window ended");

    let report = HostileReport {
        label: options.label.clone(),
        window: options.window.clone(),
        pc_busy_percent,
        slowest_answer_of_the_host_ms: outcomes
            .iter()
            .map(|outcome| outcome.slowest_answer_ms)
            .fold(0., f64::max),
        screen: analyse(&recording, GAP_LIMIT_MS),
        outcomes,
    };
    println!(
        "== {} (hostile extensions), PC {:.0} % busy {}",
        report.label,
        report.pc_busy_percent,
        report.window.join(" ")
    );
    for Outcome {
        name,
        why,
        back_after_ms,
        slowest_answer_ms,
    } in &report.outcomes
    {
        println!(
            "{name:18} good version back after {back_after_ms:>4.0} ms, host answers within {slowest_answer_ms:>5.1} ms  {why}"
        );
    }
    let screen = &report.screen;
    println!("{}", line("key to screen, ms", &screen.key_to_present));
    println!("{}", line("gap between frames, ms", &screen.frame_gap));
    println!(
        "{} keys, {} never seen, {} gaps over {GAP_LIMIT_MS} ms, slowest answer of the host {:.1} ms",
        screen.key_presses,
        screen.keys_missing,
        screen.gaps_over_limit,
        report.slowest_answer_of_the_host_ms
    );
    if let Some(path) = &options.out {
        std::fs::write(path, serde_json::to_string_pretty(&report)? + "\n")?;
    }
    println!("the window closed after {:.1?}", app.close()?);
    Ok(())
}

#[derive(Serialize)]
struct HostileReport {
    label: String,
    window: Vec<String>,
    pc_busy_percent: f64,
    slowest_answer_of_the_host_ms: f64,
    screen: Analysis,
    outcomes: Vec<Outcome>,
}
#[derive(Serialize)]
struct Outcome {
    name: String,
    why: String,
    /// From the click until the host had put the good version back.
    back_after_ms: f64,
    /// The slowest answer of the host while it dealt with this extension.
    slowest_answer_ms: f64,
}

fn try_hostile(app: &mut App, case: &Path, version: &mut u32, number: usize) -> Result<Outcome> {
    let name = case
        .file_stem()
        .context("no name")?
        .to_string_lossy()
        .into_owned();
    // The text has to be new each time, or the host has nothing to do.
    app.save(&format!("{}// {number}\n", std::fs::read_to_string(case)?))?;
    *version = app
        .wait_until_shown(*version)
        .with_context(|| name.clone())?
        .version;

    let start = Instant::now();
    let (mut pong, mut asked) = (Duration::ZERO, Instant::now());
    app.tell(&format!("{} go", window::CLICK))?;
    app.tell(window::PING)?;
    let why = loop {
        let line = app.wait_for(|line| {
            let wanted = line.starts_with("pong ") || line.contains("rolledBack");
            wanted.then(|| line.to_owned())
        })?;
        if let Some(update) = line.strip_prefix("update ") {
            let update: Value = serde_json::from_str(update)?;
            let why = &update["rolledBack"]["why"];
            let message = why["message"].as_str().unwrap_or_default();
            break format!(
                "{}: {}",
                why["kind"],
                message.lines().next().unwrap_or_default()
            );
        }
        pong = pong.max(asked.elapsed());
        std::thread::sleep(Duration::from_millis(5));
        asked = Instant::now();
        // The slow leak needs more than one click.
        app.tell(&format!("{} go", window::CLICK))?;
        app.tell(window::PING)?;
    };
    let back_after = start.elapsed();
    // One ping is still out.
    app.wait("pong ")?;
    pong = pong.max(asked.elapsed());
    app.wait_for_text("good 0")?;
    Ok(Outcome {
        name,
        why,
        back_after_ms: back_after.as_secs_f64() * 1000.,
        slowest_answer_ms: pong.as_secs_f64() * 1000.,
    })
}
