//! Says whether something grows without end, from one number in each round of a long run.
//!
//! Numbers of real programs go up and down. Many also grow for a while: a program keeps what it may
//! need again, and at some point it has enough. So a value only counts as growing if all of this is
//! true for the time after the warm-up:
//!
//! - It's enough to matter, see [`Limit::Growth`].
//! - The trend is certain, and not just luck.
//! - A straight line fits better than a single step, because something can happen just once.
//!
//! Something that has stopped growing can still be too much, see [`Limit::Most`].
//!
//! Each value has to be about its own round only. An average of all rounds so far remembers the ones
//! before, so what's only luck would look like a trend.

use std::fmt::Write;

const HEIGHTS: &[char] = &['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Fewer values after the warm-up say nothing.
const FEWEST: usize = 8;

/// How many standard deviations the trend has to be away from luck. With pure noise, this happens
/// once in 700 times, and then it still has to be large enough.
const CERTAIN: f64 = 3.0;

#[derive(Clone, Copy, Debug)]
pub enum Limit {
    /// How much a value may grow between the warm-up and the end. The larger of the two counts.
    Growth {
        least: f64,
        /// Of the value after the warm-up.
        share: f64,
    },
    /// How large it may be at the end.
    Most(f64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Fine,
    Grows,
    TooMuch,
    /// The run was too short to say anything.
    Unknown,
}

/// How a value has changed.
#[derive(Clone, Copy, Debug)]
pub struct Course {
    /// What it was after the warm-up, and at the end. Both are medians of a third of the time.
    pub start: f64,
    pub end: f64,
    /// How much it would have grown if it were a straight line. Single values don't matter for it.
    pub growth: f64,
    /// How much it may grow, or how large it may be.
    pub limit: f64,
    pub verdict: Verdict,
}

/// Judges one value for each round, in their order.
pub fn judge(values: &[f64], limit: Limit) -> Course {
    let values = after_warm_up(values);
    let third = values.len().div_ceil(3);
    let start = median(values[..third].iter().copied());
    let end = median(values[values.len() - third..].iter().copied());
    let slope = slope(values);
    let growth = slope * values.len().saturating_sub(1) as f64;
    let (limit, wrong) = match limit {
        Limit::Growth { least, share } => {
            let limit = least.max(share * start);
            let grows = growth > limit
                && certainty(values) > CERTAIN
                && far_from_line(values, slope) < far_from_step(values);
            (limit, grows.then_some(Verdict::Grows))
        }
        Limit::Most(most) => (most, (end > most).then_some(Verdict::TooMuch)),
    };
    let verdict = match values.len() {
        ..FEWEST => Verdict::Unknown,
        _ => wrong.unwrap_or(Verdict::Fine),
    };
    Course {
        start,
        end,
        growth,
        limit,
        verdict,
    }
}

/// The first two fifths are the warm-up.
fn after_warm_up(values: &[f64]) -> &[f64] {
    &values[values.len() * 2 / 5..]
}

/// Zero if there are no values.
pub fn median(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut values: Vec<f64> = values.into_iter().collect();
    values.sort_by(f64::total_cmp);
    match (values.len(), values.len() / 2) {
        (0, _) => 0.0,
        (count, middle) if count % 2 == 1 => values[middle],
        (_, middle) => f64::midpoint(values[middle - 1], values[middle]),
    }
}

/// How much the value grows from one round to the next: the median of what each pair of rounds says
/// (Theil and Sen). A few wild values don't change it.
fn slope(values: &[f64]) -> f64 {
    let slopes = pairs(values).map(|(a, b, distance)| (b - a) / distance);
    median(slopes)
}

/// How far the values are away from a straight line with this slope, all together.
fn far_from_line(values: &[f64], slope: f64) -> f64 {
    let rest = values.iter().zip(0_u32..);
    let rest: Vec<f64> = rest.map(|(it, at)| it - slope * f64::from(at)).collect();
    far_from_median(&rest)
}

/// How far they are away from two values, one before and one after the best place for a step.
fn far_from_step(values: &[f64]) -> f64 {
    let places = (0..values.len()).map(|at| values.split_at(at));
    let far = places.map(|(before, after)| far_from_median(before) + far_from_median(after));
    far.fold(f64::INFINITY, f64::min)
}

fn far_from_median(values: &[f64]) -> f64 {
    let middle = median(values.iter().copied());
    values.iter().map(|value| (value - middle).abs()).sum()
}

/// How many standard deviations the number of pairs that go up is away from what luck would do
/// (Mann and Kendall).
fn certainty(values: &[f64]) -> f64 {
    let ups: f64 = pairs(values)
        .map(|(a, b, _)| f64::from(b > a) - f64::from(b < a))
        .sum();
    let part = |count: f64| count * (count - 1.0) * (2.0 * count + 5.0);
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let same = sorted.chunk_by(|a, b| a == b);
    let same: f64 = same.map(|group| part(group.len() as f64)).sum();
    let deviation = ((part(values.len() as f64) - same) / 18.0).sqrt();
    match deviation > 0.0 {
        true => (ups - ups.signum()) / deviation,
        false => 0.0,
    }
}

/// All pairs of values, the earlier one first, and how many rounds are between them.
fn pairs(values: &[f64]) -> impl Iterator<Item = (f64, f64, f64)> {
    values.iter().enumerate().flat_map(move |(at, a)| {
        let later = values[at + 1..].iter().zip(1_u32..);
        later.map(move |(b, distance)| (*a, *b, f64::from(distance)))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Bytes,
    Count,
    /// Of one core.
    Percent,
    Milliseconds,
}

impl Unit {
    fn write(self, value: f64) -> String {
        match self {
            Self::Bytes if value.abs() < 1e6 => format!("{:.0} KB", value / 1e3),
            Self::Bytes => format!("{:.1} MB", value / 1e6),
            Self::Count => format!("{value:.0}"),
            Self::Percent => format!("{value:.2} %"),
            Self::Milliseconds if value.abs() < 10.0 => format!("{value:.2} ms"),
            Self::Milliseconds => format!("{value:.0} ms"),
        }
    }
}

/// One line of a [`Table`].
struct Line {
    group: String,
    name: String,
    unit: Unit,
    /// Without one, it's only there for information.
    limit: Option<Limit>,
    values: Vec<f64>,
}

/// Many values, and what has become of them.
#[derive(Default)]
pub struct Table {
    lines: Vec<Line>,
}

impl Table {
    /// Adds the value of a round. The lines stay in the order in which they've come first.
    pub fn add(&mut self, group: &str, name: &str, unit: Unit, limit: Option<Limit>, value: f64) {
        let is_it = |line: &&mut Line| line.group == group && line.name == name;
        if let Some(line) = self.lines.iter_mut().find(is_it) {
            return line.values.push(value);
        }
        self.lines.push(Line {
            group: group.into(),
            name: name.into(),
            unit,
            limit,
            values: vec![value],
        });
    }

    /// Whether there are enough rounds to say what grows.
    pub fn is_long_enough(&self) -> bool {
        let rounds = self.lines.iter().map(|line| line.values.len()).max();
        after_warm_up(&vec![0.0; rounds.unwrap_or(0)]).len() >= FEWEST
    }

    /// What grows or is too much, in words.
    pub fn problems(&self) -> Vec<String> {
        let judged = self.lines.iter().filter_map(|line| {
            let course = judge(&line.values, line.limit?);
            let problem = match course.verdict {
                Verdict::Grows => format!("grows by {}", line.unit.write(course.growth)),
                Verdict::TooMuch => format!("is {}", line.unit.write(course.end)),
                Verdict::Fine | Verdict::Unknown => return None,
            };
            Some(format!("{}: {} {problem}", line.group, line.name))
        });
        judged.collect()
    }

    /// As Markdown.
    pub fn write(&self) -> String {
        let mut text = String::from(
            "| | After the warm-up | At the end | Limit | From the start to the end | |\n\
             |---|---:|---:|---:|---|---|\n",
        );
        let mut groups: Vec<&str> = Vec::new();
        for line in &self.lines {
            if !groups.contains(&line.group.as_str()) {
                groups.push(&line.group);
            }
        }
        for group in groups {
            let _ = writeln!(text, "| **{group}** | | | | | |");
            for line in self.lines.iter().filter(|line| line.group == group) {
                text.push_str(&line.write());
            }
        }
        text
    }
}

impl Line {
    fn write(&self) -> String {
        let course = judge(&self.values, self.limit.unwrap_or(Limit::Most(0.0)));
        let [start, end, limit] =
            [course.start, course.end, course.limit].map(|value| self.unit.write(value));
        let (limit, least) = match self.limit {
            None => (String::new(), 0.0),
            Some(Limit::Growth { .. }) => (format!("+{limit}"), course.limit),
            Some(Limit::Most(most)) => (limit, most / 10.0),
        };
        let verdict = match (self.limit, course.verdict) {
            (None, _) => "",
            (_, Verdict::Fine) => "✅",
            (_, Verdict::Grows) => "❌ grows",
            (_, Verdict::TooMuch) => "❌ too much",
            (_, Verdict::Unknown) => "too short",
        };
        let drawn = draw(&self.values, least);
        let name = &self.name;
        format!("| {name} | {start} | {end} | {limit} | {drawn} | {verdict} |\n")
    }
}

/// A small picture of the values. A change that doesn't matter looks like none: the picture is at
/// least as high as `least`.
fn draw(values: &[f64], least: f64) -> String {
    let lowest = values.iter().copied().fold(f64::INFINITY, f64::min);
    let highest = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let height = (highest - lowest).max(least).max(f64::MIN_POSITIVE);
    let steps = HEIGHTS.len() - 1;
    let sign = |value: &f64| HEIGHTS[((value - lowest) / height * steps as f64).round() as usize];
    values.iter().map(sign).collect()
}

#[cfg(test)]
mod tests {
    use crate::dice::Dice;

    use super::*;

    const MEMORY: Limit = Limit::Growth {
        least: 3.0,
        share: 0.05,
    };
    const ROUNDS: usize = 36;

    const PROGRAMS: usize = 200;

    /// How many programs grow, if each of them needs this much in a round. It gets random numbers
    /// from 0 to 1.
    fn count(mut value: impl FnMut(f64, &mut dyn FnMut() -> f64) -> f64) -> usize {
        let runs = (0..PROGRAMS).filter(|seed| {
            let mut dice = Dice(*seed as u64);
            let mut random = || dice.number() as f64 / u64::MAX as f64;
            let values = (0..ROUNDS).map(|round| value(round as f64, &mut random));
            let values: Vec<f64> = values.collect();
            judge(&values, MEMORY).verdict == Verdict::Grows
        });
        runs.count()
    }

    #[test]
    fn noise_is_no_growth() {
        let mut loud = 0;
        for size in [0.0, 1.0, 5.0, 20.0, 60.0] {
            loud += count(|_, random| 60.0 + size * random());
            // Now and then, there's a lot more.
            loud += count(|_, random| match random() {
                0.9.. => 60.0 + 5.0 * size,
                _ => 60.0 + size * random(),
            });
        }
        assert!(loud <= 1, "{loud} of {}", 10 * PROGRAMS);
        // What there is depends on what there was in the round before.
        let mut last = 60.0;
        let wandering = count(|round, random| {
            last = if round == 0.0 { 60.0 } else { last };
            last += (60.0 - last) * 0.4 + 2.0 * (random() - 0.5);
            last
        });
        assert!(wandering <= 1, "{wandering} of {PROGRAMS}");
    }

    #[test]
    fn whatever_grows_all_the_time_is_found() {
        // It gets this much more in the time that counts.
        for growth in [6.0, 10.0, 100.0] {
            let each = growth / 21.0;
            assert_eq!(count(|round, _| 60.0 + round * each), PROGRAMS);
            let noisy = count(|round, random| 60.0 + round * each + 2.0 * random());
            assert!(noisy >= PROGRAMS - 1, "{noisy} of {PROGRAMS} with {growth}");
        }
        // A few large steps are as bad as many small ones.
        let steps = count(|round, _| 60.0 + (round / 5.0).floor() * 3.0);
        assert_eq!(steps, PROGRAMS);
    }

    #[test]
    fn whatever_has_an_end_is_no_problem() {
        // It's too little to matter.
        assert_eq!(count(|round, _| 60.0 + round * 0.1), 0);
        // A cache fills up.
        for rounds in [1.0, 3.0, 6.0] {
            let filled = |round: f64| 40.0 * (1.0 - (-round / rounds).exp());
            let found = count(|round, random| 60.0 + filled(round) + random());
            assert_eq!(found, 0, "after {rounds} rounds");
        }
        // It happens once, at any time.
        for at in 0..ROUNDS {
            let found = count(|round, random| match round >= at as f64 {
                true => 70.0 + random(),
                false => 60.0 + random(),
            });
            assert!(found <= 1, "{found} of {PROGRAMS} after {at} rounds");
        }
        // It gets less.
        assert_eq!(count(|round, random| 60.0 - round + random()), 0);
        assert_eq!(count(|_, _| 0.0), 0);
    }

    #[test]
    fn a_short_run_says_nothing() {
        let verdict = |rounds: u32| {
            let values: Vec<f64> = (0..rounds).map(|round| f64::from(round) * 100.0).collect();
            judge(&values, MEMORY).verdict
        };
        assert!((0..12).all(|rounds| verdict(rounds) == Verdict::Unknown));
        assert_eq!(verdict(12), Verdict::Grows);
    }

    #[test]
    fn something_can_be_too_much_without_growing() {
        let verdict = |values: &[f64]| judge(values, Limit::Most(100.0)).verdict;
        let long = |value: f64| [&[500.0; 10][..], &[value; 15]].concat();
        assert_eq!(verdict(&long(100.0)), Verdict::Fine);
        assert_eq!(verdict(&long(101.0)), Verdict::TooMuch);
        assert_eq!(verdict(&[101.0; 11]), Verdict::Unknown);
    }

    #[test]
    fn a_table_shows_what_has_happened() {
        let mut table = Table::default();
        let threads = Limit::Growth {
            least: 2.0,
            share: 0.0,
        };
        for round in 0..20 {
            let round = f64::from(round);
            let memory = 60e6 + round * 1e6;
            table.add("The host", "Memory", Unit::Bytes, Some(MEMORY), memory);
            let most = Some(Limit::Most(50e6));
            table.add("Both", "Memory", Unit::Bytes, most, memory + 10e6);
            table.add("The app", "Speed", Unit::Milliseconds, None, 2.5);
            table.add("The host", "Threads", Unit::Count, Some(threads), 14.0);
        }
        assert!(table.is_long_enough() && !Table::default().is_long_enough());
        let problems = [
            "The host: Memory grows by 11.0 MB",
            "Both: Memory is 87.5 MB",
        ];
        assert_eq!(table.problems(), problems);
        assert_eq!(
            table.write(),
            "| | After the warm-up | At the end | Limit | From the start to the end | |\n\
             |---|---:|---:|---:|---|---|\n\
             | **The host** | | | | | |\n\
             | Memory | 69.5 MB | 77.5 MB | +3.5 MB | ▁▁▂▂▂▃▃▄▄▄▅▅▅▆▆▇▇▇██ | ❌ grows |\n\
             | Threads | 14 | 14 | +2 | ▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁ | ✅ |\n\
             | **Both** | | | | | |\n\
             | Memory | 79.5 MB | 87.5 MB | 50.0 MB | ▁▁▂▂▂▃▃▄▄▄▅▅▅▆▆▇▇▇██ | ❌ too much |\n\
             | **The app** | | | | | |\n\
             | Speed | 2.50 ms | 2.50 ms |  | ▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁ |  |\n"
        );
    }
}
