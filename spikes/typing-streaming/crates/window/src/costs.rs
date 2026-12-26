//! What a frame costs inside the process, as GPUI's own profiler sees it. Only for finding out
//! where time goes: the numbers for the gate come from the screen.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    fmt::Write as _,
    rc::Rc,
    sync::Mutex,
    time::{Duration, Instant},
};

use gpui_kit::{
    App,
    profiler::journal::{
        ForegroundEvent, ForegroundJournalCollector, ForegroundJournalEntry, IntervalBoundary,
    },
};
use spike_measure::{Summary, clock};

use crate::sampler::{Names, StackSampler};

/// Functions worth showing in the call tree of a draw.
const LAYERS: &[&str] = &[
    "window::Window::draw",
    "gpui_component::",
    "gpui_base::",
    "spike_window::",
    "elements::list::",
    "elements::text::",
    "text_system::",
    "handle_char_msg",
    "replace_text_in_range",
    "flush_effects",
    "measure",
    "ropey::",
    "line_wrapper",
    "DirectWrite",
    "reuse_p",
    "replay",
    "Scene::",
    "paint_glyph",
    "shape_line",
    "shape_text",
    "record_entities",
    "hit_test",
    "a11y",
];

/// Apart from draws, only work of the UI thread that takes longer is listed one by one.
const LONG: Duration = Duration::from_millis(5);

/// While text streams in, something is drawn more often than this.
const HOLE: Duration = Duration::from_millis(26);

/// Delays that other threads noticed.
static NOTES: Mutex<Vec<(&str, Instant, Duration)>> = Mutex::new(Vec::new());

/// Remembers that `what` took from `start` until now, if that was long.
pub(crate) fn note(what: &'static str, start: Instant) {
    let duration = start.elapsed();
    if duration >= LONG {
        NOTES.lock().unwrap().push((what, start, duration));
    }
}

pub struct FrameCosts {
    seen: Rc<RefCell<Seen>>,
    stacks: Option<StackSampler>,
}

struct Seen {
    journal: ForegroundJournalCollector,
    /// Durations in milliseconds.
    parts: BTreeMap<String, Vec<f64>>,
    single: String,
    draws: Vec<(Instant, Instant)>,
}

impl FrameCosts {
    pub fn start(cx: &App) -> Self {
        let seen = Rc::new(RefCell::new(Seen {
            journal: cx.foreground_journal().collector(),
            parts: BTreeMap::new(),
            single: String::new(),
            draws: Vec::new(),
        }));
        cx.spawn({
            let seen = seen.clone();
            // The journal holds only the last few seconds.
            async move |cx| loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                seen.borrow_mut().collect();
            }
        })
        .detach();
        Self { seen, stacks: None }
    }

    /// Also samples the call stack from now on. That slows the UI thread down.
    pub fn sample_stacks(&mut self) {
        self.stacks = Some(StackSampler::start());
    }

    /// Describes all foreground work since the last call: one line per kind, and one with the
    /// start in clock ticks and the milliseconds for everything that's listed one by one.
    pub fn describe(&mut self) -> String {
        let mut seen = self.seen.borrow_mut();
        seen.collect();
        for (what, start, duration) in std::mem::take(&mut *NOTES.lock().unwrap()) {
            seen.list(what, start, duration);
        }
        let draws = std::mem::take(&mut seen.draws);
        if let Some(stacks) = &self.stacks {
            let mut names = Names::new();
            for pair in draws.windows(2) {
                let (from, to) = (pair[0].1, pair[1].0);
                if to - from > HOLE {
                    let doing = stacks.describe_time(from, to, &mut names);
                    seen.list(&format!("nothing drawn: {doing}"), from, to - from);
                }
            }
        }
        let mut text = std::mem::take(&mut seen.single);
        for (name, times) in std::mem::take(&mut seen.parts) {
            let total: f64 = times.iter().sum();
            let times = Summary::of(times);
            writeln!(
                text,
                "{name:<44} mean {:>6.2}  p50 {:>6.2}  p95 {:>6.2}  p99 {:>6.2}  max {:>6.2} ms  n {:>5}  total {total:>6.0} ms",
                times.mean, times.p50, times.p95, times.p99, times.max, times.count
            )
            .unwrap();
        }
        if let Some(stacks) = &self.stacks {
            text += &stacks.describe(&["window::Window::draw", "handle_char_msg"], LAYERS);
        }
        text
    }
}

impl Seen {
    fn collect(&mut self) {
        for entry in self.journal.collect_unseen().entries {
            match entry {
                ForegroundJournalEntry::Event(event) => self.add_event(&event),
                ForegroundJournalEntry::Boundary(IntervalBoundary::Presented(frame)) => {
                    let present = frame.presentation;
                    self.add("5 submit to the GPU".into(), present.present_duration());
                    self.list("present", present.present_start, present.present_duration());
                }
                _ => {}
            }
        }
    }

    fn add_event(&mut self, event: &ForegroundEvent) {
        let name = match event {
            ForegroundEvent::Draw(draw) => {
                self.draws.push((draw.draw_start, draw.draw_end));
                self.add("2 draw: request layout".into(), draw.phases.request_layout);
                self.add("3 draw: prepaint".into(), draw.phases.prepaint);
                self.add("4 draw: paint".into(), draw.phases.paint);
                "1 draw".into()
            }
            ForegroundEvent::Input(_) => "6 input event".into(),
            ForegroundEvent::TaskPoll(task) => {
                let file = task.location.file().replace('\\', "/");
                let file = file.rsplit("/src/").next().unwrap_or(&file);
                format!("7 task from {file}:{}", task.location.line())
            }
            ForegroundEvent::View(view) => {
                let name = view.name.rsplit("::").next().unwrap_or(view.name);
                let name = format!("8 {name} {}", view.phase.as_str());
                self.add(name, view.self_duration);
                return;
            }
            _ => return,
        };
        if matches!(event, ForegroundEvent::Draw(_)) || event.duration() >= LONG {
            self.list(&name[2..], event.start_time(), event.duration());
        }
        self.add(name, event.duration());
    }

    fn add(&mut self, name: String, duration: Duration) {
        let ms = duration.as_secs_f64() * 1000.;
        self.parts.entry(name).or_default().push(ms);
    }

    fn list(&mut self, name: &str, start: Instant, duration: Duration) {
        let start = clock::now() - clock::ticks(Instant::now().duration_since(start));
        let ms = duration.as_secs_f64() * 1000.;
        writeln!(self.single, "single {start} {ms:.2} {name}").unwrap();
    }
}
