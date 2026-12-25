//! Turns raw timestamps into the numbers the gate asks for. No system calls in here.

use serde::Serialize;

use crate::marker::{Marker, unwrap_counter};

/// One update of the screen, as the compositor reported it. Times are in clock ticks.
#[derive(Clone, Copy, Debug)]
pub struct ScreenFrame {
    /// When the compositor presented this image.
    pub presented_at: i64,
    /// When this program learned about it.
    pub noticed_at: i64,
    /// Screen updates since the previous one that was read. Above 1, some were missed and
    /// their content is counted as if it had arrived now, so times only get worse.
    pub updates: u32,
    /// `None` when the strip was covered or missing.
    pub marker: Option<Marker>,
}

/// Everything recorded during one run.
#[derive(Clone, Debug, Default)]
pub struct Recording {
    /// Clock ticks per second.
    pub frequency: i64,
    /// When keys and stream started and stopped. Gaps are only judged in between.
    pub started_at: i64,
    pub stopped_at: i64,
    /// Typed characters already on screen before the first key press.
    pub keys_before: u64,
    /// When each key press was posted, in order.
    pub key_presses: Vec<i64>,
    /// How much later than planned each key press was posted. Large values mean that the whole PC
    /// was too busy to run even this high-priority thread.
    pub key_delays: Vec<i64>,
    pub frames: Vec<ScreenFrame>,
    /// Start of each vertical blank of the display.
    pub vblanks: Vec<i64>,
    /// Start and end of each time Windows' window system stood still for every program.
    pub stalls: Vec<(i64, i64)>,
    /// How often the capture had to be set up again.
    pub capture_restarts: u32,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Summary {
    pub count: usize,
    pub mean: f64,
    pub p50: f64,
    pub p90: f64,
    pub p95: f64,
    pub p99: f64,
    pub p999: f64,
    pub max: f64,
}

impl Summary {
    pub fn of(mut values: Vec<f64>) -> Self {
        if values.is_empty() {
            return Self::default();
        }
        values.sort_by(f64::total_cmp);
        // Nearest rank: always a value that was really measured.
        let rank = |share: f64| {
            let rank = (share * values.len() as f64).ceil() as usize;
            values[rank.clamp(1, values.len()) - 1]
        };
        Self {
            count: values.len(),
            mean: values.iter().sum::<f64>() / values.len() as f64,
            p50: rank(0.5),
            p90: rank(0.9),
            p95: rank(0.95),
            p99: rank(0.99),
            p999: rank(0.999),
            max: values[values.len() - 1],
        }
    }
}

/// A time in which the window showed nothing new.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Gap {
    pub ms: f64,
    /// Seconds from the start of the run to the end of the gap.
    pub ended_at_s: f64,
    /// How much of it Windows' window system stood still for every program.
    pub stalled_ms: f64,
    /// Whether the capture missed updates in it, so that the gap may not have existed.
    pub unsure: bool,
}

/// All times in milliseconds.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Analysis {
    pub seconds: f64,
    /// From posting a key to the compositor presenting the first image that contains it.
    pub key_to_present: Summary,
    /// The same, up to the start of the refresh that sends this image to the display.
    pub key_to_scanout: Summary,
    pub key_presses: usize,
    /// Key presses that never became visible.
    pub keys_missing: usize,
    /// Between two presented images with different frames of the window.
    pub frame_gap: Summary,
    pub gaps_over_limit: usize,
    /// Those of them in which the capture missed updates.
    pub gaps_unsure: usize,
    /// Gaps by their length in refreshes of the display: one, two, three and so on.
    pub gaps_by_refreshes: Vec<usize>,
    pub worst_gaps: Vec<Gap>,
    /// How often and how long Windows' window system stood still for every program.
    pub window_system_stalls: Summary,
    pub frames_per_second: f64,
    /// Frames the window painted that never reached the screen.
    pub frames_not_shown: u64,
    /// Screen updates in which the strip couldn't be read.
    pub unreadable: usize,
    /// Screen updates that were missed by the capture.
    pub updates_missed: u32,
    pub capture_restarts: u32,
    pub refresh_ms: f64,
    /// From the last vertical blank to the compositor's present.
    pub present_after_vblank: Summary,
    /// How late the recorder's own timer fired. Shows how starved the whole PC was.
    pub key_timer_late: Summary,
    /// From the compositor's present to the recorder noticing it. Beyond one refresh, updates may
    /// be missed.
    pub capture_late: Summary,
}

pub fn analyse(recording: &Recording, gap_limit_ms: f64) -> Analysis {
    let ms = |ticks: i64| ticks as f64 * 1000. / recording.frequency as f64;
    let running = recording.started_at..=recording.stopped_at;

    // First image for every frame of the window, and for every key press.
    let mut shown: Vec<Shown> = Vec::new();
    let mut key_seen: Vec<Option<i64>> = vec![None; recording.key_presses.len()];
    let mut keys = recording.keys_before;
    let mut next_key = 0;
    let mut unreadable = 0;
    let mut updates_missed = 0;
    let mut unsure = false;
    for frame in &recording.frames {
        updates_missed += frame.updates.saturating_sub(1);
        unsure |= frame.updates > 1;
        let Some(marker) = frame.marker else {
            unreadable += 1;
            unsure = true;
            continue;
        };
        let number = match shown.last() {
            Some(last) => unwrap_counter(last.number, marker.frame, Marker::FRAME_RANGE),
            None => marker.frame.into(),
        };
        if shown.last().is_none_or(|last| last.number != number) {
            shown.push(Shown {
                at: frame.presented_at,
                number,
                unsure,
            });
        }
        unsure = false;
        keys = unwrap_counter(keys, marker.keys, Marker::KEY_RANGE);
        let visible = ((keys - recording.keys_before) as usize).min(key_seen.len());
        while next_key < visible {
            key_seen[next_key] = Some(frame.presented_at);
            next_key += 1;
        }
    }

    let seen = || {
        recording
            .key_presses
            .iter()
            .zip(&key_seen)
            .filter_map(|(&posted, seen)| Some((posted, (*seen)?)))
    };
    let next_vblank = |at: i64| {
        let ix = recording.vblanks.partition_point(|&vblank| vblank < at);
        recording.vblanks.get(ix).copied()
    };
    let last_vblank = |at: i64| {
        let ix = recording.vblanks.partition_point(|&vblank| vblank <= at);
        recording.vblanks[..ix].last().copied()
    };

    let refresh = Summary::of(
        recording
            .vblanks
            .windows(2)
            .map(|pair| ms(pair[1] - pair[0]))
            .collect(),
    );
    let stalled = |from: i64, to: i64| {
        let overlap = |&(start, end): &(i64, i64)| (end.min(to) - start.max(from)).max(0);
        ms(recording.stalls.iter().map(overlap).sum())
    };
    let mut gaps: Vec<Gap> = shown
        .windows(2)
        .filter(|pair| running.contains(&pair[0].at) && running.contains(&pair[1].at))
        .map(|pair| Gap {
            ms: ms(pair[1].at - pair[0].at),
            ended_at_s: ms(pair[1].at - recording.started_at) / 1000.,
            stalled_ms: stalled(pair[0].at, pair[1].at),
            unsure: pair[1].unsure,
        })
        .collect();
    let frame_gap = Summary::of(gaps.iter().map(|gap| gap.ms).collect());
    let mut gaps_by_refreshes = Vec::new();
    for gap in &gaps {
        let refreshes = ((gap.ms / refresh.p50).round() as usize).max(1);
        if gaps_by_refreshes.len() < refreshes {
            gaps_by_refreshes.resize(refreshes, 0);
        }
        gaps_by_refreshes[refreshes - 1] += 1;
    }
    let over_limit = || gaps.iter().filter(|gap| gap.ms > gap_limit_ms);
    let gaps_over_limit = over_limit().count();
    let gaps_unsure = over_limit().filter(|gap| gap.unsure).count();
    gaps.sort_by(|a, b| b.ms.total_cmp(&a.ms));
    gaps.truncate(20);

    let seconds = ms(recording.stopped_at - recording.started_at) / 1000.;
    let shown_while_running = shown
        .iter()
        .filter(|shown| running.contains(&shown.at))
        .collect::<Vec<_>>();
    let frames_not_shown = match shown_while_running.as_slice() {
        [first, .., last] => {
            (last.number - first.number + 1).saturating_sub(shown_while_running.len() as u64)
        }
        _ => 0,
    };
    Analysis {
        seconds,
        key_to_present: Summary::of(seen().map(|(posted, seen)| ms(seen - posted)).collect()),
        key_to_scanout: Summary::of(
            seen()
                .filter_map(|(posted, seen)| Some(ms(next_vblank(seen)? - posted)))
                .collect(),
        ),
        key_presses: recording.key_presses.len(),
        keys_missing: key_seen.iter().filter(|seen| seen.is_none()).count(),
        frame_gap,
        gaps_over_limit,
        gaps_unsure,
        gaps_by_refreshes,
        worst_gaps: gaps,
        window_system_stalls: Summary::of(
            recording
                .stalls
                .iter()
                .map(|(start, end)| ms(end - start))
                .collect(),
        ),
        frames_per_second: shown_while_running.len() as f64 / seconds.max(f64::EPSILON),
        frames_not_shown,
        unreadable,
        updates_missed,
        capture_restarts: recording.capture_restarts,
        refresh_ms: refresh.p50,
        present_after_vblank: Summary::of(
            shown_while_running
                .iter()
                .filter_map(|shown| Some(ms(shown.at - last_vblank(shown.at)?)))
                .collect(),
        ),
        key_timer_late: Summary::of(recording.key_delays.iter().map(|&late| ms(late)).collect()),
        capture_late: Summary::of(
            recording
                .frames
                .iter()
                .map(|frame| ms(frame.noticed_at - frame.presented_at))
                .collect(),
        ),
    }
}

/// The first image that shows a frame of the window.
struct Shown {
    at: i64,
    number: u64,
    /// Whether updates since the previous readable image were missed.
    unsure: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(presented_at: i64, frame: u32, keys: u32) -> ScreenFrame {
        ScreenFrame {
            presented_at,
            noticed_at: presented_at + 2,
            updates: 1,
            marker: Some(Marker {
                frame,
                keys,
                tokens: 0,
            }),
        }
    }

    /// One tick is one millisecond.
    fn recording(key_presses: Vec<i64>, frames: Vec<ScreenFrame>) -> Recording {
        Recording {
            frequency: 1000,
            started_at: 0,
            stopped_at: 1000,
            key_presses,
            frames,
            vblanks: (0..70).map(|ix| ix * 16).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_key_counts_from_the_first_image_that_contains_it() {
        let analysis = analyse(
            &recording(
                vec![5, 38, 71],
                // The second image repeats the first frame because another window changed.
                vec![
                    frame(20, 1, 1),
                    frame(36, 1, 1),
                    frame(100, 4, 3),
                    frame(116, 5, 3),
                ],
            ),
            50.,
        );
        assert_eq!(analysis.key_to_present.count, 3);
        assert_eq!(analysis.key_to_present.max, 62.);
        assert_eq!(analysis.key_to_present.p50, 29.);
        assert_eq!(analysis.key_to_scanout.max, 74.);
        assert_eq!(analysis.keys_missing, 0);
        assert_eq!(analysis.frame_gap.max, 80.);
        assert_eq!(analysis.gaps_over_limit, 1);
        assert_eq!(analysis.gaps_by_refreshes, [1, 0, 0, 0, 1]);
        assert_eq!(analysis.frames_not_shown, 2);
    }

    #[test]
    fn keys_that_never_appear_are_reported_and_not_averaged_away() {
        let mut covered = frame(60, 3, 2);
        covered.marker = None;
        covered.updates = 3;
        let analysis = analyse(
            &recording(vec![10, 40, 70], vec![frame(20, 1, 1), covered]),
            50.,
        );
        assert_eq!(analysis.keys_missing, 2);
        assert_eq!(analysis.key_to_present.count, 1);
        assert_eq!(analysis.unreadable, 1);
        assert_eq!(analysis.updates_missed, 2);
    }

    #[test]
    fn gaps_tell_about_missed_updates_and_stalls() {
        let mut after_missed = frame(200, 3, 0);
        after_missed.updates = 4;
        // The strip didn't change, so nothing new can have been in the missed updates.
        let mut unchanged = frame(260, 3, 0);
        unchanged.updates = 3;
        let mut recording = recording(
            vec![],
            vec![
                frame(20, 1, 0),
                frame(100, 2, 0),
                after_missed,
                unchanged,
                frame(276, 4, 0),
            ],
        );
        recording.stalls = vec![(10, 25), (60, 80), (190, 205)];
        let analysis = analyse(&recording, 50.);
        assert_eq!(analysis.gaps_over_limit, 3);
        assert_eq!(analysis.gaps_unsure, 1);
        let gaps = analysis.worst_gaps.iter();
        let gaps = gaps.map(|gap| (gap.ms, gap.stalled_ms, gap.unsure));
        assert_eq!(
            gaps.collect::<Vec<_>>(),
            [(100., 10., true), (80., 25., false), (76., 5., false)]
        );
        assert_eq!(analysis.updates_missed, 5);
        assert_eq!(analysis.capture_late.max, 2.);
    }

    #[test]
    fn gaps_outside_the_run_are_ignored() {
        let mut recording = recording(vec![], vec![frame(10, 1, 0), frame(400, 2, 0)]);
        recording.frames.push(frame(420, 3, 0));
        recording.frames.push(frame(900, 4, 0));
        recording.started_at = 390;
        recording.stopped_at = 500;
        let analysis = analyse(&recording, 50.);
        assert_eq!(analysis.frame_gap.count, 1);
        assert_eq!(analysis.gaps_over_limit, 0);
    }

    #[test]
    fn percentiles_are_measured_values() {
        let summary = Summary::of((1..=200).map(f64::from).collect());
        assert_eq!((summary.p50, summary.p99, summary.max), (100., 198., 200.));
    }
}
