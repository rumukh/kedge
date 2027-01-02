//! The servers of build tools that have stayed after their commands, see [`known`](crate::process).
//!
//! Nobody has to look after them, and they end by themselves when there's been no build for a while. They belong
//! to a session only so that they don't outlive it. Build tools don't know anything about sessions: whoever needs
//! a server gets one that fits, also another agent, or somebody in a terminal. So none of them ends in the middle
//! of that, if there's a way to tell.

#[cfg(windows)]
use std::path::Path;
use std::{
    collections::BTreeMap,
    mem,
    sync::{
        Arc, MutexGuard, PoisonError, Weak,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use sepulkit_core::id::SessionId;
use serde::{Deserialize, Serialize};

use super::{All, Ongoing, Watched};
#[cfg(windows)]
use crate::process::Places;
use crate::process::{AboutCalls, End, Left, LeftParts, Overview, Server, Thing};

/// How often to look whether they're still there, and what they do. Whenever a command has ended, it's sooner.
const PAUSE: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 5_000 });

/// But never more often than this.
const SHORTEST_PAUSE: Duration = Duration::from_millis(50);

/// So much processor time within a [pause](PAUSE) doesn't count as work. Every server does a little all the time.
const IDLE: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 100 });

/// If none of them has been at work for this long, none is in the middle of anything. Parts of a build can wait
/// for others, but those are at work then.
const QUIET: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 15_000 });

/// The same for one alone, because there's always somebody who builds something.
const LONG_QUIET: Duration = Duration::from_secs(2 * 60);

/// How long one may go on for somebody else when its session has ended.
const LONGEST_LEAVING: Duration = Duration::from_secs(60 * 60);

/// The longest that one may stay without work. Nearly all end earlier by themselves, so this is for the one that
/// never does, and for one that doesn't do it any more.
const LONGEST_IDLE: Duration = Duration::from_secs(4 * 60 * 60);

/// All of them, for all sessions of a host.
#[derive(Default)]
pub struct Servers {
    kept: Vec<Kept>,
    /// When one of them has last been at work.
    at_work: Option<Instant>,
    used: Used,
}

/// How much processor time they have used since this host looks after them. What one command has left can be several
/// servers, and only all of them together are measured. So this is for each such group of names.
pub type Used = BTreeMap<Vec<&'static str>, Duration>;

/// What another host has to know about them. It can be another version, so this may only grow.
#[derive(Serialize, Deserialize)]
struct Package {
    session: SessionId,
    servers: LeftParts,
    /// Whether their session has ended.
    #[serde(default)]
    leaves: bool,
}

struct Kept {
    left: Left,
    /// What the servers in there are called, each once.
    names: Vec<&'static str>,
    session: SessionId,
    /// Until when it has to end. `None` as long as it may stay.
    leaves: Option<Instant>,
    /// How much processor time it had used at this moment.
    used: Duration,
    measured: Instant,
    at_work: Instant,
}

impl Ongoing {
    /// Never ask for the commands first and then for these, because it's the other way round in here. And somebody
    /// may be looking at them, which takes some milliseconds. So a command that ends doesn't ask for them.
    fn servers(&self) -> MutexGuard<'_, Servers> {
        self.0
            .servers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// It only changes while somebody has the servers.
    fn wake(&self) -> MutexGuard<'_, Option<Sender<()>>> {
        self.0.wake.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Those of a session, or of all.
    pub fn build_servers(&self, session: Option<SessionId>) -> Vec<Server> {
        let mut servers = self.servers();
        let kept = servers.kept.iter_mut();
        let kept = kept.filter(|kept| session.is_none_or(|session| kept.session == session));
        let (overview, about) = (Overview::now(), |call: &str| self.about(call));
        kept.flat_map(|kept| kept.left.servers(&overview, &about))
            .collect()
    }

    /// Ends those of a session, or all, whatever they do.
    pub fn end_build_servers(&self, session: Option<SessionId>) {
        let mut servers = self.servers();
        servers
            .kept
            .retain(|kept| session.is_some_and(|session| kept.session != session));
    }

    /// The same once their session is over. But whoever is just using one of them may come to an end with that
    /// first.
    pub fn release_build_servers(&self, session: SessionId) {
        let until = Instant::now() + LONGEST_LEAVING;
        let mut servers = self.servers();
        let kept = servers
            .kept
            .iter_mut()
            .filter(|kept| kept.session == session);
        let new = kept.filter(|kept| kept.leaves.is_none());
        if new.map(|kept| kept.leaves = Some(until)).count() > 0 {
            servers.look(&|call| self.about(call));
        }
    }

    /// Ends those that keep somebody from deleting one of these places, unless they're at work. In a terminal,
    /// nobody could do that. This can take a while.
    #[cfg(windows)]
    pub fn free<'a>(&self, places: impl IntoIterator<Item = &'a Path>) {
        let mut places = places.into_iter().peekable();
        if places.peek().is_none() || self.servers().kept.is_empty() {
            return;
        }
        let places = Places::new(places);
        let idle = {
            let servers = self.servers();
            let about = |call: &str| self.about(call);
            let kept = servers.kept.iter();
            kept.flat_map(|kept| kept.left.idle(&about)).collect()
        };
        // Nobody else has to wait for this.
        places.free(idle);
    }

    /// Lets them stay until their session ends, or until they end by themselves.
    pub(super) fn keep_servers(&self, session: SessionId, left: Left) {
        let now = Instant::now();
        let used = left.used(&Overview::now());
        let mut servers = self.servers();
        servers.at_work = Some(now);
        servers.kept.push(Kept {
            left,
            names: Vec::new(),
            session,
            leaves: None,
            used,
            measured: now,
            at_work: now,
        });
        self.watch_servers(servers);
    }

    /// Has those of the other one from now on.
    pub(super) fn join_servers(&self, other: &Ongoing) {
        let others = mem::take(&mut other.servers().kept);
        let mut servers = self.servers();
        servers.at_work = Some(Instant::now());
        servers.kept.extend(others);
        self.watch_servers(servers);
    }

    /// What another host needs to [take](Self::take_servers) them, for each of them that it has to know. By then,
    /// it has to have all commands for which they may be at work.
    pub fn servers_for_next(&self) -> Vec<(Vec<u8>, Vec<Thing>)> {
        let servers = self.servers();
        let packed = servers.kept.iter().filter_map(|kept| {
            let mut things = Vec::new();
            let package = Package {
                session: kept.session,
                servers: kept.left.pack(&mut things),
                leaves: kept.leaves.is_some(),
            };
            let things = things.iter().map(|thing| thing.try_clone_to_owned().ok());
            Some((
                serde_json::to_vec(&package).ok()?,
                things.collect::<Option<_>>()?,
            ))
        });
        packed.collect()
    }

    /// The next host has them, so they don't end with this one.
    pub fn let_servers_go(&self) {
        let kept = mem::take(&mut self.servers().kept);
        kept.into_iter().for_each(|kept| kept.left.let_go());
    }

    /// Has them from now on, after another host has [given](Self::servers_for_next) them away.
    pub fn take_servers(&self, package: &[u8], things: Vec<Thing>) -> Result<(), String> {
        let package = serde_json::from_slice(package).map_err(|error| error.to_string())?;
        let Package {
            session,
            servers,
            leaves,
        } = package;
        let left = Left::unpack(&servers, things).map_err(|error| error.to_string())?;
        self.keep_servers(session, left);
        if leaves {
            self.release_build_servers(session);
        }
        Ok(())
    }

    /// Looks at them from now on, until there's none left.
    fn watch_servers(&self, servers: MutexGuard<Servers>) {
        if servers.kept.is_empty() || self.wake().is_some() {
            return;
        }
        let (wake, woken) = mpsc::channel();
        *self.wake() = Some(wake);
        drop(servers);
        let all = Arc::downgrade(&self.0);
        let thread = thread::Builder::new().name("build servers".into());
        if thread.spawn(move || watch(&all, &woken)).is_err() {
            // Better none at all than some that nobody ends.
            let mut servers = self.servers();
            *servers = Servers::default();
            *self.wake() = None;
        }
    }

    /// Most of the work of a build is done in there, and nobody can always tell for whom it is.
    pub(super) fn used_by_servers(&self) -> Used {
        self.servers().used.clone()
    }

    /// Ends what servers have started for this command, because it's over. Nobody has to wait for that. If somebody
    /// had to stop it, that's also the end of a server that's still at work for it.
    pub(super) fn end_work_of_servers(&self, command: &Watched, end: End) {
        let call = command.call.to_string();
        self.over().insert(call.clone());
        let Some(wake) = self.wake().clone() else {
            self.forget_calls();
            return;
        };
        if command.was_stopped(end) {
            let mut servers = self.servers();
            let (overview, about) = (Overview::now(), |call: &str| self.about(call));
            let kept = servers.kept.iter_mut();
            kept.for_each(|kept| kept.left.end_work_for(&overview, &call));
            servers.look(&about);
            // It may have waited for a server that doesn't answer any more. The next one shouldn't.
            let work = command.work();
            servers.kept.retain(|kept| {
                end != End::TimedOut
                    || kept.session != command.session
                    || kept.at_work < command.since
                    || !work.may_ask(&kept.names)
                    || kept.left.is_at_work(&overview, &about)
            });
        }
        let _ = wake.send(());
    }
}

fn watch(all: &Weak<All>, woken: &Receiver<()>) {
    loop {
        if let Err(RecvTimeoutError::Disconnected) = woken.recv_timeout(PAUSE) {
            return;
        }
        // Once is enough for all that have come by now.
        while woken.try_recv().is_ok() {}
        let Some(all) = all.upgrade() else { return };
        let ongoing = Ongoing(all);
        let mut servers = ongoing.servers();
        servers.look(&|call| ongoing.about(call));
        if servers.kept.is_empty() {
            *ongoing.wake() = None;
            return;
        }
        drop(servers);
        drop(ongoing);
        thread::sleep(SHORTEST_PAUSE);
    }
}

impl Servers {
    fn look(&mut self, about: &AboutCalls) {
        if self.kept.is_empty() {
            return;
        }
        let (now, overview) = (Instant::now(), Overview::now());
        self.kept.retain_mut(|kept| {
            let servers = kept.left.servers(&overview, about);
            kept.names = servers.iter().map(|server| server.name).collect();
            kept.names.sort_unstable();
            kept.names.dedup();
            !servers.is_empty()
        });
        for kept in &mut self.kept {
            let (used, time) = (kept.left.used(&overview), now - kept.measured);
            let more = used.saturating_sub(kept.used);
            // On a busy computer, or after it was asleep, the last look was long ago, and the little of each pause has
            // added up.
            let pauses = time.as_secs_f64() / PAUSE.as_secs_f64();
            if more > IDLE.mul_f64(pauses.max(1.0)) {
                kept.at_work = now;
                self.at_work = Some(now);
            } else if time < PAUSE {
                // That says nothing yet.
                continue;
            }
            *self.used.entry(kept.names.clone()).or_default() += more;
            (kept.used, kept.measured) = (used, now);
        }
        let is_quiet = self.at_work.is_none_or(|at| now - at >= QUIET);
        self.kept.retain(|kept| {
            let idle = now - kept.at_work;
            match kept.leaves {
                None => idle < LONGEST_IDLE,
                Some(until) => {
                    let is_done = is_quiet || idle >= LONG_QUIET;
                    now < until && (!is_done || kept.left.is_at_work(&overview, about))
                }
            }
        });
    }
}
