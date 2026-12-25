//! What a frame costs inside the process, as GPUI's own profiler sees it. Only for finding out
//! where time goes: the numbers for the gate come from the screen.

use std::{collections::BTreeMap, time::Duration};

use gpui_kit::{
    App,
    profiler::journal::{ForegroundEvent, ForegroundJournalCollector, ForegroundJournalEntry},
};
use spike_measure::Summary;

use crate::sampler::StackSampler;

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

pub struct FrameCosts {
    journal: ForegroundJournalCollector,
    stacks: StackSampler,
}

impl FrameCosts {
    pub fn start(cx: &App) -> Self {
        Self {
            journal: cx.foreground_journal().collector(),
            stacks: StackSampler::start(),
        }
    }

    /// Describes all foreground work since the last call, one line per kind.
    pub fn describe(&mut self) -> String {
        let mut parts: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        let mut add = |name: String, duration: Duration| {
            parts
                .entry(name)
                .or_default()
                .push(duration.as_secs_f64() * 1000.);
        };
        for entry in self.journal.collect_unseen().entries {
            let ForegroundJournalEntry::Event(event) = entry else {
                continue;
            };
            match event {
                ForegroundEvent::Draw(draw) => {
                    add("1 draw".into(), draw.draw_duration());
                    add("2 draw: request layout".into(), draw.phases.request_layout);
                    add("3 draw: prepaint".into(), draw.phases.prepaint);
                    add("4 draw: paint".into(), draw.phases.paint);
                }
                ForegroundEvent::Present(present) => {
                    add("5 submit to the GPU".into(), present.present_duration());
                }
                ForegroundEvent::Input(_) => add("6 input event".into(), event.duration()),
                ForegroundEvent::TaskPoll(task) => {
                    let file = task.location.file().replace('\\', "/");
                    let file = file.rsplit("/src/").next().unwrap_or(&file);
                    add(
                        format!("7 task from {file}:{}", task.location.line()),
                        event.duration(),
                    );
                }
                ForegroundEvent::View(view) => {
                    let name = view.name.rsplit("::").next().unwrap_or(view.name);
                    add(
                        format!("8 {name} {}", view.phase.as_str()),
                        view.self_duration,
                    );
                }
                _ => {}
            }
        }
        let stacks = self
            .stacks
            .describe(&["window::Window::draw", "handle_char_msg"], LAYERS);
        parts
            .into_iter()
            .map(|(name, times)| {
                let total: f64 = times.iter().sum();
                let times = Summary::of(times);
                format!(
                    "{name:<44} mean {:>6.2}  p50 {:>6.2}  p95 {:>6.2}  max {:>6.2} ms  n {:>5}  total {total:>6.0} ms\n",
                    times.mean, times.p50, times.p95, times.max, times.count
                )
            })
            .chain([stacks])
            .collect()
    }
}
