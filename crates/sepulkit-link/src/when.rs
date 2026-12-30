//! When something should happen by itself: in plain words, and as cron expressions with a time zone.
//!
//! What's saved and sent is AHP's cron, so that every client understands it. But people should see at
//! once what it means. So they read and write words, such as `every weekday at 9:00`. [`When::read`]
//! understands them, and [`words`] writes them. Whatever that says can be read again, so that the
//! user can change it.
//!
//! **Summer time.** On one day of the year, there's no 2:30, and on another one, it comes twice. AHP
//! would leave it out on the first day and count it twice on the second. But whoever says "every day
//! at 2:30" means once a day. So it's as in calendars
//! ([RFC 5545](https://www.rfc-editor.org/rfc/rfc5545#section-3.3.5)): on the first day, it's 3:30, and
//! on the second one, only the first 2:30 counts. What comes every hour or every few minutes goes on
//! evenly.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    str::FromStr,
};

use jiff::{
    Span, Timestamp, ToSpan as _, Zoned,
    civil::{Date, DateTime, Weekday},
    tz::{AmbiguousOffset, TimeZone},
};

/// Whatever fits into AHP's cron at all comes again within this many days. The longest pause is the one
/// between two 29ths of February when a year such as 2100 is in between.
const LONGEST_PAUSE: i64 = 8 * 366 + 1;

/// In minutes.
const DAY: u32 = 24 * 60;

/// So many times of a day are named one by one.
const MOST_NAMED: usize = 6;

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// What people write, and the words for it that the rest of this knows. With the spaces, only whole words
/// count. Longer ones come first.
const OTHER_WORDS: [(&str, &str); 17] = [
    (" hourly ", " every hour "),
    (" daily ", " every day "),
    (" weekly ", " every week "),
    (" monthly ", " every month "),
    (" every other ", " every 2 "),
    (" every second ", " every 2 "),
    (" in an hour and a half ", " in 90 minutes "),
    (" half an hour ", " 30 minutes "),
    (" half hour ", " 30 minutes "),
    (" in a ", " in 1 "),
    (" in an ", " in 1 "),
    (" in one ", " in 1 "),
    (" this morning ", " today morning "),
    (" this afternoon ", " today afternoon "),
    (" this evening ", " today evening "),
    (" o'clock ", ":00 "),
    (" o’clock ", ":00 "),
];

/// When it is if somebody only says the day.
const USUAL_TIME: &[&str] = &["9:00"];

/// Parts of a day. If nobody says a time, the first one counts. Otherwise, the half of the day says which
/// 8 is meant, and the time has to be in one of these hours.
const PARTS: [(&str, &str, &str, Range<u32>); 3] = [
    ("morning", "9:00", "am", 1..12),
    ("afternoon", "15:00", "pm", 12..19),
    ("evening", "18:00", "pm", 17..24),
];

/// The answer to `Friday at midnight`. Many people mean the night after that day.
const WHICH_MIDNIGHT: &str = "Is midnight the start or the end of that day? Say `Friday at 0:00` for the start of \
                              Friday, and `Saturday at 0:00` for its end.";

/// The end of an error about words that nobody understands.
pub const EXAMPLES: &str = "These work, for example: `every 10 minutes`, `every hour from 8:00 to 18:00 on \
                        weekdays`, `every weekday at 9:00`, `every Monday and Thursday at 7:30`, `every \
                        month on the 1st`, `in 20 minutes`, `tomorrow evening`, `Friday at 17:00`, \
                        `2027-01-31 at 18:00`, or a cron expression such as `0 9 * * 1-5`.";

// Cron.

/// Some of the numbers below 64.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Set(u64);

impl Set {
    fn add(&mut self, number: u32) {
        self.0 |= 1 << number;
    }

    fn has(self, number: u32) -> bool {
        self.0 & (1 << number) != 0
    }

    fn iter(self) -> impl Iterator<Item = u32> {
        (0..64).filter(move |number| self.has(*number))
    }
}

struct Field {
    name: &'static str,
    first: u32,
    last: u32,
    /// Those for the numbers from the first one on. Three letters are enough.
    names: &'static [&'static str],
}

const FIELDS: [Field; 5] = [
    Field {
        name: "a minute",
        first: 0,
        last: 59,
        names: &[],
    },
    Field {
        name: "an hour",
        first: 0,
        last: 23,
        names: &[],
    },
    Field {
        name: "a day of the month",
        first: 1,
        last: 31,
        names: &[],
    },
    Field {
        name: "a month",
        first: 1,
        last: 12,
        names: &MONTHS,
    },
    Field {
        name: "a day of the week",
        first: 0,
        // Both ends are Sunday.
        last: 7,
        names: &DAYS,
    },
];

impl Field {
    fn read(&self, text: &str) -> Result<Set, String> {
        let mut set = Set::default();
        for part in text.split(',') {
            let (range, step) = match part.split_once('/') {
                Some((range, step)) => (range, Some(step)),
                None => (part, None),
            };
            let (from, to) = match range.split_once('-') {
                _ if range == "*" => (self.first, self.last),
                Some((from, to)) => (self.number(from)?, self.number(to)?),
                None if step.is_some() => {
                    return Err(format!(
                        "`{part}`: a step needs a range before it, such as `*/2` or `10-20/2`."
                    ));
                }
                None => {
                    let number = self.number(range)?;
                    (number, number)
                }
            };
            // From Saturday to Sunday, for example. The week can begin with either of the two.
            let to = match to {
                0 if self.last == 7 && from > 0 => 7,
                to => to,
            };
            if from > to {
                return Err(format!("`{part}` goes backwards."));
            }
            let step = match step.map(str::parse::<u32>) {
                None => 1,
                Some(Ok(step)) if step > 0 => step,
                Some(_) => return Err(format!("`{part}`: a step has to be 1 or more.")),
            };
            let numbers = (from..=to).step_by(step as usize);
            numbers.for_each(|number| set.add(number));
        }
        Ok(set)
    }

    fn number(&self, text: &str) -> Result<u32, String> {
        let is_name = |name: &&str| text.len() == 3 && name[..3].eq_ignore_ascii_case(text);
        let name = self.names.iter().position(is_name);
        let name = name.and_then(|at| u32::try_from(at).ok());
        let is_digits = text.bytes().all(|byte| byte.is_ascii_digit());
        let number = text.parse().ok().filter(|_| is_digits);
        let number = name.map(|at| at + self.first).or(number);
        let is_there = |number: &u32| (self.first..=self.last).contains(number);
        number.filter(is_there).ok_or_else(|| {
            let Self {
                name, first, last, ..
            } = self;
            format!("`{text}` isn't {name}. That's a number from {first} to {last}.")
        })
    }
}

/// A cron expression with the five fields that AHP has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cron {
    minutes: Set,
    hours: Set,
    days: Set,
    months: Set,
    weekdays: Set,
    /// Whether these two are anything but a `*`. If both are, one of them is enough.
    picks_days: bool,
    picks_weekdays: bool,
    /// It comes in every hour, whatever the clock says.
    is_even: bool,
}

impl FromStr for Cron {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields[..] else {
            return Err(format!(
                "A cron expression has five fields, and `{text}` has {}.",
                fields.len()
            ));
        };
        let read = |field: usize, text| FIELDS[field].read(text);
        let mut weekdays = read(4, weekday)?;
        if weekdays.has(7) {
            weekdays.add(0);
        }
        let hours = read(1, hour)?;
        Ok(Self {
            minutes: read(0, minute)?,
            hours,
            days: read(2, day)?,
            months: read(3, month)?,
            weekdays,
            picks_days: day != "*",
            picks_weekdays: weekday != "*",
            is_even: hours.0.count_ones() == 24,
        })
    }
}

impl Cron {
    fn is_on(&self, date: Date) -> bool {
        let (day, month) = (date.day().unsigned_abs(), date.month().unsigned_abs());
        let weekday = date.weekday().to_sunday_zero_offset().unsigned_abs();
        let is_day = self.days.has(day.into());
        let is_weekday = self.weekdays.has(weekday.into());
        self.months.has(month.into())
            && match self.picks_days && self.picks_weekdays {
                true => is_day || is_weekday,
                false => is_day && is_weekday,
            }
    }

    /// Whether it has only one time in a year.
    pub fn is_on_one_day(&self) -> bool {
        let is_one = |set: Set| set.0.count_ones() == 1;
        let fields = [self.minutes, self.hours, self.days, self.months];
        fields.into_iter().all(is_one) && !self.picks_weekdays
    }

    /// Every time that belongs to this day, in the order in which they come.
    fn times(&self, day: Date, zone: &TimeZone) -> Vec<Timestamp> {
        if !self.is_on(day) {
            return Vec::new();
        }
        let mut times = Vec::new();
        for (hour, minute) in self.minutes_of_day().map(|it| (it / 60, it % 60)) {
            let (Ok(hour), Ok(minute)) = (i8::try_from(hour), i8::try_from(minute)) else {
                continue;
            };
            let there = zone.to_ambiguous_timestamp(day.at(hour, minute, 0, 0));
            match there.offset() {
                AmbiguousOffset::Gap { .. } if self.is_even => {}
                AmbiguousOffset::Fold { .. } if self.is_even => {
                    times.extend(there.earlier());
                    times.extend(there.later());
                }
                _ => times.extend(there.compatible()),
            }
        }
        times.sort();
        times.dedup();
        times
    }

    fn minutes_of_day(&self) -> impl Iterator<Item = u32> {
        let minutes = self.minutes;
        let hours = self.hours.iter();
        hours.flat_map(move |hour| minutes.iter().map(move |minute| hour * 60 + minute))
    }

    /// The first time of this day that comes after `after`.
    fn first_of(&self, day: Date, after: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
        if !self.is_on(day) {
            return None;
        }
        let Some(start) = start_of_steady(day, zone) else {
            return self.times(day, zone).into_iter().find(|it| *it > after);
        };
        let passed = after.as_second() - start;
        let mut minutes = self.minutes_of_day().map(i64::from);
        let minute = minutes.find(|minute| minute * 60 > passed)?;
        Timestamp::from_second(start + minute * 60).ok()
    }

    /// The last one that comes no later than `until`.
    fn last_of(&self, day: Date, until: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
        if !self.is_on(day) {
            return None;
        }
        let Some(start) = start_of_steady(day, zone) else {
            let times = self.times(day, zone);
            return times.into_iter().rfind(|it| *it <= until);
        };
        let passed = until.as_second() - start;
        let minutes = self.minutes_of_day().map(i64::from);
        let minute = minutes.take_while(|minute| minute * 60 <= passed).last()?;
        Timestamp::from_second(start + minute * 60).ok()
    }

    /// The first time after this one.
    pub fn next(&self, after: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
        let today = after.to_zoned(zone.clone()).date();
        // Some places change their clocks at midnight. Then a time of one day can come after a time of
        // the next one. So this always looks at the days around, too.
        let days = today.yesterday().ok()?.series(1.day());
        let days = days.take(usize::try_from(LONGEST_PAUSE).unwrap_or_default());
        let first = |day| self.first_of(day, after, zone);
        let mut found = days.skip_while(|day| first(*day).is_none()).take(2);
        found.by_ref().filter_map(first).min()
    }

    /// The last time up to `until`, if there's one after `since`.
    pub fn last(&self, since: Timestamp, until: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
        let day_of = |at: Timestamp| at.to_zoned(zone.clone()).date();
        let end = day_of(since).yesterday().ok()?;
        let days = day_of(until).tomorrow().ok()?.series(-1.day());
        let days = days.take_while(|day| *day >= end);
        let last = |day| self.last_of(day, until, zone);
        let mut found = days.skip_while(|day| last(*day).is_none()).take(2);
        let last = found.by_ref().filter_map(last).max();
        last.filter(|it| *it > since)
    }
}

/// When this day begins, in seconds since 1970. `None` if the clock changes on that day. On all others,
/// an hour after 8:00 is 9:00, and nobody has to look into the time zone for each of them.
fn start_of_steady(day: Date, zone: &TimeZone) -> Option<i64> {
    let start = |day: Date| zone.to_ambiguous_timestamp(day.at(0, 0, 0, 0));
    let (today, tomorrow) = (start(day), start(day.tomorrow().ok()?));
    let is_same = match (today.offset(), tomorrow.offset()) {
        (
            AmbiguousOffset::Unambiguous { offset: today },
            AmbiguousOffset::Unambiguous { offset: tomorrow },
        ) => today == tomorrow,
        _ => false,
    };
    let start = today.compatible().ok().filter(|_| is_same)?;
    Some(start.as_second())
}

/// The time zone with this name.
pub fn zone(name: &str) -> Result<TimeZone, String> {
    TimeZone::get(name).map_err(|_| format!("This computer doesn't know the time zone \"{name}\"."))
}

/// The time zone of whoever uses this program. If that's an agent, it's the one of whoever it works for.
/// `None` if nobody knows it.
pub fn own_zone() -> Option<String> {
    let zone = match std::env::var_os(crate::AGENT_MARK) {
        Some(_) => zone(&std::env::var(crate::ZONE_MARK).ok()?).ok()?,
        None => TimeZone::system(),
    };
    zone.iana_name().map(str::to_owned)
}

/// The name of a time zone. A few old systems don't say what theirs is called.
pub fn name_of(zone: &TimeZone) -> &str {
    zone.iana_name().unwrap_or("UTC")
}

// Words.

/// What somebody wants, as AHP can say it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct When {
    /// Cron expressions. Each time of each of them counts.
    pub expressions: Vec<String>,
    /// The time zone in which all of them are.
    pub zone: String,
    /// Only the first time counts.
    pub once: bool,
}

/// What stands behind the times if only the first run counts.
pub const ONCE: &str = "until it has run once";

impl When {
    /// Understands words and cron expressions, and everything that Sepulkit itself says about when
    /// something is due. `now` also says in which time zone they are, unless they do that themselves.
    /// The error is for the user.
    pub fn read(text: &str, now: &Zoned) -> Result<Self, String> {
        let text = text.trim().trim_end_matches('.');
        let start = text.len().checked_sub(ONCE.len());
        let start = start.filter(|start| {
            let end = text.get(*start..);
            end.is_some_and(|end| end.eq_ignore_ascii_case(ONCE))
        });
        let times = text[..start.unwrap_or(text.len())].trim_end_matches([' ', ',']);
        // `every day at 9:00 (Asia/Tokyo)`
        let place = times.strip_suffix(')').and_then(|it| it.rsplit_once('('));
        let mut when = match place {
            Some((times, place)) => {
                let now = now.with_time_zone(zone(place.trim())?);
                Self::read_times(times.trim(), &now)?
            }
            None => Self::read_times(times, now)?,
        };
        when.once |= start.is_some();
        Ok(when)
    }

    fn read_times(text: &str, now: &Zoned) -> Result<Self, String> {
        // Sepulkit writes several like this: `0 9 13 * 5 and 30 8 * * *`.
        let expressions: Vec<&str> = text.split(" and ").map(str::trim).collect();
        let is_cron = |text: &&str| {
            let hour = text.split_whitespace().nth(1).unwrap_or_default();
            text.starts_with(|it: char| it == '*' || it.is_ascii_digit())
                && text.split_whitespace().count() == 5
                // Such as `31 January 2027 at 9` or `1st of every month 9am`.
                && !text.contains(':')
                && !hour.contains(char::is_alphabetic)
        };
        if expressions.iter().all(is_cron) {
            for text in &expressions {
                let cron: Cron = text.parse()?;
                if cron.next(now.timestamp(), now.time_zone()).is_none() {
                    return Err(format!("`{text}` never comes."));
                }
            }
            let expressions = expressions.into_iter().map(str::to_owned);
            return Self::again(expressions.collect(), now);
        }
        // Agents often write it like programs: `2027-01-31T18:00:00+01:00` or `2027-01-31 18:00`.
        if let Ok(at) = text.parse::<Timestamp>() {
            return Self::once(at, now);
        }
        // `2027-01-31T18:00[America/New_York]`
        if let Some((text, place)) = text.strip_suffix(']').and_then(|it| it.rsplit_once('[')) {
            return Self::read_times(text, &now.with_time_zone(zone(place)?));
        }
        if text.contains(':')
            && let Ok(at) = text.parse::<DateTime>()
            && let Ok(at) = at.to_zoned(now.time_zone().clone())
        {
            return Self::once(at.timestamp(), now);
        }
        let lower = text.to_lowercase().replace(',', " and ");
        let words: Vec<&str> = lower.split_whitespace().collect();
        let mut plain = format!(" {} ", words.join(" "));
        for (other, known) in OTHER_WORDS {
            plain = plain.replace(other, known);
        }
        let mut words: Vec<&str> = plain.split_whitespace().collect();
        let of_month = |it: &[&str]| matches!(it, ["of", "every" | "each", "month"]);
        if let Some(of) = words.windows(3).position(of_month) {
            // `on the 1st of every month at 9:00`
            words.remove(of);
            words[..of + 2].rotate_left(of);
        } else if let Some(every) = words.iter().position(|word| *word == "every") {
            // It's as good as the other way round: `at 9:00 every day`.
            words.rotate_left(every);
        }
        let plain = words.join(" ").replace(" am", "am").replace(" pm", "pm");
        let plain = in_hours(&plain)?;
        let words: Vec<&str> = plain.split_whitespace().collect();
        read_words(&words, now).unwrap_or_else(|| {
            let problem = format!("`{text}` isn't a time that Sepulkit understands.");
            Err(format!("{problem} {EXAMPLES}"))
        })
    }

    fn again(expressions: Vec<String>, now: &Zoned) -> Result<Self, String> {
        let zone = now.time_zone();
        let texts: Vec<&str> = expressions.iter().map(String::as_str).collect();
        // It would be 9:00 in another zone, and nobody would notice.
        if zone.iana_name().is_none() && has_times(&texts) {
            return Err(
                "This computer doesn't know what its time zone is called. So say it, too, \
                        such as `every weekday at 9:00 (Europe/Berlin)`."
                    .into(),
            );
        }
        Ok(Self {
            expressions,
            zone: name_of(zone).to_owned(),
            once: false,
        })
    }

    /// A single time is the same everywhere. In UTC, no change to summer time can move it.
    fn once(at: Timestamp, now: &Zoned) -> Result<Self, String> {
        // Cron has no seconds, and too early would be worse than too late.
        let seconds = at.as_second() + i64::from(at.subsec_nanosecond() > 0);
        let minutes = (seconds + 59).div_euclid(60);
        let at = Timestamp::from_second(minutes * 60).unwrap_or(at);
        let now = now.timestamp();
        if at <= now {
            return Err("This time is over already.".into());
        }
        if at.duration_since(now).as_hours() >= 365 * 24 {
            return Err(
                "That's more than a year from now. Sepulkit can't wait for so long.".into(),
            );
        }
        let at = at.to_zoned(TimeZone::UTC);
        let (minute, hour, day, month) = (at.minute(), at.hour(), at.day(), at.month());
        Ok(Self {
            expressions: vec![format!("{minute} {hour} {day} {month} *")],
            zone: "UTC".into(),
            once: true,
        })
    }

    /// When it's due for the first time.
    pub fn next(&self, after: Timestamp) -> Option<Timestamp> {
        let zone = zone(&self.zone).ok()?;
        let crons = self.expressions.iter().filter_map(|it| it.parse().ok());
        crons.filter_map(|it: Cron| it.next(after, &zone)).min()
    }
}

type Read = Option<Result<When, String>>;

/// Says times instead of parts of a day: `tomorrow evening` is `tomorrow 18:00`, and `tomorrow evening
/// at 8` is `tomorrow at 20:00`.
fn in_hours(text: &str) -> Result<String, String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let night = words
        .iter()
        .find(|word| matches!(**word, "night" | "nightly" | "tonight"));
    if let Some(night) = night {
        return Err(format!(
            "Which hour do you mean by `{night}`? Say a time instead, such as `today at 22:00` or \
             `every day at 2:00`."
        ));
    }
    let part = |word: &str| PARTS.iter().find(|(name, ..)| *name == word);
    let has_number = |word: &&str| word.starts_with(|it: char| it.is_ascii_digit());
    let (days, times) = split_at_time(&words);
    // Without a number, each name says a time of its own: `every morning, noon and evening`.
    let Some(times) = times.filter(|times| times.iter().any(has_number)) else {
        let words = words.iter();
        let words = words.map(|word| part(word).map_or(*word, |(_, usual, ..)| usual));
        return Ok(words.collect::<Vec<_>>().join(" "));
    };
    let Some((name, _, half, hours)) = days.last().and_then(|last| part(last)) else {
        return Ok(text.to_owned());
    };
    let mut known = format!("{} at", days[..days.len() - 1].join(" "));
    for time in times {
        // `8` is `8pm` in the evening, but `20:00` and `8am` stay what they are.
        match read_time(&format!("{time}{half}")).or_else(|| read_time(time)) {
            Some(minute) if hours.contains(&(minute / 60)) => {
                known += &format!(" {}", clock(minute));
            }
            Some(_) => {
                return Err(format!(
                    "`{time}` isn't in the {name}. Say only the time, such as `every day at 18:00` \
                     or `every day at 9:00 and 18:00`."
                ));
            }
            None if *time == "and" => known += " and",
            None => return Ok(text.to_owned()),
        }
    }
    Ok(known)
}

/// `None` if these words mean nothing. An error says more about what's wrong with them.
fn read_words(words: &[&str], now: &Zoned) -> Read {
    // `Thurs` is only short for one of them.
    let is_plural = |word: &str| {
        let one = word.strip_suffix('s').unwrap_or_default();
        let is_name = DAYS.iter().any(|name| name.eq_ignore_ascii_case(one));
        is_name || matches!(one, "day" | "weekday" | "workday" | "weekend")
    };
    let day = words.strip_prefix(&["on"]).unwrap_or(words);
    match words {
        ["in", count, unit] => {
            let count: i64 = count.parse().ok()?;
            let after = match unit.trim_end_matches('s') {
                "minute" | "min" => Span::new().try_minutes(count),
                "hour" | "h" => Span::new().try_hours(count),
                "day" => Span::new().try_days(count),
                "week" => Span::new().try_weeks(count),
                _ => return None,
            };
            let at = now.checked_add(after.ok()?).ok()?.timestamp();
            Some(When::once(at, now))
        }
        ["every" | "each", rest @ ..] => read_again(rest, now),
        [first, ..] | ["on", first, ..] if is_plural(first) => read_again(day, now),
        _ => {
            let (day, time) = split_at_time(day);
            let time = match (day, time) {
                (_, Some(time)) => time,
                (["today"], None) => {
                    let problem = "`today` needs a time, such as `today at 18:00`.";
                    return Some(Err(problem.into()));
                }
                ([], None) => return None,
                // `2027-01-31T18` has a time, too, and nobody would notice that it's left out.
                ([date], None) if date.len() > "2027-01-31".len() => return None,
                (_, None) => USUAL_TIME,
            };
            let (date, again) = read_date(day, now)?;
            if !day.is_empty() && time == ["midnight"] {
                return Some(Err(WHICH_MIDNIGHT.into()));
            }
            let mut at = at_time(date, time, now)?;
            if at <= now.timestamp() {
                at = at_time(date.checked_add(again.days()).ok()?, time, now)?;
            }
            Some(When::once(at, now))
        }
    }
}

/// What says the day, and what says the time, if anything does: `tomorrow at 18:00` or `tomorrow 18:00`.
/// In `tomorrow 18`, that could be anything.
fn split_at_time<'a>(words: &'a [&'a str]) -> (&'a [&'a str], Option<&'a [&'a str]>) {
    // `9am` or `noon`, but not `9`.
    let is_number = |word: &str| word.parse::<u32>().is_ok();
    let is_clear =
        |word: &&str| word.contains(':') || !is_number(word) && read_time(word).is_some();
    let at = words.iter().position(|word| *word == "at");
    let start = at.or_else(|| words.iter().position(is_clear));
    let Some(start) = start else {
        return (words, None);
    };
    let (day, time) = words.split_at(start);
    // `tomorrow, 18:00`
    let day = day.strip_suffix(&["and"]).unwrap_or(day);
    (day, Some(time.strip_prefix(&["at"]).unwrap_or(time)))
}

fn at_time(date: Date, time: &[&str], now: &Zoned) -> Option<Timestamp> {
    let minute = read_time(&time.concat())?;
    let (hour, minute) = (
        i8::try_from(minute / 60).ok()?,
        i8::try_from(minute % 60).ok()?,
    );
    let at = DateTime::from_parts(date, jiff::civil::time(hour, minute, 0, 0));
    Some(at.to_zoned(now.time_zone().clone()).ok()?.timestamp())
}

/// `tomorrow`, `2027-01-31`, or `31 January` with or without a year. If its time is over by then, the next
/// one comes after so many days: 7 for `Friday`, and 1 if there's only a time.
///
/// `Monday` is a single one, because Sepulkit writes single times like that itself.
fn read_date(words: &[&str], now: &Zoned) -> Option<(Date, i32)> {
    let today = now.date();
    let next = |day: &str, after: Date| {
        let day = DAYS.iter().position(|name| is_short_for(day, name))?;
        let day = Weekday::from_sunday_zero_offset(i8::try_from(day).ok()?).ok()?;
        after.nth_weekday(1, day).ok()
    };
    match words {
        [] => Some((today, 1)),
        ["today"] => Some((today, 0)),
        ["tomorrow"] => Some((today.tomorrow().ok()?, 0)),
        ["next", day] => Some((next(day, today)?, 0)),
        [date] if let Ok(date) = date.parse() => Some((date, 0)),
        ["this", day] | [day] => Some((next(day, today.yesterday().ok()?)?, 7)),
        [first, second, year @ ..] => {
            let month = |word: &str| MONTHS.iter().position(|name| is_short_for(word, name));
            let (day, month) = match month(first) {
                Some(month) => (second, month),
                None => (first, month(second)?),
            };
            let day = day.trim_end_matches(|it: char| !it.is_ascii_digit());
            let day: i8 = day.parse().ok()?;
            let month = i8::try_from(month + 1).ok()?;
            let on = |year: i16| Date::new(year, month, day).ok();
            let date = match year {
                [] => on(today.year())
                    .filter(|date| *date >= today)
                    .or_else(|| on(today.year() + 1)),
                // `January 2, 2027`. In `January 2 18`, that could be anything.
                [year] | ["and", year] => on(year.parse().ok().filter(|year| *year > 999)?),
                _ => None,
            };
            Some((date?, 0))
        }
    }
}

fn is_short_for(word: &str, name: &str) -> bool {
    word.len() >= 3 && name.to_lowercase().starts_with(word)
}

/// In minutes since midnight: `9`, `9:30`, `9am`, `9:30pm` or `noon`. `24:00` is only good as an end.
fn read_time(word: &str) -> Option<u32> {
    let (time, half) = match (word.strip_suffix("am"), word.strip_suffix("pm")) {
        (Some(time), _) => (time, Some(0)),
        (_, Some(time)) => (time, Some(12)),
        _ if word == "midnight" => ("12", Some(0)),
        _ if word == "noon" => ("12", Some(12)),
        _ => (word, None),
    };
    let (hour, minute) = time.split_once(':').unwrap_or((time, "00"));
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|it| it.is_ascii_digit());
    if !is_number(hour) || !is_number(minute) || minute.len() != 2 {
        return None;
    }
    let (hour, minute): (u32, u32) = (hour.parse().ok()?, minute.parse().ok()?);
    let hour = match half {
        Some(half) if (1..=12).contains(&hour) => hour % 12 + half,
        Some(_) => return None,
        None => hour,
    };
    (hour < 24 && minute < 60).then(|| hour * 60 + minute)
}

/// Days of the week, as the numbers of cron. `None` if one of the words is something else.
fn read_days(words: &[&str]) -> Option<BTreeSet<u32>> {
    let mut days = BTreeSet::new();
    for word in words.iter().filter(|word| **word != "and") {
        let one = match word.len() {
            4.. => word.strip_suffix('s').unwrap_or(word),
            _ => word,
        };
        match one {
            "day" => days.extend(0..7),
            "weekday" | "workday" => days.extend(1..6),
            "weekend" => days.extend([0, 6]),
            one => {
                let day = DAYS.iter().position(|name| is_short_for(one, name))?;
                days.insert(u32::try_from(day).ok()?);
            }
        }
    }
    (!days.is_empty()).then_some(days)
}

/// What comes after `every`.
fn read_again(words: &[&str], now: &Zoned) -> Read {
    let again = |times: &BTreeSet<u32>, days: &str| {
        let expressions = expressions(times, days);
        (!expressions.is_empty()).then(|| When::again(expressions, now))
    };
    let count = words.first().and_then(|count| count.parse::<u32>().ok());
    let (count, rest) = count.map_or((1, words), |count| (count, &words[1..]));
    let unit = rest.first()?.trim_end_matches('s');
    let (step, one) = match unit {
        "minute" | "min" => (count, 1),
        "hour" | "h" => (count.saturating_mul(60), 60),
        _ if count != 1 => {
            // In `every other morning`, nothing says the day.
            let (days, _) = split_at_time(rest);
            let is_day = days.is_empty() || unit == "week" || read_days(&[unit]).is_some();
            let problem = "Sepulkit can't count days or weeks. Say on which days, such as `every \
                           Monday, Wednesday and Friday at 9:00`.";
            return is_day.then(|| Err(problem.into()));
        }
        _ => {
            let (days, times) = split_at_time(rest);
            let days = match (unit, days) {
                // `every morning`
                (_, []) => "* * *".to_owned(),
                ("week", [_]) => "* * 1".to_owned(),
                ("month", [_]) => "1 * *".to_owned(),
                // In `monthly 8` or `on the 1st 8`, that could be anything.
                ("month", [.., before, last])
                    if times.is_none()
                        && last.parse::<u32>().is_ok()
                        && !matches!(*before, "on" | "the" | "and") =>
                {
                    return None;
                }
                ("month", [_, days @ ..]) => format!("{} * *", field(&read_dates(days)?, 32)),
                ("week", [_, "on", days @ ..] | [_, days @ ..]) | (_, days) => {
                    weekdays(&read_days(days)?)
                }
            };
            let words = times.unwrap_or(USUAL_TIME);
            return match read_times(words)? {
                Ok(_) if days != "* * *" && words.contains(&"midnight") => {
                    Some(Err(WHICH_MIDNIGHT.into()))
                }
                Ok(times) => again(&times, &days),
                Err(problem) => Some(Err(problem)),
            };
        }
    };
    let has_span = rest.get(1) == Some(&"from");
    if step == 0 || !has_span && !DAY.is_multiple_of(step) {
        let fits = |step: &u32| DAY.is_multiple_of(*step) && step.is_multiple_of(one);
        let (shorter, longer) = ((1..step.clamp(1, DAY)).rev(), step.max(1)..=DAY);
        let near = shorter.clone().find(fits).into_iter();
        let near = near.chain(longer.clone().find(fits));
        let near: Vec<String> = near.map(|it| format!("`every {}`", pause(it))).collect();
        return Some(Err(format!(
            "`{count} {unit}s` doesn't fit into a day evenly. Take {}.",
            near.join(" or ")
        )));
    }
    let mut rest = &rest[1..];
    let (mut from, mut to) = (0, DAY - 1);
    if let ["from", start, "to", end, more @ ..] = rest {
        from = read_time(start)?;
        to = match *end {
            "24:00" | "midnight" => DAY - 1,
            end => read_time(end)?,
        };
        if let Some(question) = which_half(&[*start, *end]) {
            return Some(Err(question));
        }
        rest = more;
    }
    let days = match rest {
        [] => "* * *".to_owned(),
        ["on", days @ ..] => weekdays(&read_days(days)?),
        _ => return None,
    };
    if from > to {
        let problem = "The end has to come after the start, on the same day.";
        return Some(Err(problem.into()));
    }
    let times = (from..=to).step_by(step as usize).collect();
    again(&times, &days)
}

/// `9:00 and 17:00`.
fn read_times(words: &[&str]) -> Option<Result<BTreeSet<u32>, String>> {
    let words = words.join(" ");
    let words = words.split(" and ").map(str::trim);
    // `9:00, 13:00, and 17:00`: each comma is an `and` by now.
    let words = words.map(|it| it.trim_start_matches("and "));
    let words: Vec<&str> = words.filter(|it| !it.is_empty() && *it != "and").collect();
    let times: BTreeSet<u32> = words
        .iter()
        .map(|it| read_time(it))
        .collect::<Option<_>>()?;
    if let Some(question) = which_half(&words) {
        return Some(Err(question));
    }
    (!times.is_empty()).then_some(Ok(times))
}

/// Asks if one of these times could be in the morning or in the evening: `9 and 10 pm`, or `noon and 3`.
fn which_half(times: &[&str]) -> Option<String> {
    let has_half = |time: &&str| time.ends_with('m');
    let has_name = |time: &&str| matches!(*time, "noon" | "midnight");
    let is_open = |time: &&str| read_time(&format!("{time}pm")).is_some();
    let is_number = |time: &&str| is_open(time) && !time.contains(':');
    let is_unclear = times.iter().any(has_half) && times.iter().any(is_open)
        || times.iter().any(has_name) && times.iter().any(is_number);
    let question = "Is that in the morning or in the evening? Say am or pm for each number, or write \
                    it like 21:00.";
    is_unclear.then(|| question.into())
}

/// `on the 1st and 15th`.
fn read_dates(words: &[&str]) -> Option<BTreeSet<u32>> {
    let days = words.strip_prefix(&["on"]).unwrap_or(words);
    let days = days.strip_prefix(&["the"]).unwrap_or(days);
    let days = days.iter().filter(|word| **word != "and");
    let days: Option<BTreeSet<u32>> = days
        .map(|day| {
            let number = day.strip_suffix(['t', 'd', 'h']);
            let number = number.and_then(|it| it.strip_suffix(['s', 'n', 'r', 't']));
            let number = number.unwrap_or(day).parse().ok();
            number.filter(|day| (1..=31).contains(day))
        })
        .collect();
    days.filter(|days| !days.is_empty())
}

/// The last three fields for these days of the week.
fn weekdays(days: &BTreeSet<u32>) -> String {
    match days.len() {
        7 => "* * *".into(),
        _ => format!("* * {}", field(days, 7)),
    }
}

/// Cron expressions that have these minutes of a day and nothing else. Hours with the same minutes are
/// together, so there are rarely more than one.
fn expressions(times: &BTreeSet<u32>, days: &str) -> Vec<String> {
    let mut hours: BTreeMap<BTreeSet<u32>, BTreeSet<u32>> = BTreeMap::new();
    for hour in 0..24 {
        let minutes: BTreeSet<u32> = times.range(hour * 60..(hour + 1) * 60).copied().collect();
        let minutes: BTreeSet<u32> = minutes.into_iter().map(|it| it % 60).collect();
        if !minutes.is_empty() {
            hours.entry(minutes).or_default().insert(hour);
        }
    }
    let mut groups: Vec<_> = hours.into_iter().collect();
    groups.sort_by_key(|(_, hours)| hours.first().copied());
    let groups = groups.iter();
    groups
        .map(|(minutes, hours)| format!("{} {} {days}", field(minutes, 60), field(hours, 24)))
        .collect()
}

/// These numbers below `count` as a field of cron, as short as possible.
fn field(numbers: &BTreeSet<u32>, count: u32) -> String {
    let all: Vec<u32> = numbers.iter().copied().collect();
    let step = all.get(1).map_or(count, |second| second - all[0]);
    let is_every = |step: u32| all.iter().copied().eq((0..count).step_by(step as usize));
    match all[..] {
        _ if is_every(1) => "*".into(),
        [_, _, ..] if count.is_multiple_of(step) && is_every(step) => format!("*/{step}"),
        [first, .., last] if all.len() > 2 && last - first + 1 == numbers.len() as u32 => {
            format!("{first}-{last}")
        }
        _ => all.iter().map(u32::to_string).collect::<Vec<_>>().join(","),
    }
}

/// What these cron expressions mean, so that [`When::read`] understands it. If there are no simple
/// words for them, it's the expressions themselves.
pub fn words(expressions: &[&str]) -> String {
    let crons = expressions.iter().map(|text| text.parse::<Cron>().ok());
    let crons: Option<Vec<Cron>> = crons.collect();
    let words = crons.and_then(|crons| in_words(&crons));
    words.unwrap_or_else(|| expressions.join(" and "))
}

/// Whether it depends on the time zone when these are due. `every 10 minutes` doesn't.
pub fn has_times(expressions: &[&str]) -> bool {
    let words = words(expressions);
    !words.starts_with("every ")
        || [" at ", " from ", " on "]
            .iter()
            .any(|it| words.contains(it))
}

fn in_words(crons: &[Cron]) -> Option<String> {
    let first = crons.first()?;
    let is_same = |it: &Cron| {
        (it.days, it.months, it.weekdays) == (first.days, first.months, first.weekdays)
            && (it.picks_days, it.picks_weekdays) == (first.picks_days, first.picks_weekdays)
    };
    let is_any_month = (1..=12).all(|month| first.months.has(month));
    if !crons.iter().all(is_same) || !is_any_month || first.picks_days && first.picks_weekdays {
        return None;
    }
    let times: BTreeSet<u32> = crons.iter().flat_map(Cron::minutes_of_day).collect();
    let times: Vec<u32> = times.into_iter().collect();
    let days: Vec<u32> = (0..7).filter(|day| first.weekdays.has(*day)).collect();

    if let [start, second, .., end] | [start, second @ end] = times[..] {
        let step = second - start;
        let is_even = times.windows(2).all(|pair| pair[1] - pair[0] == step);
        let is_all_day = is_even && start == 0 && end + step == DAY;
        if (is_all_day || is_even && times.len() > MOST_NAMED - 2) && !first.picks_days {
            let span = match is_all_day {
                true => String::new(),
                false => format!(" from {} to {}", clock(start), clock(end)),
            };
            let days = match days.len() {
                7 => String::new(),
                _ => format!(" on {}", day_names(&days, "s")),
            };
            return Some(format!("every {}{span}{days}", pause(step)));
        }
    }
    if times.len() > MOST_NAMED {
        return None;
    }
    let times: Vec<String> = times.into_iter().map(clock).collect();
    let days = match first.picks_days {
        true => {
            let dates: Vec<String> = first.days.iter().map(date_name).collect();
            format!("month on the {}", list(&dates))
        }
        false if days.len() == 7 => "day".into(),
        false => day_names(&days, ""),
    };
    Some(format!("every {days} at {}", list(&times)))
}

/// `1st`.
fn date_name(day: u32) -> String {
    let end = match (day % 10, day / 10) {
        (_, 1) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{day}{end}")
}

/// `10 minutes`, `hour` or `2 hours`.
fn pause(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, 1) => "minute".into(),
        (1, 0) => "hour".into(),
        (hours, 0) => format!("{hours} hours"),
        _ => format!("{minutes} minutes"),
    }
}

/// `9:00`.
fn clock(minute: u32) -> String {
    format!("{}:{:02}", minute / 60, minute % 60)
}

fn day_names(days: &[u32], end: &str) -> String {
    match days {
        [1, 2, 3, 4, 5] => format!("weekday{end}"),
        _ => {
            // The week begins with Monday.
            let mut days: Vec<u32> = days.to_vec();
            days.sort_by_key(|day| (day + 6) % 7);
            let names = days
                .iter()
                .map(|day| format!("{}{end}", DAYS[*day as usize]));
            list(&names.collect::<Vec<_>>())
        }
    }
}

/// `a, b and c`.
fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [start @ .., last] => format!("{} and {last}", start.join(", ")),
    }
}

/// When something is due, or was, in words: `today at 9:00`, `Thursday at 9:00`, `31 January at 9:00`.
pub fn moment(at: Timestamp, now: &Zoned) -> String {
    let at = at.to_zoned(now.time_zone().clone());
    let days = now
        .date()
        .until(at.date())
        .map_or(0, |span| span.get_days());
    let day = match days {
        0 => "today".into(),
        1 => "tomorrow".into(),
        -1 => "yesterday".into(),
        -6..=6 => at.strftime("%A").to_string(),
        _ if at.year() == now.year() || days.abs() < 180 => at.strftime("%-d %B").to_string(),
        _ => at.strftime("%-d %B %Y").to_string(),
    };
    format!("{day} at {}", at.strftime("%-H:%M"))
}

/// The same for a single time that the user may change, so that [`When::read`] understands it:
/// `31 January at 9:00`.
pub fn date(at: Timestamp, now: &Zoned) -> String {
    let at = at.to_zoned(now.time_zone().clone());
    let format = match at.year() == now.year() {
        true => "%-d %B at %-H:%M",
        false => "%-d %B %Y at %-H:%M",
    };
    at.strftime(format).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BERLIN: &str = "Europe/Berlin";

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    /// A Tuesday.
    fn now() -> Zoned {
        "2026-12-29T18:53:36+01:00[Europe/Berlin]".parse().unwrap()
    }

    fn times(expression: &str, zone_name: &str, from: &str, to: &str) -> Vec<String> {
        let (cron, zone): (Cron, _) = (expression.parse().unwrap(), zone(zone_name).unwrap());
        let (mut times, mut last) = (Vec::new(), at(from));
        while let Some(next) = cron.next(last, &zone).filter(|next| *next <= at(to)) {
            assert!(next > last, "{expression} stands still at {next}");
            let local = next.to_zoned(zone.clone());
            times.push(local.strftime("%m-%d %H:%M%:z").to_string());
            last = next;
        }
        times
    }

    #[test]
    fn cron_is_what_ahp_says() {
        for (expression, after, expected) in [
            ("0 * * * *", "2026-12-29T18:53:36Z", "2026-12-29T19:00:00Z"),
            ("30 9 * * *", "2026-12-29T09:30:00Z", "2026-12-30T09:30:00Z"),
            (
                "30 9 * * MON-FRI",
                "2027-01-01T10:00:00Z",
                "2027-01-04T09:30:00Z",
            ),
            (
                "0 0 1,15 * *",
                "2026-12-29T00:00:00Z",
                "2027-01-01T00:00:00Z",
            ),
            (
                "*/15 * * * *",
                "2026-12-29T18:53:36Z",
                "2026-12-29T19:00:00Z",
            ),
            (
                "1-30/10 * * * *",
                "2026-12-29T18:12:00Z",
                "2026-12-29T18:21:00Z",
            ),
            // Both 0 and 7 are Sunday, and small letters are fine.
            ("0 5 * * 7", "2026-12-29T00:00:00Z", "2027-01-03T05:00:00Z"),
            (
                "0 5 * jan sat-sun",
                "2026-12-29T00:00:00Z",
                "2027-01-02T05:00:00Z",
            ),
            // If both kinds of days are chosen, one of them is enough.
            (
                "0 0 13 * FRI",
                "2026-12-29T00:00:00Z",
                "2027-01-01T00:00:00Z",
            ),
            (
                "0 0 13 * FRI",
                "2027-01-08T00:00:00Z",
                "2027-01-13T00:00:00Z",
            ),
            ("0 0 29 2 *", "2026-12-29T00:00:00Z", "2028-02-29T00:00:00Z"),
            ("0 0 29 2 *", "2096-03-01T00:00:00Z", "2104-02-29T00:00:00Z"),
        ] {
            let cron: Cron = expression.parse().unwrap();
            let next = cron.next(at(after), &TimeZone::UTC);
            assert_eq!(next, Some(at(expected)), "{expression} after {after}");
        }
        for (wrong, problem) in [
            ("0 9 * *", "five fields"),
            ("0 9 * * * *", "five fields"),
            ("60 * * * *", "`60` isn't a minute"),
            ("0 24 * * *", "`24` isn't an hour"),
            ("0 0 0 * *", "`0` isn't a day of the month"),
            ("0 0 * 13 *", "`13` isn't a month"),
            ("0 0 * * 8", "`8` isn't a day of the week"),
            ("0 0 * * +1", "`+1` isn't"),
            ("0 0 * * MONDAY", "`MONDAY` isn't"),
            ("30-10 * * * *", "goes backwards"),
            ("*/0 * * * *", "has to be 1 or more"),
            ("5/10 * * * *", "needs a range"),
            ("@ * * * *", "`@` isn't"),
            ("? * * * *", "`?` isn't"),
            (", * * * *", "`` isn't"),
        ] {
            let error = wrong.parse::<Cron>().unwrap_err();
            assert!(error.contains(problem), "{wrong}: {error}");
        }
        assert_eq!(
            "0 0 31 2 *"
                .parse::<Cron>()
                .unwrap()
                .next(at("2026-01-01T00:00:00Z"), &TimeZone::UTC),
            None
        );
    }

    /// In Berlin, the clock goes from 2:00 to 3:00 on 28 March 2027, and from 3:00 back to 2:00 on 31
    /// October.
    #[test]
    fn once_a_day_stays_once_a_day_when_the_clock_changes() {
        let spring = |expression| {
            times(
                expression,
                BERLIN,
                "2027-03-27T12:00:00Z",
                "2027-03-29T12:00:00Z",
            )
        };
        let autumn = |expression| {
            times(
                expression,
                BERLIN,
                "2027-10-30T12:00:00Z",
                "2027-11-01T12:00:00Z",
            )
        };
        assert_eq!(
            spring("30 2 * * *"),
            ["03-28 03:30+02:00", "03-29 02:30+02:00"]
        );
        assert_eq!(
            autumn("30 2 * * *"),
            ["10-31 02:30+02:00", "11-01 02:30+01:00"]
        );
        assert_eq!(
            spring("0 9 * * *"),
            ["03-28 09:00+02:00", "03-29 09:00+02:00"]
        );
        // Several times in the hour that's missing become a single one.
        assert_eq!(spring("0 2,3 * * *").len(), 3);
        assert_eq!(autumn("0 2,3 * * *").len(), 4);

        // "Every 2 hours" is at certain times of the day.
        let night = |times: Vec<String>, day: &str| {
            let times = times.into_iter().filter(|it| it.starts_with(day));
            times.take(3).collect::<Vec<_>>()
        };
        assert_eq!(
            night(spring("0 */2 * * *"), "03-28"),
            [
                "03-28 00:00+01:00",
                "03-28 03:00+02:00",
                "03-28 04:00+02:00"
            ]
        );
        assert_eq!(
            night(autumn("0 */2 * * *"), "10-31"),
            [
                "10-31 00:00+02:00",
                "10-31 02:00+02:00",
                "10-31 04:00+01:00"
            ]
        );

        // What comes evenly goes on evenly.
        assert_eq!(spring("0 * * * *").len(), 48);
        assert_eq!(autumn("0 * * * *").len(), 48);
        assert_eq!(autumn("*/20 * * * *").len(), 48 * 3);
        let night = times(
            "30 * * * *",
            BERLIN,
            "2027-10-31T00:00:00Z",
            "2027-10-31T02:00:00Z",
        );
        assert_eq!(night, ["10-31 02:30+02:00", "10-31 02:30+01:00"]);
    }

    #[test]
    fn other_places_change_their_clocks_in_other_ways() {
        // By half an hour.
        let island = times(
            "15 2 * * *",
            "Australia/Lord_Howe",
            "2026-10-02T15:00:00Z",
            "2026-10-04T15:00:00Z",
        );
        assert_eq!(island, ["10-03 02:15+10:30", "10-04 02:45+11:00"]);
        // At midnight, so the day begins at 1:00.
        let cuba = times(
            "30 0 * * *",
            "America/Havana",
            "2026-03-07T06:00:00Z",
            "2026-03-09T06:00:00Z",
        );
        assert_eq!(cuba, ["03-08 01:30-04:00", "03-09 00:30-04:00"]);
        // A whole day was missing.
        let samoa = times(
            "0 9 * * *",
            "Pacific/Apia",
            "2011-12-29T10:00:00Z",
            "2012-01-01T10:00:00Z",
        );
        assert_eq!(
            samoa,
            [
                "12-29 09:00-10:00",
                "12-31 09:00+14:00",
                "01-01 09:00+14:00"
            ]
        );
        let nepal = times(
            "0 9 * * *",
            "Asia/Kathmandu",
            "2026-12-29T00:00:00Z",
            "2026-12-30T00:00:00Z",
        );
        assert_eq!(nepal, ["12-29 09:00+05:45"]);
        assert!(zone("Middle/Earth").is_err());
    }

    /// Goes through some weeks with a change of the clock, and compares with looking at every time.
    #[test]
    fn the_last_time_is_the_one_before_the_next() {
        let expressions = [
            "30 2 * * *",
            "0 * * * *",
            "0 0 * * 0",
            "*/45 1-3 28-31 * *",
            "0 0 29 2 *",
        ];
        for expression in expressions {
            for zone_name in [BERLIN, "America/Havana", "UTC"] {
                let (cron, zone): (Cron, _) =
                    (expression.parse().unwrap(), zone(zone_name).unwrap());
                let start = at("2027-02-20T00:00:00Z");
                let mut now = start;
                let mut last = None;
                while now < at("2027-04-20T00:00:00Z") {
                    let next = cron.next(now, &zone).unwrap();
                    assert_eq!(
                        cron.last(start, now, &zone),
                        last,
                        "{expression} in {zone_name}, {now}"
                    );
                    let soon = now + 100.minutes();
                    if next <= soon {
                        last = Some(next);
                    }
                    now = next.min(soon);
                }
            }
        }
    }

    #[test]
    fn people_and_cron_mean_the_same() {
        for (text, expected, words) in [
            (
                "every 10 minutes",
                &["*/10 * * * *"][..],
                "every 10 minutes",
            ),
            ("Every minute.", &["* * * * *"], "every minute"),
            ("every hour", &["0 * * * *"], "every hour"),
            ("every 2 hours", &["0 */2 * * *"], "every 2 hours"),
            (
                "every 45 min",
                &[
                    "0,45 */3 * * *",
                    "30 1,4,7,10,13,16,19,22 * * *",
                    "15 2,5,8,11,14,17,20,23 * * *",
                ],
                "every 45 minutes",
            ),
            (
                "every 10 minutes from 8:00 to 17:50 on weekdays",
                &["*/10 8-17 * * 1-5"],
                "every 10 minutes from 8:00 to 17:50 on weekdays",
            ),
            (
                "every 30 min from 9:00 to 11:30",
                &["*/30 9-11 * * *"],
                "every 30 minutes from 9:00 to 11:30",
            ),
            (
                "every hour from 8:00 to 18:00 on weekdays",
                &["0 8-18 * * 1-5"],
                "every hour from 8:00 to 18:00 on weekdays",
            ),
            (
                "on weekends every hour from 20:00 to 24:00",
                &["0 20-23 * * 0,6"],
                "every Saturday and Sunday at 20:00, 21:00, 22:00 and 23:00",
            ),
            (
                "every weekday at 9",
                &["0 9 * * 1-5"],
                "every weekday at 9:00",
            ),
            ("weekdays at 9am", &["0 9 * * 1-5"], "every weekday at 9:00"),
            ("daily at 2:30 pm", &["30 14 * * *"], "every day at 14:30"),
            ("at 12am every day", &["0 0 * * *"], "every day at 0:00"),
            (
                "every Monday, Thursday and Sunday at 7:30",
                &["30 7 * * 0,1,4"],
                "every Monday, Thursday and Sunday at 7:30",
            ),
            (
                "every tue and thurs at 9:00, 17:00",
                &["0 9,17 * * 2,4"],
                "every Tuesday and Thursday at 9:00 and 17:00",
            ),
            (
                "every day at 9:00 and 17:30",
                &["0 9 * * *", "30 17 * * *"],
                "every day at 9:00 and 17:30",
            ),
            (
                "every month on the 1st and 22nd at 6:00",
                &["0 6 1,22 * *"],
                "every month on the 1st and 22nd at 6:00",
            ),
            (
                "on the 1st of every month at 7:00",
                &["0 7 1 * *"],
                "every month on the 1st at 7:00",
            ),
            (
                "1st and 15th of each month 7:00",
                &["0 7 1,15 * *"],
                "every month on the 1st and 15th at 7:00",
            ),
            (
                "every Friday 9:00 pm and 0:30",
                &["30 0 * * 5", "0 21 * * 5"],
                "every Friday at 0:30 and 21:00",
            ),
            (
                "every weekday at 8:00, 10:30, 13:00, 15:30 and 18:00",
                &["0 8,13,18 * * 1-5", "30 10,15 * * 1-5"],
                "every 150 minutes from 8:00 to 18:00 on weekdays",
            ),
            (
                "0 */5 * * *",
                &["0 */5 * * *"],
                "every 5 hours from 0:00 to 20:00",
            ),
            (
                "every day at 7:00, 8:30, 10:00, 12:00, 14:00, 16:00 and 18:00",
                &["0 7,10,12,14,16,18 * * *", "30 8 * * *"],
                "0 7,10,12,14,16,18 * * * and 30 8 * * *",
            ),
            (
                "0 9 * * MON-FRI",
                &["0 9 * * MON-FRI"],
                "every weekday at 9:00",
            ),
            // There are no simple words for these.
            ("0 9 13 * 5", &["0 9 13 * 5"], "0 9 13 * 5"),
            ("0 9 1 1 *", &["0 9 1 1 *"], "0 9 1 1 *"),
            (
                "*/10 9 1 * *",
                &["*/10 9 1 * *"],
                "every month on the 1st at 9:00, 9:10, 9:20, 9:30, 9:40 and 9:50",
            ),
        ] {
            let when = When::read(text, &now()).unwrap();
            assert_eq!(when.expressions, expected, "{text}");
            assert_eq!((when.zone.as_str(), when.once), (BERLIN, false), "{text}");
            let all: Vec<&str> = when.expressions.iter().map(String::as_str).collect();
            assert_eq!(super::words(&all), words, "{text}");
            // Whatever it says can be read again and means the same.
            let again = When::read(words, &now()).unwrap();
            for from in [
                "2026-12-29T18:00:00Z",
                "2027-01-01T08:59:00Z",
                "2027-01-03T23:10:00Z",
            ] {
                assert_eq!(again.next(at(from)), when.next(at(from)), "{words}");
            }
        }
    }

    /// The user changes it in a single field, so nothing may be in there that Sepulkit refuses.
    #[test]
    fn whatever_it_says_can_be_read_again() {
        const MINUTES: [&str; 7] = ["0", "0", "30", "*/7", "*/10", "0,45", "1,2,59"];
        const HOURS: [&str; 8] = ["*", "*/2", "*/5", "8-18", "9,17", "0", "1-20/3", "7,8,11"];
        const DAYS: [&str; 6] = ["* * *", "* * *", "* * 1-5", "* * 0,6", "1,15 * *", "13 * 5"];
        let mut seed: u64 = 7;
        let mut below = |end: usize| {
            let next = seed.wrapping_mul(6_364_136_223_846_793_005);
            seed = next.wrapping_add(1);
            (seed >> 33) as usize % end
        };
        let (mut simple, mut others) = (0, 0);
        for _ in 0..400 {
            // Mostly, several belong together because one alone can't say it.
            let mut days = DAYS[below(DAYS.len())];
            let mut expressions = Vec::new();
            for _ in 0..=below(3) {
                let (minute, hour) = (MINUTES[below(MINUTES.len())], HOURS[below(HOURS.len())]);
                expressions.push(format!("{minute} {hour} {days}"));
                if below(4) == 0 {
                    days = DAYS[below(DAYS.len())];
                }
            }
            let texts: Vec<&str> = expressions.iter().map(String::as_str).collect();
            let words = super::words(&texts);
            let again = When::read(&words, &now());
            let again = again.unwrap_or_else(|problem| panic!("{expressions:?}: {problem}"));
            let before = When {
                expressions,
                ..again.clone()
            };
            let mut from = at("2026-12-29T18:00:00Z");
            for _ in 0..8 {
                let next = before.next(from);
                assert_eq!(again.next(from), next, "{before:?}: {words}");
                from = next.unwrap();
            }
            match words.starts_with("every ") {
                true => simple += 1,
                false => others += 1,
            }
        }
        assert!(simple > 50 && others > 50, "{simple} {others}");
    }
    /// `/etc/localtime` can be a copy without a name.
    #[test]
    fn a_time_zone_without_a_name_is_no_reason_to_guess() {
        let now = now().with_time_zone(TimeZone::fixed(jiff::tz::offset(1)));
        let error = When::read("every weekday at 9:00", &now).unwrap_err();
        assert!(error.contains("(Europe/Berlin)"), "{error}");
        let named = When::read("every weekday at 9:00 (Europe/Berlin)", &now).unwrap();
        assert_eq!(named.zone, BERLIN);
        // For these, it doesn't matter.
        assert_eq!(When::read("every 10 minutes", &now).unwrap().zone, "UTC");
        let tomorrow = When::read("tomorrow at 9:00", &now).unwrap();
        let expected = Some(at("2026-12-30T08:00:00Z"));
        assert_eq!(tomorrow.next(now.timestamp()), expected);
    }

    #[test]
    fn a_single_time_is_the_same_everywhere() {
        for (text, expected) in [
            ("in 20 minutes", "2026-12-29T18:14:00Z"),
            ("in 0 minutes", "2026-12-29T17:54:00Z"),
            ("in 1 hour", "2026-12-29T18:54:00Z"),
            ("in 2 days", "2026-12-31T17:54:00Z"),
            ("at 19:00", "2026-12-29T18:00:00Z"),
            ("at 9:00", "2026-12-30T08:00:00Z"),
            ("today at 23:59", "2026-12-29T22:59:00Z"),
            ("tomorrow at 18:00", "2026-12-30T17:00:00Z"),
            ("2027-07-01 at 9:00", "2027-07-01T07:00:00Z"),
            ("2027-07-01 09:00", "2027-07-01T07:00:00Z"),
            ("2027-07-01T09:00:00", "2027-07-01T07:00:00Z"),
            ("2027-07-01T09:00:01Z", "2027-07-01T09:01:00Z"),
            ("2027-07-01T09:00:00-05:00", "2027-07-01T14:00:00Z"),
            (
                "2027-01-31T09:00:00[America/New_York]",
                "2027-01-31T14:00:00Z",
            ),
            (
                "2027-01-31T09:00:00-05:00[!America/New_York]",
                "2027-01-31T14:00:00Z",
            ),
            ("2027-01-31[America/New_York]", "2027-01-31T14:00:00Z"),
            ("tomorrow 18:00", "2026-12-30T17:00:00Z"),
            ("on 31 January 9:30pm", "2027-01-31T20:30:00Z"),
            ("on 31 January at 9:00", "2027-01-31T08:00:00Z"),
            ("31 Dec 2026 at 9pm", "2026-12-31T20:00:00Z"),
        ] {
            let when = When::read(text, &now()).unwrap();
            assert_eq!((when.zone.as_str(), when.once), ("UTC", true), "{text}");
            assert_eq!(when.next(now().timestamp()), Some(at(expected)), "{text}");
        }
        // Between the two 2:30 of that night.
        let night: Zoned = "2027-10-31T01:30:00+02:00[Europe/Berlin]".parse().unwrap();
        let when = When::read("in 2 hours", &night).unwrap();
        assert_eq!(
            when.next(night.timestamp()),
            Some(at("2027-10-31T01:30:00Z"))
        );
    }

    /// What Sepulkit says to this: `every day at 9:00`, or `once: tomorrow at 9:00`.
    fn said(text: &str, now: &Zoned) -> String {
        let when = When::read(text, now).unwrap_or_else(|problem| panic!("{text}: {problem}"));
        let next = when.next(now.timestamp()).unwrap();
        let texts: Vec<&str> = when.expressions.iter().map(String::as_str).collect();
        match when.once {
            true => format!("once: {}", moment(next, now)),
            false => words(&texts),
        }
    }

    #[test]
    fn people_write_times_in_many_ways() {
        for (text, expected) in [
            // Somebody who saw the page for the first time has typed these, and `every 2 days`.
            ("every Monday", "every Monday at 9:00"),
            ("every day", "every day at 9:00"),
            ("daily", "every day at 9:00"),
            ("hourly", "every hour"),
            ("weekly", "every Monday at 9:00"),
            ("every morning", "every day at 9:00"),
            ("tomorrow", "once: tomorrow at 9:00"),
            ("in an hour", "once: today at 19:54"),
            ("at midnight", "once: tomorrow at 0:00"),
            ("weekdays 9am", "every weekday at 9:00"),
            ("January 2 at 9:00", "once: Saturday at 9:00"),
            ("Friday at 17:00", "once: Friday at 17:00"),
            // Only a day.
            ("Mondays", "every Monday at 9:00"),
            (
                "every Monday and Thursday",
                "every Monday and Thursday at 9:00",
            ),
            ("every weekday", "every weekday at 9:00"),
            ("every weekend", "every Saturday and Sunday at 9:00"),
            ("every 1 day", "every day at 9:00"),
            ("Friday", "once: Friday at 9:00"),
            ("31 January", "once: 31 January at 9:00"),
            ("January 31", "once: 31 January at 9:00"),
            ("2027-01-31", "once: 31 January at 9:00"),
            ("every month on the 1st", "every month on the 1st at 9:00"),
            (
                "on the 1st of every month",
                "every month on the 1st at 9:00",
            ),
            (
                "1st, 15th of every month",
                "every month on the 1st and 15th at 9:00",
            ),
            // How often, in one word.
            ("weekly on Friday at 17:00", "every Friday at 17:00"),
            ("weekly on Fridays", "every Friday at 9:00"),
            ("weekly at 8:00", "every Monday at 8:00"),
            ("monthly", "every month on the 1st at 9:00"),
            ("monthly at 8:00", "every month on the 1st at 8:00"),
            ("monthly on the 15", "every month on the 15th at 9:00"),
            (
                "monthly on the 15th at 8:00",
                "every month on the 15th at 8:00",
            ),
            ("hourly from 8:00 to 18:00", "every hour from 8:00 to 18:00"),
            ("at 8:00 daily", "every day at 8:00"),
            // Parts of a day.
            ("every weekday evening", "every weekday at 18:00"),
            ("every Monday morning", "every Monday at 9:00"),
            ("every morning and evening", "every day at 9:00 and 18:00"),
            (
                "every morning, noon, and evening",
                "every day at 9:00, 12:00 and 18:00",
            ),
            ("tomorrow afternoon", "once: tomorrow at 15:00"),
            ("every day at noon", "every day at 12:00"),
            ("every day at midnight", "every day at 0:00"),
            ("every day at noon and midnight", "every 12 hours"),
            ("every day at noon and 6 pm", "every day at 12:00 and 18:00"),
            ("every day at 9:00 and noon", "every day at 9:00 and 12:00"),
            (
                "every hour from noon to midnight",
                "every hour from 12:00 to 23:00",
            ),
            (
                "every hour from 1 pm to 5 pm",
                "every hour from 13:00 to 17:00",
            ),
            (
                "every hour from 8 am to 18:00",
                "every hour from 8:00 to 18:00",
            ),
            (
                "every hour from 7:00 to midnight on Fridays",
                "every hour from 7:00 to 23:00 on Fridays",
            ),
            ("tomorrow at noon", "once: tomorrow at 12:00"),
            // With a time as well, that one counts.
            ("every morning at 7:30", "every day at 7:30"),
            ("every morning at 8", "every day at 8:00"),
            ("every afternoon at 3", "every day at 15:00"),
            ("every afternoon at 12:30", "every day at 12:30"),
            ("every evening at 8", "every day at 20:00"),
            ("every evening at 8:00", "every day at 20:00"),
            ("every evening at 20:00", "every day at 20:00"),
            (
                "every evening at 8 and 10 pm",
                "every day at 20:00 and 22:00",
            ),
            ("at 8 every evening", "every day at 20:00"),
            ("tomorrow evening at 8 pm", "once: tomorrow at 20:00"),
            ("this evening at 8", "once: today at 20:00"),
            // Counted in words.
            ("in one hour", "once: today at 19:54"),
            ("in a minute", "once: today at 18:55"),
            ("in half an hour", "once: today at 19:24"),
            ("in an hour and a half", "once: today at 20:24"),
            ("in a day", "once: tomorrow at 18:54"),
            ("in a week", "once: 5 January at 18:54"),
            ("in 2 weeks", "once: 12 January at 18:54"),
            ("every half hour", "every 30 minutes"),
            ("every half an hour", "every 30 minutes"),
            ("every other hour", "every 2 hours"),
            // The month comes first.
            ("Jan 2nd at 9:00", "once: Saturday at 9:00"),
            ("January 2, 2027 at 9:00", "once: Saturday at 9:00"),
            ("January 2, 2027, at 9:00", "once: Saturday at 9:00"),
            // Without `at`.
            ("every Monday 9 am", "every Monday at 9:00"),
            ("every day 9am and 5:30 pm", "every day at 9:00 and 17:30"),
            ("tomorrow 6pm", "once: tomorrow at 18:00"),
            ("tomorrow 6 pm", "once: tomorrow at 18:00"),
            ("daily 18:00", "every day at 18:00"),
            ("every day noon", "every day at 12:00"),
            ("18:00", "once: tomorrow at 18:00"),
            ("tomorrow 9 o'clock", "once: tomorrow at 9:00"),
            ("every day at 9 o’clock", "every day at 9:00"),
            // Five words, like cron.
            ("31 January 2027 9 am", "once: 31 January at 9:00"),
            ("1st of every month 9am", "every month on the 1st at 9:00"),
            ("  EVERY   Monday  Evening. ", "every Monday at 18:00"),
        ] {
            assert_eq!(said(text, &now()), expected, "{text}");
        }
    }

    /// What repeats needs the consent of the user. So it always has to be right which of the two it is.
    #[test]
    fn a_single_time_stays_a_single_one_however_somebody_says_it() {
        const ONCE: [&str; 11] = [
            "Friday",
            "on Friday",
            "next Fri",
            "this Friday",
            "Thurs",
            "tomorrow",
            "31 January",
            "January 31",
            "January 31, 2027",
            "31 January 2027",
            "2027-01-31",
        ];
        const AGAIN: [&str; 14] = [
            "Fridays",
            "on Fridays",
            "every Friday",
            "each Friday",
            "weekly",
            "weekly on Friday",
            "every week on Friday",
            "every day",
            "daily",
            "weekdays",
            "monthly",
            "monthly on the 15th",
            "every month on the 1st",
            "on the 1st of every month",
        ];
        let times = [
            ("", "9:00"),
            (" at 17:00", "17:00"),
            (", 17:00", "17:00"),
            (" at 5 pm", "17:00"),
            (" 5pm", "17:00"),
            (" 5 o'clock", "5:00"),
            (" at noon", "12:00"),
            (" 0:00", "0:00"),
            (" morning", "9:00"),
            (" afternoon at 3", "15:00"),
            (" evening 8:15", "20:15"),
        ];
        let once = ONCE.iter().map(|day| (day, true));
        for (day, once) in once.chain(AGAIN.iter().map(|day| (day, false))) {
            for (time, expected) in times {
                let text = format!("{day}{time}");
                let when = When::read(&text, &now()).unwrap_or_else(|it| panic!("{text}: {it}"));
                assert_eq!(when.once, once, "{text}");
                let next = when.next(now().timestamp()).unwrap();
                let next = next.to_zoned(now().time_zone().clone());
                assert_eq!(next.strftime("%-H:%M").to_string(), expected, "{text}");
            }
        }
    }

    #[test]
    fn a_single_day_or_time_is_the_next_one() {
        for (now, text, expected) in [
            // On a Friday, before and after its time.
            ("2027-01-01 16:59+01", "Friday at 17:00", "01-01 17:00+01"),
            ("2027-01-01 17:00+01", "Friday at 17:00", "01-08 17:00+01"),
            ("2027-01-01 18:00+01", "this Fri 17:00", "01-08 17:00+01"),
            ("2027-01-01 08:00+01", "Friday", "01-01 09:00+01"),
            ("2027-01-01 08:00+01", "next Friday", "01-08 09:00+01"),
            ("2027-01-01 08:00+01", "next Saturday", "01-02 09:00+01"),
            ("2027-01-01 08:00+01", "Thursday", "01-07 09:00+01"),
            // Around midnight, at the end of a year.
            ("2026-12-31 23:59+01", "at midnight", "01-01 00:00+01"),
            ("2027-01-01 00:00+01", "at midnight", "01-02 00:00+01"),
            ("2026-12-31 23:59+01", "tomorrow", "01-01 09:00+01"),
            ("2026-12-31 23:59+01", "Friday at 0:00", "01-01 00:00+01"),
            ("2026-12-31 23:59+01", "Thursday", "01-07 09:00+01"),
            ("2026-12-31 23:59+01", "January 1", "01-01 09:00+01"),
            ("2026-12-31 08:00+01", "December 31", "12-31 09:00+01"),
            // There's no 2:30 in this night.
            ("2027-03-27 12:00+01", "Sunday at 2:30", "03-28 03:30+02"),
            ("2027-03-27 02:30+01", "in a day", "03-28 03:30+02"),
            ("2027-03-28 01:30+01", "in an hour", "03-28 03:30+02"),
            // And in this one, there are two of them. The first one counts.
            ("2027-10-31 02:29+02", "Sunday at 2:30", "10-31 02:30+02"),
            ("2027-10-31 02:30+02", "Sunday at 2:30", "11-07 02:30+01"),
            ("2027-10-31 02:30+02", "in an hour", "10-31 02:30+01"),
        ] {
            let now: Zoned = format!("{now}[{BERLIN}]").parse().unwrap();
            let when = When::read(text, &now).unwrap();
            assert!(when.once, "{text}");
            let next = when.next(now.timestamp()).unwrap();
            let next = next.to_zoned(now.time_zone().clone());
            let next = next.strftime("%m-%d %H:%M%:::z").to_string();
            assert_eq!(next, expected, "{text} at {now}");
        }
    }

    /// The page and the command line show single times like this, and people write it into the field.
    #[test]
    fn every_moment_of_the_next_year_can_be_read_again() {
        for now in [
            "2026-12-29T18:53:36+01:00[Europe/Berlin]",
            "2027-10-31T02:15:00+02:00[Europe/Berlin]",
            "2027-12-31T23:59:59+01:00[Europe/Berlin]",
            "2028-02-28T00:00:00-05:00[America/New_York]",
        ] {
            let now: Zoned = now.parse().unwrap();
            for day in now.date().series(1.day()).take(365) {
                for (hour, minute) in [(0, 0), (2, 30), (9, 5), (18, 54), (23, 59)] {
                    let at = day.at(hour, minute, 0, 0);
                    let at = at.to_zoned(now.time_zone().clone()).unwrap().timestamp();
                    if at <= now.timestamp() {
                        continue;
                    }
                    let text = moment(at, &now);
                    let when = When::read(&text, &now).unwrap_or_else(|it| panic!("{text}: {it}"));
                    let is = (when.once, when.next(now.timestamp()));
                    assert_eq!(is, (true, Some(at)), "{text} at {now}");
                }
            }
        }
    }

    /// Nobody needs to know which part of what Sepulkit says is only an explanation.
    #[test]
    fn what_stands_behind_the_times_counts_too() {
        for (text, zone, once, expected) in [
            (
                "every 2 minutes, until it has run once",
                BERLIN,
                true,
                "2026-12-29T17:54:00Z",
            ),
            (
                "Every day at 9:00 (Asia/Tokyo).",
                "Asia/Tokyo",
                false,
                "2026-12-30T00:00:00Z",
            ),
            (
                "0 9 * * * ( Asia/Tokyo ) Until it has run once",
                "Asia/Tokyo",
                true,
                "2026-12-30T00:00:00Z",
            ),
            (
                "tomorrow at 9:00 (America/New_York)",
                "UTC",
                true,
                "2026-12-30T14:00:00Z",
            ),
        ] {
            let when = When::read(text, &now()).unwrap();
            assert_eq!((when.zone.as_str(), when.once), (zone, once), "{text}");
            assert_eq!(when.next(now().timestamp()), Some(at(expected)), "{text}");
        }
        for time in ["2026-12-31T08:00:00Z", "2027-10-05T08:00:00Z"] {
            let when = When::read(&date(at(time), &now()), &now()).unwrap();
            assert_eq!(when.next(now().timestamp()), Some(at(time)));
        }
    }

    #[test]
    fn whoever_writes_something_else_hears_what_works() {
        for (text, problem) in [
            ("", "for example"),
            ("until it has run once", "for example"),
            (
                "every day at 9:00 (Middle/Earth)",
                "time zone \"Middle/Earth\"",
            ),
            ("every day (at) 9:00", "every weekday at 9:00"),
            ("sometimes", "every weekday at 9:00"),
            ("every day at", "every weekday at 9:00"),
            ("every day at noonish", "every weekday at 9:00"),
            ("every day at 25:00", "every weekday at 9:00"),
            ("every day at 1000000000", "every weekday at 9:00"),
            ("every day at 9:5", "every weekday at 9:00"),
            // A number that could be a day, an hour or a year.
            ("tomorrow 18", "every weekday at 9:00"),
            ("every evening 8", "every weekday at 9:00"),
            ("tomorrow evening at 8: 30", "every weekday at 9:00"),
            ("monthly 8", "every weekday at 9:00"),
            ("on the 1st of every month 8", "every weekday at 9:00"),
            ("January 2 18", "every weekday at 9:00"),
            ("2027-01-31T18", "every weekday at 9:00"),
            // Once, or again and again?
            ("Monday and Thursday at 9:00", "every weekday at 9:00"),
            ("next Fridays", "every weekday at 9:00"),
            ("Friday evenings", "every weekday at 9:00"),
            ("today", "`today` needs a time"),
            ("tonight at 10", "Which hour do you mean by `tonight`?"),
            ("every night", "Which hour do you mean by `night`?"),
            ("nightly", "Which hour do you mean by `nightly`?"),
            ("every morning at 18:00", "`18:00` isn't in the morning"),
            ("every morning at noon", "every weekday at 9:00"),
            ("tomorrow evening at 8 am", "`8am` isn't in the evening"),
            // Noon, or midnight?
            ("every evening at 12", "`12` isn't in the evening"),
            ("every morning at 12:30", "`12:30` isn't in the morning"),
            ("every 2 days", "can't count days or weeks"),
            ("every other day at 9:00", "can't count days or weeks"),
            ("every other morning", "can't count days or weeks"),
            ("every 3 weeks", "can't count days or weeks"),
            ("every other Monday", "can't count days or weeks"),
            ("every second Friday", "can't count days or weeks"),
            // In the morning, or in the evening?
            ("every day at 9 and 10 pm", "am or pm"),
            ("every hour from 1 to 5 pm", "am or pm"),
            ("every hour from 9 am to 5", "am or pm"),
            ("every 30 minutes from 8 to 10 pm", "am or pm"),
            ("every hour from 8 to midnight", "am or pm"),
            ("every day at noon and 3", "am or pm"),
            ("every day at 12 and midnight", "am or pm"),
            // At the start of that day, or at its end?
            ("31 December at midnight", "the start or the end"),
            ("tomorrow at midnight", "the start or the end"),
            ("Friday at midnight", "the start or the end"),
            ("today at midnight", "the start or the end"),
            ("every Friday at noon and midnight", "the start or the end"),
            ("weekly at midnight", "the start or the end"),
            (
                "on the 1st of every month at midnight",
                "the start or the end",
            ),
            ("sometimes at midnight", "every weekday at 9:00"),
            (
                "2027-01-31T09:00:00[Middle/Earth]",
                "time zone \"Middle/Earth\"",
            ),
            ("every 0 hours from 8:00 to 9:00", "doesn't fit"),
            ("0 9 * * 1 and 3", "every weekday at 9:00"),
            ("0 9 * * 1 and 0 9 31 2 *", "`0 9 31 2 *` never comes"),
            (
                "every 7 minutes",
                "Take `every 6 minutes` or `every 8 minutes`",
            ),
            ("every 5 hours", "Take `every 4 hours` or `every 6 hours`"),
            ("every 0 minutes", "Take `every minute`"),
            ("every 99999999 hours", "doesn't fit"),
            ("every hour from 18:00 to 8:00", "after the start"),
            ("today at 9:00", "over already"),
            ("this morning", "over already"),
            ("this afternoon at 5", "over already"),
            ("this evening", "over already"),
            ("2028-01-01 at 9:00", "more than a year"),
            ("in 99999999999999999999 minutes", "every weekday at 9:00"),
            ("in 999999999999 hours", "every weekday at 9:00"),
            ("0 0 31 2 *", "never comes"),
            ("0 9 * * 9", "isn't a day of the week"),
        ] {
            let error = When::read(text, &now()).unwrap_err();
            assert!(error.contains(problem), "{text}: {error}");
            // Whatever it recommends works, as long as the day isn't over.
            let morning = "2026-12-29T06:00:00+01:00[Europe/Berlin]".parse().unwrap();
            let quoted = error.split('`').skip(1).step_by(2);
            for example in quoted.filter(|quoted| !text.contains(quoted)) {
                assert!(When::read(example, &morning).is_ok(), "{text}: {example}");
            }
        }
    }

    #[test]
    fn a_moment_says_which_day_it_is() {
        for (time, expected) in [
            ("2026-12-29T19:00:00Z", "today at 20:00"),
            ("2026-12-29T23:30:00Z", "tomorrow at 0:30"),
            ("2026-12-28T08:05:00Z", "yesterday at 9:05"),
            ("2026-12-26T08:00:00Z", "Saturday at 9:00"),
            ("2027-01-04T08:00:00Z", "Monday at 9:00"),
            ("2027-01-05T08:00:00Z", "5 January at 9:00"),
            ("2027-10-05T08:00:00Z", "5 October 2027 at 10:00"),
        ] {
            assert_eq!(moment(at(time), &now()), expected);
        }
    }
}
