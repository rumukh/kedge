//! What becomes of a command that reaches its limit.
//!
//! The limit is there so that nobody waits for ever for something that hangs. But most of those that reach it just
//! need longer, and whoever stops them throws away everything that they've done. So whatever is still at work goes
//! on in the background, and its agent hears how it's going. Only what does nothing any more is stopped.
//!
//! If in doubt, it counts as being at work. Should that be wrong, somebody notices soon that it does nothing. The
//! other way round, its work would be lost.

use std::{
    collections::VecDeque,
    fmt::Write,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use sepulkit_core::{id::ExecutionId, message::Part};

use super::{Look, MOST, Ongoing, Phase, Watched, servers::Used};
use crate::{
    process::{Effort, LONGEST_STEP},
    shell::{in_short, in_words, output, with_line_end},
};

/// A limit below this is always kept. Whoever gives a command only some seconds wants to see how it begins, and
/// doesn't want to have it around after that. But a whole minute is for something that should be over by then.
pub const SHORT_LIMIT: Duration = Duration::from_secs(60);

/// In milliseconds. Tests have no time for the real one.
static SHORT: AtomicU64 = AtomicU64::new(if cfg!(test) {
    1_000
} else {
    SHORT_LIMIT.as_millis() as u64
});

/// For tests of the whole program: from now on, [`SHORT_LIMIT`] is this, and everything that depends on it gets
/// shorter, too.
pub fn keep_limits_up_to(time: Duration) {
    SHORT.store(time.as_millis() as u64, Ordering::Relaxed);
}

/// A command is at work if it has done something in the last quarter of its time. That's at least as long as
/// [`SHORT_LIMIT`], because even a build has its pauses, and at most so many times as long.
const MOST_SHORT: u32 = 5;

/// That's how long it is for this limit. What a command does at its start never counts, or whatever hangs would look
/// busy at a limit of a minute.
fn time_that_counts(limit: Duration, short: Duration) -> Duration {
    let time = (limit / 4).clamp(short, short * MOST_SHORT);
    time.min(3 * limit / 4)
}

/// What counts as doing something: so much of the time of a processor core, or so many bytes in a second, read or
/// written. Of 292 programs of developers that were just there on a busy computer, 5 used more time than that in a
/// minute, and 2 others moved more data. A download needs less time than many a server that waits.
const SHARE: f64 = 0.01;
const SPEED: f64 = 50_000.0;

/// But never less than this, or a single tick of the clock would count after a short time.
const LEAST: Effort = Effort {
    time: Duration::from_millis(100),
    bytes: 100_000,
};

/// If nobody has measured anything for this long, the computer was asleep, or hopelessly busy.
const LONGEST_BREAK: Duration = Duration::from_secs(5 * LONGEST_STEP.as_secs() / 2);

/// `sepulkit` doesn't take less for an ID either.
const SHORTEST_NAME: usize = 4;

/// What a command has done by now, as far as somebody has measured that.
pub struct Work {
    /// See [`Look::used`].
    pub used: Option<Duration>,
    /// See [`Look::moved`].
    pub moved: Option<u64>,
    /// How much it had done when somebody has measured it last. `None` if that's still to come, and it has already
    /// been running for a while.
    own: Option<Effort>,
    /// The same for all servers of build tools, whoever they work for.
    servers: Option<Used>,
    /// How much processor time they've used while they may have worked for this command.
    helped: Duration,
    /// Those that it could ask when somebody has measured it last. `None` if nobody has done that.
    asks: Option<Vec<&'static str>>,
    /// What came to all that each time. Only the latest of them.
    steps: VecDeque<Step>,
    /// Since when somebody measures it, without a long break.
    since: Instant,
    /// The end of the last step in which it has done something.
    busy: Option<Instant>,
}

struct Step {
    end: Instant,
    took: Duration,
    own: Effort,
    /// See [`Work::helped`].
    helped: Duration,
}

/// What a command has done in the last minutes.
#[derive(Clone, Debug, PartialEq)]
pub struct Lately {
    /// How long ago its last output came. `None` if there hasn't been any.
    printed: Option<Duration>,
    /// `None` if nobody can say that.
    done: Option<Done>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Done {
    own: Effort,
    helped: Duration,
    within: Duration,
}

/// Whether a command is still at work.
#[derive(Debug, PartialEq)]
enum State {
    AtWork,
    /// It hasn't done anything for this long, as far as anybody knows.
    Rests(Duration),
    /// Nobody has watched it for long enough to say that. This is what's missing.
    Unclear(Duration),
}

/// What has become of a command at its limit.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// The limit was below [`SHORT_LIMIT`].
    IsKept,
    /// It hadn't done anything for this long. If nobody knows what it computes, only its output counts.
    DoesNothing {
        since: Duration,
        is_measured: bool,
    },
    /// It was at work, but there's no room in the background.
    HasNoRoom,
    GoesOn(Lately),
}

impl Work {
    /// Of a command that starts now.
    pub fn new(now: Instant) -> Self {
        Self {
            own: Some(Effort::default()),
            ..Self::taken_over(None, now)
        }
    }

    /// Of one that another host has looked after until now.
    pub fn taken_over(used: Option<Duration>, now: Instant) -> Self {
        Self {
            used,
            moved: None,
            own: None,
            servers: None,
            helped: Duration::ZERO,
            asks: None,
            steps: VecDeque::new(),
            since: now,
            busy: None,
        }
    }

    /// Somebody has measured what it has done so far, and all the servers of build tools. It can only ask those with
    /// these names.
    pub fn is_now(&mut self, own: Effort, servers: Used, asks: &[&'static str], now: Instant) {
        let took = now - self.steps.back().map_or(self.since, |step| step.end);
        let before = self.own.replace(own).unwrap_or(own);
        self.asks = Some(asks.to_vec());
        let servers_before = self.servers.replace(servers.clone());
        let helped: Duration = servers_before.map_or(Duration::ZERO, |before| {
            let may_help = servers.iter().filter(|(names, _)| self.may_ask(names));
            let more = may_help.map(|(names, used)| {
                let before = before.get(names).copied().unwrap_or_default();
                used.saturating_sub(before)
            });
            more.sum()
        });
        self.helped += helped;
        (self.used, self.moved) = (Some(own.time + self.helped), Some(own.bytes));
        if took > LONGEST_BREAK {
            // Nobody knows what it would have done in the meantime.
            self.steps.clear();
            (self.since, self.busy) = (now, None);
            return;
        }
        let step = Step {
            end: now,
            took,
            own: Effort {
                time: own.time.saturating_sub(before.time),
                bytes: own.bytes.saturating_sub(before.bytes),
            },
            helped,
        };
        if step.is_work() {
            self.busy = Some(now);
        }
        self.steps.push_back(step);
        let is_old = |step: &Step| now - step.end > SHORT_LIMIT * MOST_SHORT;
        while self.steps.front().is_some_and(is_old) {
            self.steps.pop_front();
        }
    }

    /// Whether one of these servers may be at work for it.
    pub fn may_ask(&self, servers: &[&str]) -> bool {
        let asks = self.asks.as_ref();
        asks.is_none_or(|asks| servers.iter().any(|it| asks.contains(it)))
    }

    /// It's at work if it has done something within this time. The `silence` is how long ago its last output came.
    fn state(&self, silence: Duration, time: Duration, now: Instant) -> State {
        let works = self.busy.is_some_and(|busy| now - busy < time);
        if silence < time || works {
            return State::AtWork;
        }
        if self.used.is_none() {
            return State::Rests(silence);
        }
        let watched = now - self.since;
        match time.checked_sub(watched) {
            Some(missing) if !missing.is_zero() => State::Unclear(missing),
            _ => State::Rests(silence.min(now - self.busy.unwrap_or(self.since))),
        }
    }

    fn done(&self, time: Duration, now: Instant) -> Option<Done> {
        let steps = self.steps.iter().filter(|step| now - step.end < time);
        steps.fold(None, |done: Option<Done>, step| {
            let mut done = done.unwrap_or(Done {
                own: Effort::default(),
                helped: Duration::ZERO,
                within: Duration::ZERO,
            });
            done.own += step.own;
            done.helped += step.helped;
            done.within += step.took;
            Some(done)
        })
    }
}

impl Step {
    fn is_work(&self) -> bool {
        let time = self.own.time + self.helped;
        let moves = Look::moves(self.own.bytes, self.took);
        moves || time >= self.took.mul_f64(SHARE).max(LEAST.time)
    }
}

impl Look {
    /// Whether that's more than the little that every program reads and writes now and then.
    pub fn moves(bytes: u64, within: Duration) -> bool {
        bytes >= ((SPEED * within.as_secs_f64()) as u64).max(LEAST.bytes)
    }
}

impl Lately {
    fn says(&self) -> String {
        let mut text = match self.printed {
            Some(ago) => format!("its last output came {} ago", in_words(ago)),
            None => "it has printed nothing so far".into(),
        };
        let Some(Done {
            own,
            helped,
            within,
        }) = self.done
        else {
            return text;
        };
        let seconds = |time: Duration| match time.as_secs_f64() {
            time @ 0.05..9.95 => format!("{time:.1} s"),
            time => format!("{time:.0} s"),
        };
        let (within_, time) = (seconds(within), seconds(own.time));
        let _ = write!(
            text,
            ", and in the last {within_}, it has used {time} of processor time"
        );
        if helped >= within.mul_f64(SHARE) {
            let _ = write!(text, " (build servers: {})", seconds(helped));
        }
        if Look::moves(own.bytes, within) {
            let _ = write!(
                text,
                " and has read and written {} MB",
                own.bytes / 1_000_000
            );
        }
        text
    }
}

impl Watched {
    /// Its time is over. Returns whether it goes on all the same. Only the thread asks this that looks after it, right
    /// after somebody has measured what it has done.
    pub fn goes_on_after_its_limit(&self) -> bool {
        let limit = self.expected.unwrap_or_default();
        let all = self.all();
        let short = Duration::from_millis(SHORT.load(Ordering::Relaxed));
        let time = time_that_counts(limit, short);
        let silence = self.output().silence();
        let state = self.work().state(silence, time, Instant::now());
        let waits = *self.phase() == Phase::Attached;
        let verdict = match state {
            _ if limit < short => Verdict::IsKept,
            State::AtWork => match all.filter(|_| waits) {
                Some(all) if !all.has_room(self.session) => Verdict::HasNoRoom,
                _ => Verdict::GoesOn(self.lately(time)),
            },
            State::Rests(since) => Verdict::DoesNothing {
                since,
                is_measured: self.used().is_some(),
            },
            State::Unclear(missing) => {
                self.limit.set(Some(self.age() + missing));
                return true;
            }
        };
        let goes_on = matches!(verdict, Verdict::GoesOn(_));
        *self.verdict() = Some(verdict);
        if goes_on {
            self.limit.lift();
            self.is_past_limit.send_replace(true);
        }
        goes_on
    }

    fn lately(&self, time: Duration) -> Lately {
        let printed = self.output().last_came();
        let done = self.work().done(time, Instant::now());
        Lately { printed, done }
    }

    /// What a call says first whose command goes on, and how it calls the way to stop that.
    pub fn how_it_goes_on(&self) -> (String, &'static str) {
        match &*self.verdict() {
            Some(Verdict::GoesOn(lately)) => (
                format!(
                    "It's still at work after its limit of {} s: {}. So it goes on in the background.",
                    self.expected_seconds(),
                    lately.says()
                ),
                "To stop it, for example because it never ends by itself",
            ),
            _ => ("It goes on in the background.".into(), "To stop it"),
        }
    }

    /// Why it was stopped at its limit, as a sentence. `None` if that's what the limit is for.
    pub fn why_stopped(&self) -> Option<String> {
        match &*self.verdict() {
            Some(Verdict::DoesNothing { since, is_measured }) => {
                let since = in_words(*since);
                Some(match is_measured {
                    true => format!(
                        "It had done nothing for {since}: no output, no data read or written, and hardly any \
                         processor time."
                    ),
                    false => format!("It had printed nothing for {since}."),
                })
            }
            Some(Verdict::HasNoRoom) => Some(format!(
                "It was still at work, but {MOST} are the most that can run in the background."
            )),
            _ => None,
        }
    }

    /// What its agent has to know if it was stopped while it waited for another command in the background. Without
    /// this, small models take the other one for stopped, too, and it runs until somebody else notices.
    pub fn waited_in_vain(&self) -> Option<String> {
        let all = self.all()?;
        let other = all.awaited_by(self)?;
        let id = all.name_of(other.call)?;
        Some(format!(
            "But what it has waited for still goes on: {}.\nTo stop that, for example because it never ends by \
             itself: sepulkit running --stop {id}",
            other.lately(SHORT_LIMIT * MOST_SHORT).says()
        ))
    }

    /// Whether it may only have waited for something that Sepulkit can't see.
    pub fn did_nothing(&self) -> bool {
        matches!(*self.verdict(), Some(Verdict::DoesNothing { .. }))
    }

    /// The limit that it was started with.
    pub fn expected_seconds(&self) -> f64 {
        self.expected.unwrap_or_default().as_secs_f64()
    }

    /// Whether it should have come to its end by now.
    pub fn is_over_time(&self) -> bool {
        self.expected.is_some_and(|limit| self.age() >= limit)
    }
}

impl Ongoing {
    /// What the agent has to know about a task that still goes on long after its limit.
    pub fn overtime_of(&self, call: ExecutionId) -> Option<Vec<Part>> {
        let (command, id) = (self.get(call)?, self.name_of(call)?);
        let lately = command.lately(SHORT_LIMIT * MOST_SHORT);
        let output = command.output();
        let text = format!(
            "This has been running for {}, and its limit was {} s: {}\n{}It still goes on: {}. If it never ends by \
             itself, or if nobody needs it any more, stop it: sepulkit running --stop {id}\nOtherwise, there's \
             nothing to do. You're told when it has ended.\n{}",
            in_words(command.age()),
            command.expected_seconds(),
            in_short(command.text()),
            with_line_end(output.latest(output::LAST)),
            lately.says(),
            output.place(),
        );
        Some(vec![Part::Text(text)])
    }

    /// The one in the background whose end this command waits for, with `sepulkit running --wait ID`.
    fn awaited_by(&self, command: &Watched) -> Option<Arc<Watched>> {
        let (_, rest) = command.text.split_once("--wait")?;
        let rest = rest.trim_start_matches(['=', ' ', '"', '\'']);
        let end = rest.find(|char: char| !char.is_ascii_hexdigit() && char != '-');
        let name = rest[..end.unwrap_or(rest.len())].to_ascii_lowercase();
        let is_named = |call: &ExecutionId| call.to_string().ends_with(&name);
        let mut running = self.running(command.session).into_iter();
        let call = running.find(|call| name.len() >= SHORTEST_NAME && is_named(call));
        self.get(call?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1_000_000;

    /// How long it took until somebody has measured it again. And what had come to it by then: processor time of its
    /// own, bytes, and time of the servers. All times are in seconds.
    type Measured = (u64, f64, u64, f64);

    const GRADLE: [&str; 2] = ["Gradle", "Kotlin"];

    /// What a command has done when it was measured like this, and when that was. The servers are those of Gradle,
    /// and it may ask them.
    fn after(work: Work, start: Instant, all: &[Measured]) -> (Work, Instant) {
        after_with(&GRADLE, work, start, all)
    }

    fn after_with(
        asks: &[&'static str],
        mut work: Work,
        start: Instant,
        all: &[Measured],
    ) -> (Work, Instant) {
        let (gradle, others) = (vec!["Gradle"], vec!["MSBuild", "VBCSCompiler"]);
        let before = work.servers.as_ref();
        let before = before.and_then(|servers| servers.get(&gradle).copied());
        let mut servers = before.unwrap_or_default();
        let mut own = work.own.unwrap_or_default();
        let mut now = start;
        for (took, time, bytes, by_servers) in all {
            own += Effort {
                time: Duration::from_secs_f64(*time),
                bytes: *bytes,
            };
            servers += Duration::from_secs_f64(*by_servers);
            now += Duration::from_secs(*took);
            // Somebody else always builds something else.
            let all = [(&gradle, servers), (&others, now - start)];
            let all = all.map(|(names, used)| (names.clone(), used));
            work.is_now(own, all.into(), asks, now);
        }
        (work, now)
    }

    const fn seconds(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    /// An hour ago.
    const LONG_AGO: Duration = seconds(3_600);
    const RESTS: fn(u64) -> State = |time| State::Rests(seconds(time));
    const UNCLEAR: fn(u64) -> State = |time| State::Unclear(seconds(time));

    /// What a command does that was measured like this, and hasn't printed anything for long. It counts as being at
    /// work for a minute.
    fn state(all: &[Measured]) -> State {
        let start = Instant::now();
        let (work, now) = after(Work::new(start), start, all);
        work.state(LONG_AGO, seconds(60), now)
    }

    #[test]
    fn whoever_computes_or_moves_data_is_at_work() {
        // A build of three minutes that prints nothing.
        let build = [(60, 48.0, 90 * MB, 0.0); 3];
        assert_eq!(state(&build), State::AtWork);
        // A quiet download with a megabyte in a second. Many a server that waits needs more time.
        let download = [(60, 0.1, 120 * MB, 0.0); 3];
        assert_eq!(state(&download), State::AtWork);
        let server = [(60, 0.3, 60_000, 0.0); 3];
        assert_eq!(state(&server), RESTS(180));
        // What waits for a build server does nothing itself. Of a server that was there before, only the work since
        // the first look counts.
        let gradlew = [(5, 1.0, MB, 30.0), (60, 0.1, 1_000, 50.0)];
        assert_eq!(state(&gradlew), State::AtWork);
        assert_eq!(
            state(&[(5, 1.0, MB, 30.0), (60, 0.1, 1_000, 0.0)]),
            RESTS(60)
        );
        // While somebody else builds, a command may hang that can't ask that server.
        for (asks, expected) in [
            (&GRADLE[..], State::AtWork),
            (&["adb"], RESTS(60)),
            (&[], RESTS(60)),
        ] {
            let start = Instant::now();
            let (work, now) = after_with(asks, Work::new(start), start, &gradlew);
            let state = work.state(LONG_AGO, seconds(60), now);
            assert_eq!(state, expected, "{asks:?}");
        }
        // A tick of the clock is no work, however short the time was.
        assert_eq!(
            state(&[(60, 0.1, 0, 0.0), (1, 0.016, 4_096, 0.0)]),
            RESTS(61)
        );
        // It has stopped after two minutes.
        let hangs = |minutes| [&build[..2], &vec![(60, 0.0, 0, 0.0); minutes]].concat();
        assert_eq!(state(&hangs(7)), RESTS(420));
        // Or only just now.
        let start = Instant::now();
        let (work, now) = after(Work::new(start), start, &hangs(1));
        assert_eq!(work.state(LONG_AGO, seconds(61), now), State::AtWork);
        // Whoever prints something doesn't have to do anything else.
        let (work, now) = after(Work::new(start), start, &hangs(7));
        assert_eq!(work.state(seconds(59), seconds(60), now), State::AtWork);
        assert_eq!(work.state(seconds(60), seconds(60), now), RESTS(60));
        // If nobody knows what it computes, nobody claims that it doesn't.
        let (work, now) = (Work::new(start), start + LONG_AGO);
        assert_eq!(work.state(seconds(300), seconds(60), now), RESTS(300));
    }

    #[test]
    fn nobody_is_at_work_just_because_they_have_started() {
        let start = Instant::now();
        // That's when they're really measured: the last time is at the limit.
        for (limit, last) in [(60, 20), (75, 35)] {
            let begins = [(5, 2.0, 20 * MB, 0.0)];
            let hangs = [5, 10, 20, last].map(|took| (took, 0.0, 0, 0.0));
            let (work, now) = after(Work::new(start), start, &[&begins[..], &hangs].concat());
            let time = time_that_counts(seconds(limit), SHORT_LIMIT);
            assert_eq!(work.state(LONG_AGO, time, now), RESTS(limit - 5));
        }
    }

    /// While the computer sleeps, nobody can do anything. And the next host doesn't know what was before.
    #[test]
    fn only_what_somebody_has_seen_counts() {
        let start = Instant::now();
        let slept = [(60, 50.0, 0, 0.0), (28_800, 0.2, 0, 0.0)];
        let (work, now) = after(Work::new(start), start, &slept);
        let state = |work: &Work, now| work.state(LONG_AGO, seconds(60), now);
        assert_eq!(state(&work, now), UNCLEAR(60));
        assert_eq!(work.done(SHORT_LIMIT, now), None);
        let (work, now) = after(work, now, &[(40, 0.0, 0, 0.0)]);
        assert_eq!(state(&work, now), UNCLEAR(20));
        let (work, now) = after(work, now, &[(20, 0.0, 0, 0.0)]);
        assert_eq!(state(&work, now), RESTS(60));

        let taken = Work::taken_over(Some(seconds(900)), start);
        assert_eq!(taken.used, Some(seconds(900)));
        assert_eq!(state(&taken, start), UNCLEAR(60));
        // All of this was before.
        let (work, now) = after(taken, start, &[(5, 901.0, 700 * MB, 40.0)]);
        assert_eq!(state(&work, now), UNCLEAR(55));
        assert_eq!(work.moved, Some(700 * MB));
        let (work, now) = after(work, now, &[(5, 2.0, 0, 0.0)]);
        assert_eq!(state(&work, now), State::AtWork);
    }

    #[test]
    fn an_agent_reads_what_its_command_has_done_lately() {
        let start = Instant::now();
        let says = |printed: Option<u64>, time, all: &[Measured]| {
            let (work, now) = after(Work::new(start), start, all);
            let lately = Lately {
                printed: printed.map(Duration::from_secs),
                done: work.done(Duration::from_secs(time), now),
            };
            lately.says()
        };
        assert_eq!(says(None, 60, &[]), "it has printed nothing so far");
        // The first of these is too long ago.
        let build = [(60, 1.0, 0, 0.0), (60, 57.0, MB, 0.0), (40, 39.4, MB, 0.0)];
        assert_eq!(
            says(Some(3), 100, &build),
            "its last output came 3 s ago, and in the last 100 s, it has used 96 s of processor time"
        );
        let gradlew = [(60, 2.0, 0, 9.0), (60, 0.34, 0, 110.0)];
        assert_eq!(
            says(Some(400), 60, &gradlew),
            "its last output came 7 min ago, and in the last 60 s, it has used 0.3 s of processor time (build \
             servers: 110 s)"
        );
        let download = [(60, 0.0, 310 * MB, 0.0)];
        assert_eq!(
            says(None, 60, &download),
            "it has printed nothing so far, and in the last 60 s, it has used 0 s of processor time and has \
             read and written 310 MB"
        );
    }
}
