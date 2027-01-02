//! The list of sessions on a phone.
//!
//! People look at it to see what needs them. So that comes first, then what's still going on, and
//! then what's new. Everything else follows, the latest first.
//!
//! What an agent has started is below its own session, as in the desktop app. But what needs the user also has a row at
//! the top, because nobody should have to look for it.
//!
//! An automation can have a new session for each of its runs. Nobody could see anything else if each of
//! them had a row, so those that are over share one.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    time::Instant,
};

use ahp_types::common::Uri;
use jiff::{Timestamp, Zoned};
use sepulkit_desktop::{
    automations,
    host::Host,
    key::{HostId, SessionKey},
    mentions::{Mentions, Place},
    sessions::{self, Background, Entry, Family, Row, Shared, Wish, families, shared_starts},
    several::LEFT_OVER,
};
use sepulkit_link::extension::SaidBy;
use sepulkit_text::find::excerpt;

use crate::{
    desk::Desk,
    message::{
        self, Below, InBackground, InRuns, List, Mention, Runs, Section, Session, Spot, State,
    },
    rows::Text,
};

/// How many letters of what somebody has said the list shows. On most phones, that's two or three lines.
const EXCERPT: usize = 110;

/// What the user wants to see.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub search: String,
    /// How many of those that don't need the user.
    pub most: usize,
    /// Only what they've put away.
    pub is_archive: bool,
    /// See [`Runs::key`].
    pub open_runs: Vec<String>,
    /// The sessions of which they want to see what's below them.
    pub open: HashSet<SessionKey>,
    /// See [`Order::List`](message::Order::List).
    pub full: Vec<String>,
}

impl Default for Wanted {
    fn default() -> Self {
        Self {
            search: String::new(),
            most: 50,
            is_archive: false,
            open_runs: Vec::new(),
            open: HashSet::new(),
            full: Vec::new(),
        }
    }
}

fn section(entry: &Entry) -> Section {
    use sessions::State;
    match entry.state {
        State::Asks => Section::NeedsYou,
        State::Failed if !entry.is_read && !entry.is_archived => Section::NeedsYou,
        State::Works => Section::Working,
        State::New if !entry.is_archived => Section::New,
        _ => Section::Rest,
    }
}

/// How many prompts for it are still on this phone.
fn unsent(entry: &Entry, desks: &[&Desk]) -> usize {
    let desk = desks.iter().find(|desk| desk.session == entry.key);
    desk.map_or(0, |desk| desk.outbox.slow(None).count())
}

fn in_background(background: Background) -> InBackground {
    match background {
        Background::Nothing => InBackground::Nothing,
        Background::Runs => InBackground::Runs,
        Background::HasEnded => InBackground::HasEnded,
    }
}

impl From<sessions::State> for State {
    fn from(state: sessions::State) -> Self {
        match state {
            sessions::State::Asks => Self::Asks,
            sessions::State::Works => Self::Works,
            sessions::State::Failed => Self::Failed,
            sessions::State::New => Self::New,
            sessions::State::Quiet => Self::Quiet,
            sessions::State::Damaged => Self::Damaged,
        }
    }
}

/// A row that's alone.
fn show(entry: &Entry, host: &Host, desks: &[&Desk], now: Instant) -> Session {
    let project = Some(&entry.project.name).filter(|name| !name.is_empty());
    Session {
        key: entry.key.clone(),
        title: entry.title.clone(),
        short: None,
        from: starter(entry),
        level: 0,
        below: None,
        section: section(entry),
        state: entry.state.into(),
        project: project.cloned(),
        place: host.place().unwrap_or_default().to_owned(),
        is_there: host.is_there(now),
        activity: entry.activity.clone(),
        unsent: unsent(entry, desks),
        is_read: entry.is_read,
        is_archived: entry.is_archived,
        background: in_background(entry.background),
        changed: entry.changed.as_millisecond(),
        started: entry.started.as_millisecond(),
        damage: entry.damage.clone(),
        is_run: entry.only_run,
        result: automations::result(host, entry),
        runs: None,
        in_runs: None,
    }
}

/// What the session is called whose agent has started this one.
fn starter(entry: &Entry) -> Option<String> {
    let starter = entry.starter.as_ref()?;
    Some(match starter.title.trim() {
        "" => "another session".to_owned(),
        title => title.to_owned(),
    })
}

/// Whether it has a row of its own, also if it's below another one: it needs the user, or they have written to it.
fn stands_alone(entry: &Entry, desks: &[&Desk]) -> bool {
    section(entry) == Section::NeedsYou || unsent(entry, desks) > 0
}

/// Why several sessions share a row, and its key.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Shares {
    Runs(String),
    /// They're left over from deleted sessions.
    LeftOver(String),
}

impl Shares {
    /// One that asks or is still at work has a row of its own, because it's what the user looks for. So does one that
    /// they have written to. `known` are all sessions of the device.
    fn of(family: &Family, known: &HashSet<&SessionKey>, desks: &[&Desk]) -> Option<Self> {
        let top = family.top();
        // Two hosts can have automations with the same name.
        let host = top.key.host.name();
        let is_over = !top.is_busy() && top.state != sessions::State::Damaged;
        if !is_over || unsent(top, desks) > 0 {
            return None;
        }
        if let Some(automation) = top.automation.as_ref().filter(|_| top.only_run) {
            return Some(Self::Runs(format!("{host} {automation}")));
        }
        let is_left_over = top.is_lost(known) && !stands_alone(top, desks);
        let is_still = family.all().all(|entry| !entry.is_busy());
        (is_left_over && is_still).then(|| Self::LeftOver(format!("{host} left over")))
    }
}

/// What's in one row: a session with everything below it, or several of them that share it.
struct Line<'a> {
    host: &'a Host,
    shares: Option<Shares>,
    /// The latest comes first. There's always one.
    families: Vec<Family<'a>>,
}

/// Finds out what shares a row on this device. They aren't in any order yet.
fn lines<'a>(host: &'a Host, is_wanted: impl Fn(&Entry) -> bool, desks: &[&Desk]) -> Vec<Line<'a>> {
    let all: Vec<&Entry> = host.sessions.iter().collect();
    let known: HashSet<&SessionKey> = all.iter().map(|entry| &entry.key).collect();
    let mut lines: Vec<Line> = Vec::new();
    let mut shared: HashMap<Shares, usize> = HashMap::new();
    for family in families(&all, is_wanted) {
        let below = family.all().skip(1);
        let alone = below.filter(|entry| stands_alone(entry, desks));
        lines.extend(alone.map(|entry| Line {
            host,
            shares: None,
            families: vec![Family::alone(entry)],
        }));
        let (shares, next) = (Shares::of(&family, &known, desks), lines.len());
        let line = shares.clone().map(|it| *shared.entry(it).or_insert(next));
        match lines.get_mut(line.unwrap_or(next)) {
            Some(line) => line.families.push(family),
            None => lines.push(Line {
                host,
                shares,
                families: vec![family],
            }),
        }
    }
    lines
}

impl<'a> Line<'a> {
    fn tops(&self) -> impl Iterator<Item = &'a Entry> {
        self.families.iter().map(Family::top)
    }

    /// The one that the user needs most, and of several, the latest.
    fn first(&self) -> &'a Entry {
        let first = self.tops().min_by_key(|entry| section(entry));
        first.unwrap_or(self.families[0].top())
    }

    /// Those that this row is there for. What's below it and stands alone has another one.
    fn members(&self, desks: &[&Desk]) -> impl Iterator<Item = &'a Entry> {
        self.families.iter().flat_map(|family| {
            let below = family.all().skip(1);
            let below = below.filter(|entry| !stands_alone(entry, desks));
            [family.top()].into_iter().chain(below)
        })
    }

    /// Its part of the list, and its place in there. The latest comes first.
    fn place(&self, desks: &[&Desk]) -> (Section, Timestamp) {
        let part = self.members(desks).map(section).min();
        let part = part.unwrap_or(Section::Rest);
        let at = match part {
            // The one that has waited for the shortest time is what the user is thinking of.
            Section::NeedsYou | Section::New => {
                let urgent = self.members(desks).filter(|entry| section(entry) == part);
                urgent.map(|entry| entry.changed).max()
            }
            // They keep their places while their agents work.
            Section::Unsent | Section::Working | Section::Rest => {
                self.families.iter().map(Family::moved).max()
            }
        };
        (part, at.unwrap_or_default())
    }

    /// Its row, and those below it that the user wants to see.
    fn show(&self, part: Section, wanted: &Wanted, desks: &[&Desk], now: Instant) -> Vec<Session> {
        let mut shared = Shared::new();
        let (Some(shares), [_, _, ..]) = (&self.shares, &self.families[..]) else {
            let alone = self.families.iter();
            let alone = alone.flat_map(|it| it.members(0, &wanted.open, &mut shared));
            let alone = alone.filter_map(|it| self.member(it, desks, now));
            return alone
                .map(|row| Session {
                    section: part,
                    ..row
                })
                .collect();
        };
        let (key, are_left_over) = match shares {
            Shares::Runs(key) => (key.clone(), false),
            Shares::LeftOver(key) => (key.clone(), true),
        };
        let first = self.first();
        let name = match are_left_over {
            true => LEFT_OVER.to_owned(),
            false => automations::name(self.host, first),
        };
        let all = || self.families.iter().flat_map(Family::all);
        let below = self.families.iter().flat_map(|it| it.all().skip(1));
        let runs = Runs {
            is_open: wanted.open_runs.contains(&key),
            key,
            are_left_over,
            all: uris(self.tops()),
            below: uris(below),
            new: all().filter(|entry| entry.is_news()).count(),
            going_on: all()
                .filter(|entry| !automations::is_at_rest(self.host, entry))
                .count(),
        };
        let mut each = Vec::new();
        if runs.is_open {
            if are_left_over {
                shared.extend(shared_starts(self.tops()));
            }
            let members = self.families.iter();
            let members = members.flat_map(|it| it.members(1, &wanted.open, &mut shared));
            each.extend(members.filter_map(|member| {
                let (key, is_top) = (member.key.clone(), member.level == 1);
                let row = self.member(member, desks, now)?;
                let from = self.host.sessions.get(&key.session).and_then(starter);
                Some(Session {
                    // Kotlin draws one part of the list after the other, and it belongs to this row.
                    section: part,
                    in_runs: (is_top && !are_left_over).then_some(match row.title == name {
                        true => InRuns::Result,
                        false => InRuns::Title,
                    }),
                    from: from.filter(|_| is_top && are_left_over),
                    ..row
                })
            }));
        }
        let background = self.tops().map(|entry| entry.background).max();
        let row = show(first, self.host, desks, now);
        let row = Session {
            title: name,
            from: None,
            section: part,
            project: row.project.filter(|_| !are_left_over),
            result: row.result.filter(|_| !are_left_over),
            background: in_background(background.unwrap_or_default()),
            runs: Some(runs),
            ..row
        };
        [row].into_iter().chain(each).collect()
    }

    fn member(&self, member: sessions::Member, desks: &[&Desk], now: Instant) -> Option<Session> {
        let find = |key: &SessionKey| self.host.sessions.get(&key.session);
        let entry = find(&member.key)?;
        let hidden = member.hidden().iter().filter_map(find);
        let hidden = hidden.filter(|entry| !stands_alone(entry, desks));
        let need = hidden.filter(|entry| entry.needs_attention());
        let need = need.min_by_key(|entry| entry.rank());
        let short = member.shared.as_deref();
        let short = short.and_then(|shared| entry.title.strip_prefix(shared));
        let row = show(entry, self.host, desks, now);
        Some(Session {
            short: short.map(|rest| format!("… {rest}")),
            from: row.from.clone().filter(|_| member.level == 0),
            level: member.level,
            below: member.below.as_ref().map(|below| Below {
                all: below.all.iter().map(|key| key.session.clone()).collect(),
                state: need.map(|entry| entry.state.into()),
                is_open: below.is_open,
            }),
            ..row
        })
    }
}

fn uris<'a>(entries: impl Iterator<Item = &'a Entry>) -> Vec<Uri> {
    entries.map(|entry| entry.key.session.clone()).collect()
}

/// What the user has written for a session that isn't in the list: its device doesn't know it yet, or
/// somebody has deleted it. Or the phone has forgotten all sessions from there, because it was away
/// for so long. Nobody would find it otherwise.
fn show_unsent(desk: &Desk, host: &Host, is_forgotten: bool, now: Instant) -> Option<Session> {
    let sessions = &host.sessions;
    // Without a connection, this is what the phone remembers of them, if anything.
    let has_list = is_forgotten || sessions.is_complete || sessions.iter().next().is_some();
    let is_missing = || has_list && sessions.get(&desk.session.session).is_none();
    if desk.is_empty() || desk.start.is_none() && !is_missing() {
        return None;
    }
    let folder = desk.start.as_ref().and_then(|start| start.folder.as_ref());
    Some(Session {
        key: desk.session.clone(),
        title: desk.line(),
        short: None,
        from: None,
        level: 0,
        below: None,
        section: Section::Unsent,
        state: match desk.outbox.is_empty() {
            true => State::Draft,
            false => State::Waits,
        },
        project: folder.map(|folder| folder.name().to_owned()),
        place: host.place().unwrap_or_default().to_owned(),
        is_there: host.is_there(now),
        activity: None,
        unsent: desk.outbox.slow(None).count(),
        is_read: true,
        is_archived: false,
        background: InBackground::Nothing,
        changed: 0,
        started: 0,
        damage: None,
        is_run: false,
        result: None,
        runs: None,
        in_runs: None,
    })
}

/// Puts the sessions of all hosts into one list, with those that are only on this phone so far. The phone
/// doesn't keep what's on the `forgotten` ones, see [`Host::is_forgotten`](crate::message::Host). If the user
/// looks for something, `mentions` knows what was said about that.
pub fn arrange(
    hosts: &[Host],
    desks: &[&Desk],
    wanted: &Wanted,
    mentions: &Mentions,
    forgotten: &[&HostId],
    now: Instant,
) -> List {
    let is_searching = !wanted.search.trim().is_empty();
    let mut list = match is_searching {
        true => search(hosts, desks, wanted, mentions, now),
        false => List {
            sessions: browse(hosts, desks, wanted, forgotten, now),
            ..List::default()
        },
    };
    let urgent = match is_searching {
        true => 0,
        false => {
            let sessions = &list.sessions;
            sessions.partition_point(|it| it.section != Section::Rest)
        }
    };
    list.more += list.sessions.len().saturating_sub(urgent + wanted.most);
    list.sessions.truncate(urgent + wanted.most);
    let all = hosts.iter().flat_map(|host| host.sessions.iter());
    List {
        archived: all.filter(|entry| entry.is_archived).count(),
        // From a device that isn't there, nothing comes at the moment.
        is_coming: hosts
            .iter()
            .any(|host| !host.sessions.is_complete && host.is_there(now)),
        ..list
    }
}

/// What's there while the user doesn't look for anything.
fn browse(
    hosts: &[Host],
    desks: &[&Desk],
    wanted: &Wanted,
    forgotten: &[&HostId],
    now: Instant,
) -> Vec<Session> {
    let is_wanted = |entry: &Entry| match wanted.is_archive {
        true => entry.is_archived,
        false => !entry.is_archived || entry.is_busy(),
    };
    let all = hosts.iter().flat_map(|host| lines(host, is_wanted, desks));
    let all = all.map(|line| (line.place(desks), line));
    let mut all: Vec<_> = all.collect();
    all.sort_by_cached_key(|((part, at), line)| {
        (*part, Reverse(*at), Reverse(line.first().key.clone()))
    });
    let new = desks.iter().filter(|_| !wanted.is_archive);
    let new = new.filter_map(|desk| {
        let host = hosts.iter().find(|host| host.id == desk.session.host)?;
        show_unsent(desk, host, forgotten.contains(&&host.id), now)
    });
    let shown = all.iter();
    let shown = shown.flat_map(|((part, _), line)| line.show(*part, wanted, desks, now));
    new.chain(shown).collect()
}

/// The sessions with all of these words in their title, the latest first, and then those in which somebody has
/// said them. The desktop app decides that.
fn search(
    hosts: &[Host],
    desks: &[&Desk],
    wanted: &Wanted,
    mentions: &Mentions,
    now: Instant,
) -> List {
    let wish = Wish {
        search: wanted.search.clone(),
        full: wanted.full.iter().cloned().collect(),
        ..Wish::default()
    };
    let find = |key: &SessionKey| {
        let host = hosts.iter().find(|host| host.id == key.host)?;
        Some((host.sessions.get(&key.session)?, host))
    };
    let entries = hosts.iter().flat_map(|host| host.sessions.iter());
    let mut rows = sessions::arrange(entries, &wish, &Zoned::now());
    mentions.add_to(&mut rows, &wish, |key| Some(find(key)?.0));
    let mut list = List {
        is_looking: !mentions.is_known(),
        ..List::default()
    };
    for row in rows {
        let last = list.mentions.last_mut();
        match (row, last) {
            (Row::Session(member) | Row::Run(member), _) => {
                let found = find(&member.key);
                let found = found.map(|(entry, host)| show(entry, host, desks, now));
                list.sessions.extend(found);
            }
            (Row::Said(title), _) => list.mentions.push(message::Mentions {
                title: title.into(),
                ..message::Mentions::default()
            }),
            (Row::Place(key, place), Some(last)) => {
                let found = find(&key);
                let found = found
                    .and_then(|(entry, host)| show_mention(entry, host, &place, mentions, now));
                last.all.extend(found);
            }
            (Row::More { key, count }, Some(last)) => (last.key, last.more) = (key, count),
            (Row::More { count, .. }, None) => list.more = count,
            (
                Row::Missing {
                    rest: rest @ 1.., ..
                },
                _,
            ) => {
                list.gaps
                    .push(format!("{rest} more. Another word makes it fewer."));
            }
            _ => {}
        }
    }
    list.gaps.extend(hosts.iter().filter_map(|host| {
        let name = host.place().unwrap_or_default();
        mentions.gap(&host.id, Some(name), host.is_there(now), now)
    }));
    list
}

fn show_mention(
    entry: &Entry,
    host: &Host,
    place: &Place,
    mentions: &Mentions,
    now: Instant,
) -> Option<Mention> {
    // The part of the list says whether it's from the user.
    let label = match (place.by, place.is_from_sub_agent) {
        (SaidBy::User | SaidBy::Agent, false) | (SaidBy::User, true) => "",
        (SaidBy::Other, false) => "Prompt: ",
        (SaidBy::Other | SaidBy::Agent, true) => "Sub-agent: ",
    };
    let shown = excerpt(&place.text, mentions.words()?, EXCERPT);
    let hits = shown.hits.iter();
    let hits: Vec<_> = hits
        .map(|hit| hit.start + label.len()..hit.end + label.len())
        .collect();
    let project = Some(&entry.project.name).filter(|name| !name.is_empty());
    Some(Mention {
        session: entry.key.clone(),
        title: entry.title.clone(),
        project: project.cloned(),
        place: host.place().unwrap_or_default().to_owned(),
        is_there: host.is_there(now),
        is_archived: entry.is_archived,
        at: place.at.as_millisecond(),
        is_own: place.by == SaidBy::User,
        text: Text::with_hits(format!("{label}{}", shown.text), &hits),
        spot: Spot {
            chat: Some(place.chat.clone()).filter(|chat| *chat != entry.key.chat()),
            turn: place.turn.clone(),
            part: place.part.clone(),
            words: mentions.text()?.to_owned(),
        },
    })
}

#[cfg(test)]
mod tests {
    use ahp_types::state::SessionSummary;
    use sepulkit_desktop::{
        host::Device,
        link::{Link, Update},
    };
    use sepulkit_link::devices::Rights;
    use serde_json::{Value, json};

    use super::*;

    const IDLE: u32 = 1;
    const FAILED: u32 = 2;
    const WORKS: u32 = 8;
    const ASKS: u32 = 24;
    const READ: u32 = 32;
    const ARCHIVED: u32 = 64;

    fn session(id: &str, status: u32, hour: u32) -> Value {
        let at = format!("2026-06-10T{hour:02}:00:00Z");
        json!({
            "resource": format!("ahp-session:/{id}"), "title": id, "status": status,
            "provider": "sepulkit", "createdAt": at, "modifiedAt": at,
        })
    }

    /// A session that an automation has made for a run. The user hasn't done anything there.
    fn run(id: &str, status: u32, hour: u32, automation: &str) -> Value {
        let mut run = session(id, status, hour);
        run["title"] = automation.into();
        run["origin"] = json!({
            "kind": "automation", "run": format!("ahp-automation-run:/{id}"),
            "automation": format!("ahp-automation:/{automation}"),
        });
        run["_meta"] = json!({ "sepulkit": { "onlyRun": true } });
        run
    }

    fn host(id: HostId, sessions: Vec<Value>) -> Host {
        let device = Device {
            name: "server".into(),
            rights: Rights::Full,
            seen: None,
            is_paired: true,
            address: None,
        };
        let mut host = Host::there(id, Link::to_nowhere(), device);
        let sessions = sessions.into_iter();
        let sessions = sessions.map(|it| serde_json::from_value::<SessionSummary>(it).unwrap());
        host.take(Update::Sessions(sessions.collect()));
        host
    }

    /// The part of the list, the session that a tap leads to, and those that share the row with it. The
    /// rows of single runs begin with a line. Those below another one begin with dots. That one has `>2` if they're
    /// closed, and otherwise `v2`, with what the user needs most in there.
    fn rows(hosts: &[Host], wanted: &Wanted) -> Vec<String> {
        let list = arrange(
            hosts,
            &[],
            wanted,
            &Mentions::default(),
            &[],
            Instant::now(),
        );
        let rows = list.sessions.iter().map(|it| {
            let id = |uri: &str| uri.trim_start_matches("ahp-session:/").to_owned();
            let level = ". ".repeat(it.level);
            let mut row = format!("{level}{:?} {}", it.section, id(&it.key.session));
            if let Some(from) = &it.from {
                row.push_str(&format!(" from {from}"));
            }
            if let Some(below) = &it.below {
                let sign = if below.is_open { "v" } else { ">" };
                let need = below.state.map(|state| format!(" {state:?}"));
                let need = need.unwrap_or_default();
                row.push_str(&format!(" {sign}{}{need}", below.all.len()));
            }
            match (&it.runs, it.in_runs) {
                (Some(runs), _) => {
                    let all: Vec<_> = runs.all.iter().map(|it| id(it)).collect();
                    format!("{row} ({}; {} new)", all.join(" "), runs.new)
                }
                (None, Some(_)) => format!("- {row}"),
                (None, None) => row,
            }
        });
        rows.collect()
    }

    #[test]
    fn runs_that_are_over_share_a_row() {
        let mut host = host(
            HostId::here(),
            vec![
                run("a1", IDLE | READ, 1, "a"),
                run("a2", FAILED, 2, "a"),
                run("a3", IDLE, 3, "a"),
                session("mine", IDLE, 4),
                run("a5", IDLE, 5, "a"),
                run("b", IDLE, 6, "b"),
                run("a7", WORKS, 7, "a"),
                run("a8", ASKS, 8, "a"),
                run("a9", IDLE | READ | ARCHIVED, 9, "a"),
            ],
        );
        let all = Wanted::default();
        let shown = |host: &Host, wanted: &Wanted| rows(std::slice::from_ref(host), wanted);
        // Whatever asks or is at work isn't hidden behind the others, and one alone is like any session.
        let expected = [
            "NeedsYou a8",
            "NeedsYou a2 (a5 a3 a2 a1; 3 new)",
            "Working a7",
            "New b",
            "New mine",
        ];
        assert_eq!(shown(&host, &all), expected);

        // Once the user has seen what has failed, it's about what's new, and then about the last one.
        host.mark_read("ahp-session:/a2");
        assert_eq!(
            shown(&host, &all)[2..],
            ["New b", "New a5 (a5 a3 a2 a1; 2 new)", "New mine"]
        );
        host.mark_read("ahp-session:/a5");
        assert_eq!(
            shown(&host, &all)[2..],
            ["New b", "New mine", "New a3 (a5 a3 a2 a1; 1 new)"]
        );
        host.mark_read("ahp-session:/a3");
        assert_eq!(shown(&host, &all)[4..], ["Rest a5 (a5 a3 a2 a1; 0 new)"]);

        // Whoever looks for something wants to find each of them.
        let search = Wanted {
            search: "a".into(),
            ..Wanted::default()
        };
        assert_eq!(
            shown(&host, &search).len(),
            7,
            "{:?}",
            shown(&host, &search)
        );
    }

    #[test]
    fn the_user_can_see_each_run() {
        let runs = |id| {
            let all = [("a1", FAILED, 1), ("a2", IDLE | READ, 2), ("a3", IDLE, 3)];
            let all = all.map(|(name, status, hour)| run(name, status, hour, "a"));
            host(id, all.into())
        };
        // Both computers have an automation with this name.
        let mut hosts = [runs(HostId::here()), runs(HostId::nobody())];
        let closed = "NeedsYou a1 (a3 a2 a1; 2 new)";
        assert_eq!(rows(&hosts, &Wanted::default()), [closed, closed]);
        let list = arrange(
            &hosts,
            &[],
            &Wanted::default(),
            &Mentions::default(),
            &[],
            Instant::now(),
        );
        let open = Wanted {
            open_runs: vec![list.sessions[0].runs.clone().unwrap().key],
            ..Wanted::default()
        };
        // They stay in the part where their row is, although only one of them has failed.
        let each = ["- . NeedsYou a3", "- . NeedsYou a2", "- . NeedsYou a1"];
        let expected = [&[closed][..], &each, &[closed]].concat();
        assert_eq!(rows(&hosts, &open), expected);

        // What isn't new can fill the list, too.
        for host in &mut hosts {
            for run in ["a1", "a3"] {
                host.mark_read(&format!("ahp-session:/{run}"));
            }
        }
        let few = Wanted { most: 3, ..open };
        let closed = "Rest a3 (a3 a2 a1; 0 new)";
        assert_eq!(rows(&hosts, &few), [closed, "- . Rest a3", "- . Rest a2"]);
        let list = arrange(&hosts, &[], &few, &Mentions::default(), &[], Instant::now());
        assert_eq!(list.more, 2);
    }

    fn automation(runs: &[Value]) -> Update {
        let at = "2026-06-10T03:00:00Z";
        let automations = json!({ "entries": [{
            "resource": "ahp-automation:/a", "operations": [], "runs": runs,
            "createdAt": at, "modifiedAt": at,
            "definition": {
                "title": "a", "enabled": true, "triggers": [], "session": {},
                "message": { "text": "Look", "origin": { "kind": "automation" } },
            },
        }] });
        Update::Automations(serde_json::from_value(automations).unwrap())
    }

    /// How the automation sees the run in this session.
    fn known(id: &str, status: &str, said: &str) -> Value {
        let at = "2026-06-10T03:00:00Z";
        json!({
            "resource": format!("ahp-automation-run:/{id}"), "automation": "ahp-automation:/a",
            "origin": { "kind": "trigger", "triggerId": "time-1", "scheduledFor": at },
            "lifecycle": {
                "status": status, "createdAt": at, "startedAt": at, "completedAt": at,
                "error": { "errorType": "other", "message": "There's no such folder" },
            },
            "primarySession": format!("ahp-session:/{id}"), "sessionCount": 1,
            "_meta": { "sepulkit": { "said": said } },
        })
    }

    #[test]
    fn a_row_says_what_has_come_of_the_run_that_it_leads_to() {
        let mut failed = run("a2", FAILED, 2, "a");
        failed["title"] = "The bad one".into();
        let since = "2026-06-10T03:00:00Z";
        let server = json!({ "id": "1", "kind": "server", "command": "x", "startedAt": since });
        failed["_meta"]["sepulkit"]["background"] = json!([server]);
        let others = [run("a1", IDLE | READ, 1, "a"), run("a3", IDLE, 3, "a")];
        let mut host = host(HostId::here(), [&others[..], &[failed]].concat());
        // An automation doesn't know its oldest runs any more.
        let last = [
            known("a3", "completed", "All fine."),
            known("a2", "failed", ""),
        ];
        host.take(automation(&last));
        let open = Wanted {
            open_runs: vec![format!("{} ahp-automation:/a", HostId::here().name())],
            ..Wanted::default()
        };
        let list = arrange(
            &[host],
            &[],
            &open,
            &Mentions::default(),
            &[],
            Instant::now(),
        );
        let said = list.sessions.iter().map(|it| {
            let result = it.result.as_deref().unwrap_or_default();
            (&*it.title, result, it.in_runs, it.background)
        });
        let (result, title) = (Some(InRuns::Result), Some(InRuns::Title));
        let (nothing, server) = (InBackground::Nothing, InBackground::Runs);
        let problem = "There's no such folder.";
        let expected = [
            ("a", problem, None, server),
            ("a", "All fine.", result, nothing),
            ("The bad one", problem, title, server),
            ("a", "", result, nothing),
        ];
        assert_eq!(said.collect::<Vec<_>>(), expected);
        assert_eq!(list.sessions[0].runs.as_ref().unwrap().going_on, 1);
    }

    /// One that the agent of another session has started.
    fn started(by: &str, mut session: Value) -> Value {
        let starter = json!({ "session": format!("ahp-session:/{by}"), "title": by });
        session["_meta"] = json!({ "sepulkit": { "startedBy": starter } });
        session
    }

    #[test]
    fn what_needs_the_user_is_at_the_top_and_not_only_in_its_family() {
        let sessions = vec![
            session("plan", WORKS, 1),
            session("mine", IDLE | READ, 2),
            started("plan", session("quiet", IDLE | READ, 3)),
            started("plan", session("new", IDLE, 4)),
            started("plan", session("asks", ASKS, 5)),
            started("new", session("failed", FAILED, 6)),
        ];
        let hosts = [host(HostId::here(), sessions)];
        let mut wanted = Wanted::default();
        let needs = ["NeedsYou failed from new", "NeedsYou asks from plan"];
        let closed = ["Working plan >4 New", "Rest mine"];
        assert_eq!(rows(&hosts, &wanted), [needs, closed].concat());

        // Whoever opens it sees all of them.
        let key = |id: &str| SessionKey::new(&HostId::here(), &format!("ahp-session:/{id}"));
        wanted.open.insert(key("plan"));
        let open = [
            "Working plan v4",
            ". Working asks",
            ". Working new >1",
            ". Working quiet",
            "Rest mine",
        ];
        assert_eq!(rows(&hosts, &wanted), [&needs[..], &open].concat());
        // A search finds each alone.
        let search = Wanted {
            search: "new".into(),
            ..wanted
        };
        assert_eq!(rows(&hosts, &search), ["New new from plan"]);
    }

    #[test]
    fn what_deleted_sessions_have_started_shares_a_row() {
        let again = "You can listen to audio. Is it";
        let mut others = [
            session("bell", IDLE, 1),
            session("drum", IDLE | READ, 2),
            session("horn", WORKS, 3),
        ];
        others[0]["title"] = format!("{again} a bell?").into();
        others[1]["title"] = format!("{again} a drum?").into();
        let others = others.map(|session| started("gone", session));
        let below = started("bell", session("below", IDLE | READ, 1));
        let sessions = [&others[..], &[below]].concat();
        let hosts = [host(HostId::here(), sessions)];
        let wanted = Wanted::default();
        let row = "New bell (drum bell; 1 new)";
        assert_eq!(rows(&hosts, &wanted), ["Working horn from gone", row]);
        let list = arrange(
            &hosts,
            &[],
            &wanted,
            &Mentions::default(),
            &[],
            Instant::now(),
        );
        let runs = list.sessions[1].runs.clone().unwrap();
        assert_eq!(list.sessions[1].title, "Left over from deleted sessions");
        assert!(runs.are_left_over);
        assert_eq!(runs.below, ["ahp-session:/below"]);
        let open = Wanted {
            open_runs: vec![runs.key],
            ..Wanted::default()
        };
        let each = [". New drum from gone", ". New bell from gone >1"];
        let list = arrange(
            &hosts,
            &[],
            &open,
            &Mentions::default(),
            &[],
            Instant::now(),
        );
        assert_eq!(rows(&hosts, &open)[2..], each);
        let short: Vec<_> = list.sessions[2..]
            .iter()
            .map(|it| it.short.as_deref())
            .collect();
        assert_eq!(short, [Some("… drum?"), Some("… bell?")]);
    }

    #[test]
    fn an_archived_session_stays_above_what_it_has_started() {
        let sessions = vec![
            session("away", IDLE | READ | ARCHIVED, 1),
            started("away", session("here", IDLE, 2)),
            session("other", IDLE | READ | ARCHIVED, 3),
        ];
        let hosts = [host(HostId::here(), sessions)];
        assert_eq!(rows(&hosts, &Wanted::default()), ["New away >1 New"]);
        let archive = Wanted {
            is_archive: true,
            ..Wanted::default()
        };
        assert_eq!(rows(&hosts, &archive), ["Rest other", "Rest away"]);
    }
}
