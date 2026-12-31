//! The list of sessions on a phone.
//!
//! People look at it to see what needs them. So that comes first, then what's still going on, and
//! then what's new. Everything else follows, the latest first.

use std::time::Instant;

use jiff::Zoned;
use sepulkit_desktop::{
    host::Host,
    key::{HostId, SessionKey},
    sessions::{self, Entry, Row, Wish},
};

use crate::{
    desk::Desk,
    message::{InBackground, List, Section, Session, State},
};

/// What the user wants to see.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub search: String,
    /// How many of those that don't need the user.
    pub most: usize,
    /// Only what they've put away.
    pub is_archive: bool,
}

impl Default for Wanted {
    fn default() -> Self {
        Self {
            search: String::new(),
            most: 50,
            is_archive: false,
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

fn show(entry: &Entry, host: &Host, desks: &[&Desk], now: Instant) -> Session {
    let project = Some(&entry.project.name).filter(|name| !name.is_empty());
    let desk = desks.iter().find(|desk| desk.session == entry.key);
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
        unsent: desk.map_or(0, |desk| desk.outbox.slow(None).count()),
        is_read: entry.is_read,
        is_archived: entry.is_archived,
        background: match entry.background {
            sessions::Background::Nothing => InBackground::Nothing,
            sessions::Background::Runs => InBackground::Runs,
            sessions::Background::HasEnded => InBackground::HasEnded,
        },
        changed: entry.changed.as_millisecond(),
        started: entry.started.as_millisecond(),
        damage: entry.damage.clone(),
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
    })
}

/// Puts the sessions of all hosts into one list, with those that are only on this phone so far. The phone
/// doesn't keep what's on the `forgotten` ones, see [`Host::is_forgotten`](crate::message::Host).
pub fn arrange(
    hosts: &[Host],
    desks: &[&Desk],
    wanted: &Wanted,
    forgotten: &[&HostId],
    now: Instant,
) -> List {
    let is_searching = !wanted.search.trim().is_empty();
    let mut sessions: Vec<Session> = if is_searching {
        let found = find(hosts, &wanted.search).into_iter();
        let found = found.filter_map(|key| {
            let host = hosts.iter().find(|host| host.id == key.host)?;
            Some(show(host.sessions.get(&key.session)?, host, desks, now))
        });
        found.collect()
    } else {
        let is_wanted = |entry: &Entry| match wanted.is_archive {
            true => entry.is_archived,
            false => !entry.is_archived || entry.is_busy(),
        };
        let all = hosts.iter();
        let all = all.flat_map(|host| host.sessions.iter().map(move |entry| (entry, host)));
        let shown = all.filter(|(entry, _)| is_wanted(entry));
        let mut shown: Vec<_> = shown
            .map(|(entry, host)| (section(entry), entry, host))
            .collect();
        shown.sort_by(|(a_section, a, _), (b_section, b, _)| {
            let order = a_section.cmp(b_section);
            let order = order.then_with(|| match a_section {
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
        let shown = shown.into_iter();
        let shown = shown.map(|(_, entry, host)| show(entry, host, desks, now));
        new.chain(shown).collect()
    };
    let urgent = match is_searching {
        true => 0,
        false => sessions.partition_point(|it| it.section != Section::Rest),
    };
    let more = sessions.len().saturating_sub(urgent + wanted.most);
    sessions.truncate(urgent + wanted.most);
    let all = hosts.iter().flat_map(|host| host.sessions.iter());
    List {
        sessions,
        more,
        archived: all.filter(|entry| entry.is_archived).count(),
        // From a device that isn't there, nothing comes at the moment.
        is_coming: hosts
            .iter()
            .any(|host| !host.sessions.is_complete && host.is_there(now)),
    }
}

/// The sessions with all of these words, the latest first. The desktop app decides that.
fn find(hosts: &[Host], search: &str) -> Vec<SessionKey> {
    let wish = Wish {
        search: search.to_owned(),
        ..Wish::default()
    };
    let entries = hosts.iter().flat_map(|host| host.sessions.iter());
    let rows = sessions::arrange(entries, &wish, &Zoned::now()).into_iter();
    let keys = rows.filter_map(|row| match row {
        Row::Session(key) | Row::Run(key) => Some(key),
        Row::Head { .. } | Row::Runs(_) | Row::More { .. } => None,
    });
    keys.collect()
}
