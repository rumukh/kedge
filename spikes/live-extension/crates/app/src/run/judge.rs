//! What a recording says: whether the budget held, and whether the swaps had anything to do with
//! the times it didn't. No system calls in here.

use std::fmt::Write as _;

use serde::Serialize;
use spike_measure::marker::{Marker, unwrap_counter};
use spike_measure::{Analysis, Recording, Summary, analyse};

use crate::window::Shown;

const KEY_LIMIT_MS: f64 = 33.;
const GAP_LIMIT_MS: f64 = 50.;

/// Turns the clock ticks of a recording into system time, which all processes share.
#[derive(Clone, Copy)]
pub struct SystemTime {
    /// Microseconds of system time at tick zero.
    pub offset: f64,
    pub ticks_per_second: i64,
}

impl SystemTime {
    fn micros(self, ticks: i64) -> f64 {
        ticks as f64 * 1e6 / self.ticks_per_second as f64 + self.offset
    }
}

/// A version that reached the screen, and when, in microseconds of system time.
#[derive(Clone, Copy)]
pub struct Swap {
    shown: Shown,
    visible: f64,
}

impl Swap {
    /// Whether the window had this version to draw at some point in between.
    fn touches(&self, from: f64, to: f64) -> bool {
        from < self.visible && to > self.shown.received as f64
    }
}

/// Finds the first image with each version. If its frame was never presented, a later one counts.
pub fn swaps(shown: &[Shown], recording: &Recording, time: SystemTime) -> Vec<Swap> {
    let find = |&shown: &Shown| {
        let contains = |marker: Marker| marker.frame >= shown.frame;
        let mut frames = recording.frames.iter();
        let frame = frames.find(|frame| frame.marker.is_some_and(contains))?;
        let visible = time.micros(frame.presented_at);
        Some(Swap { shown, visible })
    };
    shown.iter().filter_map(find).collect()
}

/// Three refreshes of the display or more without a new frame.
#[derive(Debug, PartialEq, Serialize)]
pub struct LongGap {
    ms: f64,
    ended_at_s: f64,
    /// How much of it Windows' window system stood still for every program.
    stalled_ms: f64,
    /// Whether the recording missed updates in it, so that the gap may not have existed.
    unsure: bool,
    /// Whether the window had a new version to draw during it.
    during_swap: bool,
}

/// All times in milliseconds.
#[derive(Serialize)]
pub struct Judged {
    pub screen: Analysis,
    gaps_of_three_refreshes: usize,
    gaps_of_four_or_more: usize,
    /// The longest first, at most 20.
    long_gaps: Vec<LongGap>,
    /// Key to screen, for keys that waited while a new version was drawn, and for all others.
    keys_during_swaps: Summary,
    other_keys: Summary,
    /// The same for the time between two frames.
    gaps_during_swaps: Summary,
    other_gaps: Summary,
}

pub fn judge(recording: &Recording, swaps: &[Swap], time: SystemTime) -> Judged {
    let screen = analyse(recording, GAP_LIMIT_MS);
    let during_swap = |from: f64, to: f64| swaps.iter().any(|swap| swap.touches(from, to));
    let split = |times: Vec<(f64, f64)>| {
        let (during, others): (Vec<_>, Vec<_>) = times
            .into_iter()
            .partition(|&(from, to)| during_swap(from, to));
        let summary = |times: Vec<(f64, f64)>| {
            Summary::of(times.iter().map(|(from, to)| (to - from) / 1000.).collect())
        };
        (summary(during), summary(others))
    };
    let (keys_during_swaps, other_keys) = split(keys(recording, time));
    let (gaps_during_swaps, other_gaps) = split(gaps(recording, time));

    let started = time.micros(recording.started_at);
    let long_gaps = screen
        .worst_gaps
        .iter()
        .filter(|gap| gap.ms > 2.5 * screen.refresh_ms)
        .map(|gap| {
            let ended = started + gap.ended_at_s * 1e6;
            LongGap {
                ms: gap.ms,
                ended_at_s: gap.ended_at_s,
                stalled_ms: gap.stalled_ms,
                unsure: gap.unsure,
                during_swap: during_swap(ended - gap.ms * 1e3, ended),
            }
        })
        .collect();
    Judged {
        gaps_of_three_refreshes: screen.gaps_by_refreshes.get(2).copied().unwrap_or_default(),
        gaps_of_four_or_more: screen.gaps_by_refreshes.iter().skip(3).sum(),
        long_gaps,
        keys_during_swaps,
        other_keys,
        gaps_during_swaps,
        other_gaps,
        screen,
    }
}

/// When each key was pressed and when it was first on the screen.
fn keys(recording: &Recording, time: SystemTime) -> Vec<(f64, f64)> {
    let mut keys = Vec::new();
    let mut count = recording.keys_before;
    let mut waiting = recording.key_presses.iter();
    for frame in &recording.frames {
        let Some(marker) = frame.marker else { continue };
        let before = count;
        count = unwrap_counter(count, marker.keys, Marker::KEY_RANGE);
        let new = waiting.by_ref().take((count - before) as usize);
        keys.extend(new.map(|&key| (time.micros(key), time.micros(frame.presented_at))));
    }
    keys
}

/// From each new frame of the window on the screen to the next one.
fn gaps(recording: &Recording, time: SystemTime) -> Vec<(f64, f64)> {
    let mut shown: Vec<(u32, i64)> = Vec::new();
    for frame in &recording.frames {
        if let Some(marker) = frame.marker
            && shown.last().is_none_or(|&(last, _)| last != marker.frame)
        {
            shown.push((marker.frame, frame.presented_at));
        }
    }
    let running = recording.started_at..=recording.stopped_at;
    shown
        .windows(2)
        .map(|pair| (pair[0].1, pair[1].1))
        .filter(|(from, to)| running.contains(from) && running.contains(to))
        .map(|(from, to)| (time.micros(from), time.micros(to)))
        .collect()
}

/// How long each step took, for every version that went live.
pub fn steps(swaps: &[Swap]) -> Vec<(&'static str, Summary)> {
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
    for Swap { shown, visible } in swaps {
        let line = &shown.timeline;
        let ms = |from: f64, to: f64| (to - from) / 1000.;
        let [saved, noticed, built, tested, described, received, painted] = [
            line.saved,
            line.noticed,
            line.built,
            line.tested,
            line.described,
            shown.received,
            shown.painted,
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
    let summary = |(name, values)| (name, Summary::of(values));
    steps.into_iter().map(summary).collect()
}

/// Everything that was measured, as a table. All times are microseconds since the start of the run.
pub fn samples(recording: &Recording, shown: &[Shown], time: SystemTime) -> String {
    let start = time.micros(recording.started_at);
    let at = |ticks: i64| time.micros(ticks) - start;
    let mut text = String::from("kind,from,to,frame,keys,updates\n");
    let mut add = |line: std::fmt::Arguments<'_>| writeln!(text, "{line}").expect("just text");
    for frame in &recording.frames {
        let (presented, noticed) = (at(frame.presented_at), at(frame.noticed_at));
        let updates = frame.updates;
        match frame.marker {
            Some(Marker { frame, keys, .. }) => add(format_args!(
                "image,{presented:.0},{noticed:.0},{frame},{keys},{updates}"
            )),
            None => add(format_args!(
                "image,{presented:.0},{noticed:.0},,,{updates}"
            )),
        }
    }
    for &key in &recording.key_presses {
        add(format_args!("key,{:.0},,,,", at(key)));
    }
    for &(from, to) in &recording.stalls {
        add(format_args!("stall,{:.0},{:.0},,,", at(from), at(to)));
    }
    for version in shown {
        let (received, painted) = (
            version.received as f64 - start,
            version.painted as f64 - start,
        );
        let frame = version.frame;
        add(format_args!("swap,{received:.0},{painted:.0},{frame},,"));
    }
    text
}

impl Judged {
    pub fn describe(&self) -> String {
        let screen = &self.screen;
        let verdict = |passed: bool| if passed { "pass" } else { "FAIL" };
        let mut text = String::new();
        let mut add = |line: std::fmt::Arguments<'_>| writeln!(text, "{line}").expect("just text");
        add(format_args!(
            "{:.0} s, {:.1} frames/s on screen, {} painted but not shown, {} updates missed, {} unreadable, {} restarts",
            screen.seconds,
            screen.frames_per_second,
            screen.frames_not_shown,
            screen.updates_missed,
            screen.unreadable,
            screen.capture_restarts,
        ));
        add(format_args!(
            "{}",
            line("key to screen", &screen.key_to_present)
        ));
        add(format_args!(
            "{}",
            line("gap between frames", &screen.frame_gap)
        ));
        if self.gaps_during_swaps.count > 0 {
            for (name, summary) in [
                ("key to screen in a swap", &self.keys_during_swaps),
                ("all other keys", &self.other_keys),
                ("gap in a swap", &self.gaps_during_swaps),
                ("all other gaps", &self.other_gaps),
            ] {
                add(format_args!("{}", line(name, summary)));
            }
        }
        add(format_args!(
            "{}",
            line("recording late", &screen.capture_late)
        ));
        add(format_args!(
            "{}",
            line("window system stalls", &screen.window_system_stalls)
        ));
        add(format_args!(
            "key to screen p99 within {KEY_LIMIT_MS} ms: {} ({} keys, {} never seen)",
            verdict(screen.key_to_present.p99 <= KEY_LIMIT_MS && screen.keys_missing == 0),
            screen.key_presses,
            screen.keys_missing,
        ));
        add(format_args!(
            "no gap over {GAP_LIMIT_MS} ms: {} ({} over, {} of them unsure). {} gaps of three refreshes, {} of four or more",
            if screen.gaps_over_limit > 0 && screen.gaps_over_limit == screen.gaps_unsure {
                "UNDECIDED"
            } else {
                verdict(screen.gaps_over_limit == 0)
            },
            screen.gaps_over_limit,
            screen.gaps_unsure,
            self.gaps_of_three_refreshes,
            self.gaps_of_four_or_more,
        ));
        for gap in &self.long_gaps {
            add(format_args!(
                "    {:.1} ms at {:.1} s, {}, window system still for {:.1} ms{}",
                gap.ms,
                gap.ended_at_s,
                if gap.during_swap {
                    "during a swap"
                } else {
                    "not during a swap"
                },
                gap.stalled_ms,
                if gap.unsure { ", updates missed" } else { "" },
            ));
        }
        text
    }
}

/// One line of a report, in milliseconds.
pub fn line(name: &str, summary: &Summary) -> String {
    format!(
        "{name:<26} p50 {:>7.2}  p95 {:>7.2}  p99 {:>7.2}  max {:>7.2}  n {}",
        summary.p50, summary.p95, summary.p99, summary.max, summary.count
    )
}

#[cfg(test)]
mod tests {
    use spike_host::Timeline;
    use spike_measure::ScreenFrame;

    use super::*;

    /// One tick is a millisecond, and the run starts when the clock shows two seconds.
    const TIME: SystemTime = SystemTime {
        offset: 2e6,
        ticks_per_second: 1000,
    };

    /// 60 images at a refresh of 16 ms. Three refreshes pass without one before 160 ms, and five
    /// before 480 ms.
    fn recording() -> Recording {
        let images = (0..60).filter(|n| ![8, 9, 26, 27, 28, 29].contains(n));
        let frames = images.map(|n: u32| ScreenFrame {
            presented_at: i64::from(n) * 16,
            noticed_at: i64::from(n) * 16 + 1,
            updates: 1,
            marker: Some(Marker {
                frame: 100 + n,
                // The keys were pressed at 140 and 470 ms.
                keys: 7 + u32::from(n >= 10) + u32::from(n >= 30),
                tokens: 0,
            }),
        });
        Recording {
            frequency: 1000,
            started_at: 0,
            stopped_at: 1000,
            keys_before: 7,
            key_presses: vec![140, 470],
            frames: frames.collect(),
            vblanks: (0..60).map(|n| n * 16).collect(),
            ..Default::default()
        }
    }

    /// Reached the window at 420 ms, and was painted in the frame that was presented at 480 ms.
    fn version() -> Shown {
        Shown {
            version: 2,
            timeline: Timeline {
                saved: 2_300_000,
                ..Timeline::default()
            },
            received: 2_420_000,
            painted: 2_470_000,
            frame: 128,
        }
    }

    #[test]
    fn tells_apart_what_a_swap_can_have_caused() {
        let recording = recording();
        let swaps = swaps(&[version()], &recording, TIME);
        assert_eq!(swaps[0].visible, 2_480_000.);
        let judged = judge(&recording, &swaps, TIME);

        assert_eq!(judged.gaps_of_three_refreshes, 1);
        assert_eq!(judged.gaps_of_four_or_more, 1);
        let gap = |ms, ended_at_s, during_swap| LongGap {
            ms,
            ended_at_s,
            stalled_ms: 0.,
            unsure: false,
            during_swap,
        };
        assert_eq!(
            judged.long_gaps,
            [gap(80., 0.48, true), gap(48., 0.16, false)]
        );
        assert_eq!(judged.gaps_during_swaps.max, 80.);
        assert_eq!(judged.other_gaps.max, 48.);
        assert_eq!(judged.keys_during_swaps.max, 10.);
        assert_eq!(judged.other_keys.max, 20.);
        assert_eq!(judged.screen.key_to_present.count, 2);
    }

    #[test]
    fn steps_end_when_the_version_is_on_the_screen() {
        let steps = steps(&swaps(&[version()], &recording(), TIME));
        let (name, all) = steps.last().unwrap();
        assert_eq!((*name, all.count, all.max), ("saved to on screen", 1, 180.));
    }

    #[test]
    fn samples_keep_everything() {
        let text = samples(&recording(), &[version()], TIME);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1 + 54 + 2 + 1);
        assert_eq!(lines[1], "image,0,1000,100,7,1");
        assert!(lines.contains(&"key,470000,,,,"));
        assert_eq!(lines[57], "swap,420000,470000,128,,");
    }
}
