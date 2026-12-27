//! Runs the window process through its phases and reports what the screen showed.

use std::{
    fmt::Write as _,
    fs,
    io::{BufRead as _, BufReader, Write as _},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{Receiver, channel},
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use serde::Serialize;
use spike_measure::{
    Analysis, Plan, Recording, ScreenFrame, ScreenReader, Summary, analyse, clock,
    process::{CpuUse, Memory, ProcessMeter, SystemLoad},
    record,
    record::next_frame,
    screen::{client_area, keep_display_on, use_physical_pixels},
};

use crate::{options::Options, window};

/// The gate's limits.
const KEY_LIMIT_MS: f64 = 33.;
const GAP_LIMIT_MS: f64 = 50.;

#[derive(Serialize)]
struct Report {
    label: String,
    window: Vec<String>,
    /// From starting the process to the compositor presenting its first frame.
    first_frame_ms: f64,
    idle_before: Phase,
    streaming: Phase,
    typing_while_streaming: Phase,
    idle_after: Phase,
    screen: Analysis,
    rows_at_end: u64,
    tokens_streamed: u64,
    valid: bool,
    problems: Vec<String>,
}

#[derive(Default, Serialize)]
struct Phase {
    seconds: f64,
    cpu: CpuUse,
    memory: Memory,
    frames_drawn_per_second: f64,
    /// Transcript rows that were laid out, not reused.
    rows_laid_out_per_second: f64,
    editor_layouts_per_second: f64,
    /// How busy the whole PC was, in percent of all cores.
    system_load_percent: f64,
}

pub fn run(options: &Options) -> Result<()> {
    use_physical_pixels();
    keep_display_on();
    let (mut app, mut reader, first_frame_ms) = Window::launch(options)?;
    let meter = ProcessMeter::new(app.process())?;
    std::thread::sleep(options.settle);

    let idle_before = app.quiet_phase(&meter, options.idle)?;
    app.tell(window::STREAM)?;
    // Let the first message grow, so that the transcript really moves.
    std::thread::sleep(Duration::from_secs(1));
    let streaming = app.quiet_phase(&meter, options.stream)?;

    if options.costs {
        if options.stacks {
            app.tell(window::STACKS)?;
        }
        app.costs()?;
        let recording = record(
            &mut reader,
            app.hwnd,
            app.process(),
            Plan::held_key(options.seconds),
        )?;
        print!("{}", describe_pauses(&recording, &app.costs()?)?);
        return app.close();
    }
    if options.verify {
        verify(&mut app, &mut reader, options.seconds)?;
        return app.close();
    }

    let (hwnd, process) = (app.hwnd, app.process());
    let before = app.status()?;
    let plan = Plan::held_key(options.seconds);
    let (typing_while_streaming, recording) = app.phase(&meter, || {
        let recording = record(&mut reader, hwnd, process, plan)?;
        // First of all, so that nothing that goes wrong later can lose the run.
        if let Some(path) = &options.samples {
            fs::write(path, samples(&recording)?)
                .with_context(|| format!("writing {}", path.display()))?;
        }
        Ok(recording)
    })?;
    let after = app.status()?;
    app.tell(window::PAUSE)?;
    std::thread::sleep(options.settle);
    let idle_after = app.quiet_phase(&meter, options.idle)?;
    if let Some(path) = &options.samples
        && let Err(error) = app
            .painted()
            .and_then(|times| add_painted(path, &recording, &times))
    {
        eprintln!("the times of the window's own frames are missing: {error:#}");
    }
    app.close()?;

    let screen = analyse(&recording, GAP_LIMIT_MS);
    let mut problems = Vec::new();
    let typed = after.typed - before.typed;
    if typed != screen.key_presses as u64 {
        problems.push(format!(
            "{} keys were pressed but the editor took {typed}",
            screen.key_presses
        ));
    }
    if screen.keys_missing > 0 {
        problems.push(format!("{} keys never became visible", screen.keys_missing));
    }
    if screen.unreadable > 0 {
        problems.push(format!(
            "the strip was covered in {} screen updates",
            screen.unreadable
        ));
    }
    if screen.capture_restarts > 0 {
        problems.push("the screen capture was interrupted".into());
    }
    let report = Report {
        label: options.label.clone(),
        window: options.window_arguments.clone(),
        first_frame_ms,
        idle_before,
        streaming,
        typing_while_streaming,
        idle_after,
        screen,
        rows_at_end: after.rows,
        tokens_streamed: after.tokens - before.tokens,
        valid: problems.is_empty(),
        problems,
    };
    print!("{}", describe(&report)?);
    if let Some(path) = &options.out {
        fs::write(path, serde_json::to_string_pretty(&report)? + "\n")
            .with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

/// Holds a key down in a window that's already open and paints the strip in its top left corner.
pub fn watch(options: &Options) -> Result<()> {
    use_physical_pixels();
    keep_display_on();
    let (hwnd, process) = options.target.context("--target is missing")?;
    let area = client_area(hwnd)?;
    let mut reader = ScreenReader::new(area.left, area.top)?;
    let give_up_at = clock::now() + clock::ticks(Duration::from_secs(20));
    loop {
        ensure!(
            clock::now() < give_up_at,
            "the window's strip isn't visible"
        );
        if let Some(frame) = next_frame(&mut reader, 100, &mut 0)?
            && frame.marker.is_some()
        {
            break;
        }
    }
    let load = SystemLoad::now()?;
    let plan = Plan::held_key(options.seconds);
    let recording = record(&mut reader, hwnd, process, plan)?;
    if let Some(path) = &options.samples {
        fs::write(path, samples(&recording)?)
            .with_context(|| format!("writing {}", path.display()))?;
    }
    let screen = analyse(&recording, GAP_LIMIT_MS);
    println!("== {}", options.label);
    if screen.keys_missing + screen.unreadable > 0 || screen.capture_restarts > 0 {
        println!(
            "NOT VALID: {} keys never became visible, the strip was covered in {} screen updates, \
             the capture was interrupted {} times",
            screen.keys_missing, screen.unreadable, screen.capture_restarts
        );
    }
    print!("{}", describe_screen(&screen)?);
    println!("the PC was {:.0} % busy", load.percent_since()?);
    if let Some(path) = &options.out {
        fs::write(path, serde_json::to_string_pretty(&screen)? + "\n")
            .with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

pub fn startup(options: &Options) -> Result<()> {
    use_physical_pixels();
    keep_display_on();
    let mut times: Vec<(String, Vec<f64>)> = Vec::new();
    for _ in 0..options.launches {
        let (mut app, _, first_frame_ms) = Window::launch(options)?;
        app.steps
            .push(("first frame on screen".into(), first_frame_ms));
        for (step, ms) in app.steps.drain(..) {
            match times.iter_mut().find(|(name, _)| *name == step) {
                Some((_, times)) => times.push(ms),
                None => times.push((step, vec![ms])),
            }
        }
        std::thread::sleep(Duration::from_millis(500));
        app.close()?;
        std::thread::sleep(Duration::from_millis(500));
    }
    println!("ms since the process was started");
    for (step, times) in times {
        println!("{}", line(&step, &Summary::of(times)));
    }
    Ok(())
}

/// The measured process.
struct Window {
    child: Child,
    commands: ChildStdin,
    lines: Receiver<String>,
    hwnd: isize,
    /// What the process did until its window was open, in milliseconds after its start.
    steps: Vec<(String, f64)>,
}

struct Status {
    frames: u64,
    typed: u64,
    tokens: u64,
    rows: u64,
    row_renders: u64,
    editor_renders: u64,
}

impl Window {
    /// Starts the process and waits until its first frame is on the screen. Returns how long
    /// that took in milliseconds.
    fn launch(options: &Options) -> Result<(Self, ScreenReader, f64)> {
        let [x, y, ..] = options.window.bounds;
        let mut reader = ScreenReader::new(x as i32, y as i32)?;
        let started_at = clock::now();
        let mut child = Command::new(std::env::current_exe()?)
            .arg("window")
            .args(&options.window_arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let commands = child.stdin.take().context("no input")?;
        let output = BufReader::new(child.stdout.take().context("no output")?);
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let mut app = Self {
            child,
            commands,
            lines,
            hwnd: 0,
            steps: Vec::new(),
        };

        let give_up_at = started_at + clock::ticks(Duration::from_secs(30));
        let first_frame = loop {
            if let Some(exit) = app.child.try_wait()? {
                bail!("the window's process ended early: {exit}");
            }
            ensure!(
                clock::now() < give_up_at,
                "the window's strip never became visible"
            );
            if let Some(frame) = next_frame(&mut reader, 100, &mut 0)?
                && frame.marker.is_some()
            {
                break frame.presented_at;
            }
        };
        loop {
            let line = app.lines.recv_timeout(Duration::from_secs(20))?;
            if let Some(step) = line.strip_prefix(window::STEP) {
                let (at, name) = step.trim().split_once(' ').context("a nameless step")?;
                let ms = clock::millis(at.parse::<i64>()? - started_at);
                app.steps.push((name.into(), ms));
            } else if let Some(handle) = line.strip_prefix(window::WINDOW) {
                app.hwnd = handle.trim().parse()?;
                break;
            }
        }
        Ok((app, reader, clock::millis(first_frame - started_at)))
    }

    fn process(&self) -> u32 {
        self.child.id()
    }

    fn tell(&mut self, command: &str) -> Result<()> {
        writeln!(self.commands, "{command}").context("the window's process is gone")
    }

    fn answer(&self, kind: &str) -> Result<Vec<String>> {
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(20))
                .context("the window's process doesn't answer")?;
            let mut words = line.split_whitespace().map(String::from);
            if words.next().as_deref() == Some(kind) {
                return Ok(words.collect());
            }
        }
    }

    fn status(&mut self) -> Result<Status> {
        self.tell(window::STATUS)?;
        let numbers = self
            .answer(window::STATUS)?
            .iter()
            .map(|word| Ok(word.parse::<u64>()?))
            .collect::<Result<Vec<_>>>()?;
        let [frames, typed, tokens, rows, row_renders, editor_renders] = numbers[..] else {
            bail!("an incomplete answer: {numbers:?}");
        };
        Ok(Status {
            frames,
            typed,
            tokens,
            rows,
            row_renders,
            editor_renders,
        })
    }

    /// When the window painted each of its frames, in clock ticks.
    fn painted(&mut self) -> Result<Vec<i64>> {
        self.tell(window::PAINTED)?;
        let times = self.answer(window::PAINTED)?;
        times.iter().map(|time| Ok(time.parse()?)).collect()
    }

    /// Where the UI thread's time went since the last call. Empty without the feature.
    fn costs(&mut self) -> Result<String> {
        self.tell(window::COSTS)?;
        let mut text = String::new();
        loop {
            let line = self.lines.recv_timeout(Duration::from_secs(120))?;
            match line.strip_prefix("cost ") {
                Some(cost) => writeln!(text, "{cost}")?,
                None if line == "costs-end" => return Ok(text),
                None => {}
            }
        }
    }

    /// Measures while the runner only waits.
    fn quiet_phase(&mut self, meter: &ProcessMeter, duration: Duration) -> Result<Phase> {
        let (phase, ()) = self.phase(meter, || {
            std::thread::sleep(duration);
            Ok(())
        })?;
        Ok(phase)
    }

    fn phase<T>(
        &mut self,
        meter: &ProcessMeter,
        work: impl FnOnce() -> Result<T>,
    ) -> Result<(Phase, T)> {
        let before = self.status()?;
        let (cpu, system, started_at) = (meter.cpu()?, SystemLoad::now()?, clock::now());
        let result = work()?;
        let seconds = clock::millis(clock::now() - started_at) / 1000.;
        let cpu = meter.cpu_since(cpu)?;
        let system_load_percent = system.percent_since()?;
        let memory = meter.memory()?;
        let after = self.status()?;
        let per_second = |before: u64, after: u64| (after - before) as f64 / seconds;
        Ok((
            Phase {
                seconds,
                cpu,
                memory,
                frames_drawn_per_second: per_second(before.frames, after.frames),
                rows_laid_out_per_second: per_second(before.row_renders, after.row_renders),
                editor_layouts_per_second: per_second(before.editor_renders, after.editor_renders),
                system_load_percent,
            },
            result,
        ))
    }

    fn close(mut self) -> Result<()> {
        self.tell(window::QUIT)?;
        let quit_at = clock::now();
        let give_up_at = quit_at + clock::ticks(Duration::from_secs(20));
        while clock::now() < give_up_at {
            if let Some(exit) = self.child.try_wait()? {
                let took = clock::millis(clock::now() - quit_at);
                if took > 1000. {
                    eprintln!("the window's process took {took:.0} ms to end: {exit}");
                }
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        bail!("the window's process didn't end by itself")
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // Only still running after an error. Never leave the window on the screen.
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
        }
    }
}

/// Checks that the pixels of the editor change in exactly those screen updates in which the
/// strip reports another key press.
fn verify(app: &mut Window, reader: &mut ScreenReader, duration: Duration) -> Result<()> {
    let mut area = client_area(app.hwnd)?;
    // The last 88 pixels belong to the editor alone while its text fits in three lines.
    area.top = area.bottom - 88;
    area.left += 16;
    area.right -= 16;
    let (hwnd, process) = (app.hwnd, app.process());
    let stop_at = clock::now() + clock::ticks(duration);
    let keys = std::thread::spawn(move || -> Result<()> {
        let mut key = spike_measure::keys::HeldKey::new(hwnd, process);
        while clock::now() < stop_at {
            key.press()?;
            std::thread::sleep(Duration::from_millis(33));
        }
        key.release()
    });
    let (mut last, mut both, mut only_strip, mut only_pixels) = (None, 0, 0, 0);
    while clock::now() < stop_at {
        let Some((frame, pixels)) = reader.next_with_hash(100, area)? else {
            continue;
        };
        let Some(marker) = frame.marker else {
            continue;
        };
        if let Some((keys, hash)) = last.replace((marker.keys, pixels)) {
            match (keys != marker.keys, hash != pixels) {
                (true, true) => both += 1,
                (true, false) => only_strip += 1,
                (false, true) => only_pixels += 1,
                (false, false) => {}
            }
        }
    }
    keys.join().expect("the key thread panicked")?;
    println!(
        "screen updates in which the strip and the editor changed together: {both}\n\
         only the strip changed: {only_strip}\nonly the editor changed: {only_pixels}"
    );
    Ok(())
}

/// Lists every time the picture stood still for more than one refresh, each with what the UI
/// thread did meanwhile. Then the summary from `costs`.
fn describe_pauses(recording: &Recording, costs: &str) -> Result<String> {
    let ms = |ticks: i64| ticks as f64 * 1000. / recording.frequency as f64;
    let (single, summary): (Vec<_>, Vec<_>) =
        costs.lines().partition(|line| line.starts_with("single "));
    let mut work = Vec::new();
    for line in single {
        let mut words = line.splitn(4, ' ').skip(1);
        let (Some(at), Some(took), Some(name)) = (words.next(), words.next(), words.next()) else {
            bail!("an incomplete line: {line}");
        };
        let start = at.parse::<i64>()?;
        let end = start + (took.parse::<f64>()? * recording.frequency as f64 / 1000.) as i64;
        work.push((start, end, name));
    }
    // Keys come from this process, so a late one means that the whole PC stood still.
    for (&at, &late) in recording.key_presses.iter().zip(&recording.key_delays) {
        work.push((at - late, at, "a key was late"));
    }
    for &(start, end) in &recording.stalls {
        work.push((start, end, "the window system stood still"));
    }
    work.sort_unstable();

    let mut text = format!(
        "started when the clock showed {:.3} s\n",
        ms(recording.started_at) / 1000. % 1000.
    );
    let readable = recording
        .frames
        .iter()
        .filter(|frame| frame.marker.is_some());
    let mut last_new: Option<&ScreenFrame> = None;
    let mut missed = 0;
    for frame in readable {
        missed += frame.updates.saturating_sub(1);
        if last_new
            .is_some_and(|last| last.marker.map(|m| m.frame) == frame.marker.map(|m| m.frame))
        {
            continue;
        }
        if let Some(last) = last_new.replace(frame) {
            let (from, to) = (last.presented_at, frame.presented_at);
            if ms(to - from) > 25. {
                let second = ms(to - recording.started_at) / 1000.;
                writeln!(
                    text,
                    "{second:>8.3} s  still for {:>5.1} ms, {missed} updates missed",
                    ms(to - from)
                )?;
                for (start, end, name) in &work {
                    if *end > from - clock::ticks(Duration::from_millis(25)) && *start < to {
                        writeln!(
                            text,
                            "              from {:>6.1} ms for {:>5.1} ms: {name}",
                            ms(start - from),
                            ms(end - start)
                        )?;
                    }
                }
            }
        }
        missed = 0;
    }
    text += &summary.join("\n");
    text.push('\n');
    Ok(text)
}

fn line(name: &str, summary: &Summary) -> String {
    format!(
        "{name:<26} p50 {:>7.2}  p90 {:>7.2}  p95 {:>7.2}  p99 {:>7.2}  p99.9 {:>7.2}  max {:>7.2}  n {}",
        summary.p50,
        summary.p90,
        summary.p95,
        summary.p99,
        summary.p999,
        summary.max,
        summary.count
    )
}

fn describe_screen(screen: &Analysis) -> Result<String> {
    let mut text = String::new();
    let verdict = |passed: bool| if passed { "pass" } else { "FAIL" };
    writeln!(
        text,
        "{:.0} s, {:.1} frames/s on screen, {} painted but not shown, refresh {:.2} ms, {} updates missed",
        screen.seconds,
        screen.frames_per_second,
        screen.frames_not_shown,
        screen.refresh_ms,
        screen.updates_missed
    )?;
    writeln!(
        text,
        "{}",
        line("key to present, ms", &screen.key_to_present)
    )?;
    writeln!(
        text,
        "{}",
        line("key to scan-out, ms", &screen.key_to_scanout)
    )?;
    writeln!(
        text,
        "{}",
        line("gap between frames, ms", &screen.frame_gap)
    )?;
    writeln!(
        text,
        "{}",
        line("present after vblank, ms", &screen.present_after_vblank)
    )?;
    writeln!(
        text,
        "{}",
        line("key timer late, ms", &screen.key_timer_late)
    )?;
    writeln!(text, "{}", line("capture late, ms", &screen.capture_late))?;
    writeln!(
        text,
        "{}",
        line("window system stalls, ms", &screen.window_system_stalls)
    )?;
    writeln!(
        text,
        "gaps of one, two, three ... refreshes: {:?}",
        screen.gaps_by_refreshes
    )?;
    for gap in screen
        .worst_gaps
        .iter()
        .filter(|gap| gap.ms > 2.5 * screen.refresh_ms)
    {
        writeln!(
            text,
            "    {:.1} ms at {:.1} s, the window system stood still for {:.1} ms of it{}",
            gap.ms,
            gap.ended_at_s,
            gap.stalled_ms,
            if gap.unsure { ", updates missed" } else { "" }
        )?;
    }
    writeln!(
        text,
        "1. key to screen p99 within {KEY_LIMIT_MS} ms: {}",
        verdict(screen.key_to_present.p99 <= KEY_LIMIT_MS && screen.keys_missing == 0)
    )?;
    writeln!(
        text,
        "2. no gap over {GAP_LIMIT_MS} ms: {} ({} over, {} of them unsure because updates were missed)",
        if screen.gaps_over_limit > 0 && screen.gaps_over_limit == screen.gaps_unsure {
            "UNDECIDED"
        } else {
            verdict(screen.gaps_over_limit == 0)
        },
        screen.gaps_over_limit,
        screen.gaps_unsure
    )?;
    Ok(text)
}

fn describe(report: &Report) -> Result<String> {
    let mut text = String::new();
    writeln!(text, "== {} {}", report.label, report.window.join(" "))?;
    if !report.valid {
        writeln!(text, "NOT VALID: {}", report.problems.join("; "))?;
    }
    text += &describe_screen(&report.screen)?;
    for (name, phase) in [
        ("idle before", &report.idle_before),
        ("streaming", &report.streaming),
        ("typing while streaming", &report.typing_while_streaming),
        ("idle after", &report.idle_after),
    ] {
        writeln!(
            text,
            "{name:<24} cpu {:>6.1} % of a core, {:>6.0} Mcycles/s, drew {:>5.1} frames/s, {:.0} rows/s and {:.0} editors/s, {:.0} MB private, {:.0} MB working set, PC {:.0} % busy",
            phase.cpu.percent_of_one_core,
            phase.cpu.megacycles_per_second,
            phase.frames_drawn_per_second,
            phase.rows_laid_out_per_second,
            phase.editor_layouts_per_second,
            phase.memory.private_working_set_mb,
            phase.memory.working_set_mb,
            phase.system_load_percent,
        )?;
    }
    writeln!(
        text,
        "first frame {:.0} ms after start, {} tokens streamed, {} rows at the end",
        report.first_frame_ms, report.tokens_streamed, report.rows_at_end
    )?;
    Ok(text)
}

/// One line per event, in milliseconds since the start of the run. `took` is how late a key was
/// pressed or the capture noticed a screen update, or how long a stall lasted.
fn samples(recording: &Recording) -> Result<String> {
    let ms = |ticks: i64| ticks as f64 * 1000. / recording.frequency as f64;
    let since_start = |at: i64| ms(at - recording.started_at);
    let mut text = String::from("event,ms,took,frame,keys,tokens,updates\n");
    for (&at, &late) in recording.key_presses.iter().zip(&recording.key_delays) {
        writeln!(text, "key,{:.3},{:.3},,,,", since_start(at), ms(late))?;
    }
    for &(start, end) in &recording.stalls {
        writeln!(
            text,
            "stall,{:.3},{:.3},,,,",
            since_start(start),
            ms(end - start)
        )?;
    }
    for &at in &recording.vblanks {
        writeln!(text, "vblank,{:.3},,,,,", since_start(at))?;
    }
    for frame in &recording.frames {
        let (at, late) = (
            since_start(frame.presented_at),
            ms(frame.noticed_at - frame.presented_at),
        );
        match frame.marker {
            Some(marker) => writeln!(
                text,
                "screen,{at:.3},{late:.3},{},{},{},{}",
                marker.frame, marker.keys, marker.tokens, frame.updates
            )?,
            None => writeln!(text, "unreadable,{at:.3},{late:.3},,,,{}", frame.updates)?,
        }
    }
    Ok(text)
}

/// Adds the times at which the window painted each of its frames.
fn add_painted(path: &Path, recording: &Recording, times: &[i64]) -> Result<()> {
    let ms = |at: i64| (at - recording.started_at) as f64 * 1000. / recording.frequency as f64;
    let mut text = String::new();
    for (ix, &at) in times.iter().enumerate() {
        writeln!(text, "painted,{:.3},,{},,,", ms(at), ix + 1)?;
    }
    fs::OpenOptions::new()
        .append(true)
        .open(path)?
        .write_all(text.as_bytes())?;
    Ok(())
}
