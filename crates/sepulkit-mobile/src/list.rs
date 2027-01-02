//! The list of sessions on a phone.
//!
//! People look at it to see what needs them. So that comes first, then what's still going on, and
//! then what's new. Everything else follows, the latest first.
//!
//! An automation can have a new session for each of its runs. Nobody could see anything else if each of
//! them had a row, so those that are over share one.

use std::{collections::HashMap, time::Instant};

use jiff::Zoned;
use sepulkit_desktop::{
    automations,
    host::Host,
    key::{HostId, SessionKey},
    mentions::{Mentions, Place},
    sessions::{self, Background, Entry, Row, Wish},
};
use sepulkit_link::extension::SaidBy;
use sepulkit_text::find::excerpt;

use crate::{
    desk::Desk,
    message::{self, InBackground, InRuns, List, Mention, Runs, Section, Session, Spot, State},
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

fn show(entry: &Entry, host: &Host, desks: &[&Desk], now: Instant) -> Session {
    let project = Some(&entry.project.name).filter(|name| !name.is_empty());
    Session {
        key: entry.key.clone(),
        title: entry.title.clone(),
        section: section(entry),
        state: match entry.state {
            sessions::State::Asks => State::Asks,
            sessions::State::Works => State::Works,
            sessions::State::Failed => State::Failed,
            sessions::State::New => State::New,
            sessions::State::Quiet => State::Quiet,
            sessions::State::Damaged => State::Damaged,
        },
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

/// The key of the row that this session shares with other runs of its automation. One that asks or is still
/// at work has its own, because it's what the user looks for. So does one that they have written to.
fn runs_key(entry: &Entry, desks: &[&Desk]) -> Option<String> {
    let is_over = !entry.is_busy() && entry.state != sessions::State::Damaged;
    let is_shared = entry.only_run && is_over && unsent(entry, desks) == 0;
    let automation = entry.automation.as_ref().filter(|_| is_shared)?;
    // Two hosts can have automations with the same name.
    Some(format!("{} {automation}", entry.key.host.name()))
}

/// What's in one row: a session, or several runs of an automation.
struct Line<'a> {
    host: &'a Host,
    runs: Option<String>,
    /// The latest comes first.
    all: Vec<&'a Entry>,
    /// The one that the user needs most, and of several, the latest.
    first: &'a Entry,
}

/// Finds out what shares a row. They aren't in any order yet.
fn join<'a>(
    sessions: impl Iterator<Item = (&'a Entry, &'a Host)>,
    desks: &[&Desk],
) -> Vec<Line<'a>> {
    let mut lines: Vec<Line> = Vec::new();
    let mut known: HashMap<String, usize> = HashMap::new();
    for (entry, host) in sessions {
        let (runs, next) = (runs_key(entry, desks), lines.len());
        let line = runs.clone().map(|runs| *known.entry(runs).or_insert(next));
        match lines.get_mut(line.unwrap_or(next)) {
            Some(line) => line.all.push(entry),
            None => lines.push(Line {
                host,
                runs,
                all: vec![entry],
                first: entry,
            }),
        }
    }
    for line in &mut lines {
        line.all.sort_by(|a, b| {
            let order = b.started.cmp(&a.started);
            order.then_with(|| b.key.cmp(&a.key))
        });
        let first = line.all.iter().min_by_key(|entry| section(entry));
        line.first = first.copied().unwrap_or(line.first);
    }
    lines
}

impl Line<'_> {
    /// Its row, and those below it if the user wants to see each run.
    fn show(self, open: &[String], desks: &[&Desk], now: Instant) -> Vec<Session> {
        let row = show(self.first, self.host, desks, now);
        let (Some(key), [_, _, ..]) = (self.runs, &self.all[..]) else {
            return vec![row];
        };
        let name = automations::name(self.host, self.first);
        let all = || self.all.iter();
        let runs = Runs {
            is_open: open.contains(&key),
            key,
            all: all().map(|entry| entry.key.session.clone()).collect(),
            new: all().filter(|entry| entry.is_news()).count(),
            going_on: all()
                .filter(|entry| !automations::is_at_rest(self.host, entry))
                .count(),
        };
        let each = all().filter(|_| runs.is_open).map(|entry| Session {
            // Kotlin draws one part of the list after the other, and it belongs to this row.
            section: row.section,
            in_runs: Some(match entry.title == name {
                true => InRuns::Result,
                false => InRuns::Title,
            }),
            ..show(entry, self.host, desks, now)
        });
        let each: Vec<_> = each.collect();
        let background = all().map(|entry| entry.background).max();
        let row = Session {
            title: name,
            background: in_background(background.unwrap_or_default()),
            runs: Some(runs),
            ..row
        };
        [row].into_iter().chain(each).collect()
    }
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
    let all = hosts.iter();
    let all = all.flat_map(|host| host.sessions.iter().map(move |entry| (entry, host)));
    let mut lines = join(all.filter(|(entry, _)| is_wanted(entry)), desks);
    lines.sort_by(|a, b| {
        let (a, b) = (a.first, b.first);
        let part = section(a);
        let order = part.cmp(&section(b));
        let order = order.then_with(|| match part {
            // The one that has waited for the shortest time is what the user is thinking of.
            Section::NeedsYou | Section::New => b.changed.cmp(&a.changed),
            // They keep their places while their agents work.
            Section::Unsent | Section::Working | Section::Rest => b.started.cmp(&a.started),
        });
        order.then_with(|| b.key.cmp(&a.key))
    });
    let new = desks.iter().filter(|_| !wanted.is_archive);
    let new = new.filter_map(|desk| {
        let host = hosts.iter().find(|host| host.id == desk.session.host)?;
        show_unsent(desk, host, forgotten.contains(&&host.id), now)
    });
    let shown = lines.into_iter();
    let shown = shown.flat_map(|line| line.show(&wanted.open_runs, desks, now));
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
            (Row::Session(key) | Row::Run(key), _) => {
                let found = find(&key).map(|(entry, host)| show(entry, host, desks, now));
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
    /// rows of single runs begin with a line.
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
            let row = format!("{:?} {}", it.section, id(&it.key.session));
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
        let each = ["- NeedsYou a3", "- NeedsYou a2", "- NeedsYou a1"];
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
        assert_eq!(rows(&hosts, &few), [closed, "- Rest a3", "- Rest a2"]);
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
}
