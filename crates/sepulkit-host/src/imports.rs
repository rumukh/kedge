//! The sessions that other programs have recorded. So far that's GitHub Copilot.
//!
//! [`sepulkit_import`] finds them and brings them into the store. This tells clients about them, and
//! knows which ones somebody is waiting for.
//!
//! A session is in the list as soon as it's found. Its import only moves it into the store, with
//! the same ID. So nobody has to care where it is at the moment.

mod starters;

use std::{
    collections::{HashMap, HashSet},
    ops::ControlFlow,
    path::Path,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use ahp_types::{
    common::ROOT_RESOURCE_URI,
    notifications::{
        PartialSessionSummary, SessionAddedParams, SessionRemovedParams,
        SessionSummaryChangedParams,
    },
    state::SessionSummary,
};
use sepulkit_core::{id::SessionId, model::ModelInfo, time::Timestamp};
use sepulkit_import::{
    Background, Found, FoundState, ImportError, Importer, List, Log, LogPlace, News, Progress,
    Recent, Source, Stamp, Starters, What,
};
use sepulkit_link::{
    choices::NotCopied,
    extension::{ImportProblem, ImportReport, Starter},
};
use sepulkit_store::{Store, StoreError};

pub use self::starters::watch;
use crate::{
    catalogue,
    host::Host,
    names,
    rpc::Fault,
    session::{Job, summary},
    settings::Memory,
};

/// How long somebody waits for the first look. Later, the sessions still get into the list.
const LONGEST_FIRST_LOOK: Duration = Duration::from_secs(3);

/// The same once everything was imported. Then hardly anything is missing, and nobody should wait
/// for that just because the computer has started a moment ago.
const SHORT_FIRST_LOOK: Duration = Duration::from_millis(300);

/// The command line connects each time that somebody uses it, so not every client gets a new look.
const LOOK_EVERY: Duration = Duration::from_secs(60);

/// How large the copy of a session is, compared with Copilot's log. With 303 sessions, 14.5 GB
/// became 8.9 GB, and with every fifth of them, it was a bit more than two thirds.
const SIZE_OF_COPY: f64 = 0.65;

pub struct Imports {
    /// `None` if there's nothing to import from.
    importer: Option<Importer>,
    /// They're still known when there's nothing to import from any more.
    starters: Starters,
    background: Mutex<Option<Background>>,
    state: Mutex<State>,
    /// Somebody may be waiting for a change of `state`.
    changed: Condvar,
    /// Only one thread at a time may compare what's in the store with what clients know. It has to
    /// wait for the disk, so it doesn't hold up those who only need `state`.
    order: Mutex<()>,
}

#[derive(Default)]
struct State {
    has_looked: bool,
    /// When the last look has begun.
    looked: Option<Instant>,
    /// Somebody has wanted a look, and it isn't over yet.
    is_looking: bool,
    /// `known` has what a look has found, and not just nothing so far.
    has_list: bool,
    /// Everything that another program has and that the user wants, also if it's in the store.
    known: HashMap<SessionId, Known>,
    /// The user has deleted these since the host has started. A look that was under way can still
    /// find them.
    deleted: HashSet<SessionId>,
    /// Somebody has opened these and waits for them.
    coming: HashSet<SessionId>,
    /// Why the last import of a session didn't work.
    failed: HashMap<SessionId, String>,
    /// What couldn't be read apart from single sessions.
    problems: Vec<String>,
    /// How many of this round are left. `None` if nothing is being imported.
    left: Option<u32>,
    /// The number of the last round that was finished.
    finished: u64,
    /// Everything that was imported, in this order.
    imported: Vec<What>,
}

impl State {
    fn note_look(&mut self) {
        self.looked = Some(Instant::now());
        self.is_looking = true;
    }
}

struct Known {
    found: Found,
    /// What clients know, unless the session is open.
    summary: SessionSummary,
    is_in_store: bool,
}

impl Imports {
    /// `folder` is Sepulkit's own, and `copilot` the one of GitHub Copilot's programs.
    pub fn new(store: &Store, folder: &Path, copilot: Option<&Path>, models: &[ModelInfo]) -> Self {
        let folder = folder.join("import");
        let importer = copilot.and_then(|copilot| {
            let importer = Importer::with_home(store.clone(), &folder, copilot);
            // Everything else works without it.
            let told = importer.inspect_err(|error| {
                tracing::error!(%error, "can't import anything from Copilot");
            });
            told.ok()
        });
        if let Some(importer) = &importer {
            importer.set_models(models);
        }
        let starters = importer.as_ref().map(|it| it.starters().clone());
        Self {
            importer,
            starters: starters.unwrap_or_else(|| Starters::open(&folder)),
            background: Mutex::default(),
            state: Mutex::default(),
            changed: Condvar::new(),
            order: Mutex::default(),
        }
    }

    /// Starts to look for sessions, and to import them.
    pub fn start(&self, host: &Arc<Host>) {
        let Some(importer) = &self.importer else {
            return;
        };
        self.lock().note_look();
        let imports_all = host.choices.imports_all();
        let host = host.clone();
        let background = importer.start(imports_all, move |news| {
            host.imports.hear(&host, news);
        });
        *self.background() = Some(background);
    }

    /// Whether everything gets imported, or only what the user opens. Counts at once.
    pub fn set_all(&self, imports_all: bool) {
        if let Some(background) = &*self.background() {
            background.set_imports_all(imports_all);
        }
    }

    /// Blocks for a moment, until nothing happens in the background any more.
    pub fn stop(&self) {
        let background = self.background().take();
        drop(background);
        self.lock().is_looking = false;
        self.changed.notify_all();
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn order(&self) -> MutexGuard<'_, ()> {
        self.order.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn background(&self) -> MutexGuard<'_, Option<Background>> {
        let background = self.background.lock();
        background.unwrap_or_else(PoisonError::into_inner)
    }

    /// What there is after the first look. If that takes too long, it's what's there by then.
    fn after_first_look(&self, patience: Duration) -> MutexGuard<'_, State> {
        let has_to_wait = self.importer.is_some();
        let is_too_early = |state: &mut State| has_to_wait && !state.has_looked;
        let waited = self
            .changed
            .wait_timeout_while(self.lock(), patience, is_too_early);
        waited.unwrap_or_else(PoisonError::into_inner).0
    }

    pub fn set_models(&self, models: &[ModelInfo]) {
        if let Some(importer) = &self.importer {
            importer.set_models(models);
        }
    }

    // The list.

    /// Blocks until there was a first look, but not for long. Better call this before anything else
    /// has to wait for the answer.
    pub fn wait_for_first_look(&self, host: &Host) {
        drop(
            self.after_first_look(match host.remembered.get().has_imported {
                true => SHORT_FIRST_LOOK,
                false => LONGEST_FIRST_LOOK,
            }),
        );
    }

    /// Everything that other programs have. Some of it may be in the store as well. Also says
    /// whether the first look goes on, so that there may be more.
    pub fn summaries(&self) -> (HashMap<SessionId, SessionSummary>, bool) {
        let state = self.lock();
        let known = state.known.iter();
        let summaries = known.map(|(id, known)| (*id, known.summary.clone()));
        let is_looking = self.importer.is_some() && !state.has_looked;
        (summaries.collect(), is_looking)
    }

    /// What there's still to copy, for whoever wants to know what that costs. `None` if there's
    /// nothing, or before the first look.
    pub fn not_copied(&self) -> Option<NotCopied> {
        let state = self.lock();
        let known = state.known.iter();
        let missing = known.filter(|(id, it)| !it.is_in_store && !state.failed.contains_key(id));
        let (mut sessions, mut bytes) = (0, 0);
        for (_, known) in missing {
            sessions += 1;
            bytes += known.found.size;
        }
        (sessions > 0).then_some(NotCopied {
            sessions,
            bytes: (bytes as f64 * SIZE_OF_COPY) as u64,
        })
    }

    fn hear(&self, host: &Host, news: News) {
        let is_look = matches!(
            news,
            News::Found { .. } | News::Failed { session: None, .. }
        );
        match news {
            News::Found { list, imports } => {
                let needed = list.sessions.iter().filter(|found| found.needs_import());
                let left = u32::try_from(needed.count()).unwrap_or(u32::MAX);
                self.compare(host, list);
                self.tell_starters(host);
                let mut state = self.lock();
                state.left = Some(left).filter(|left| imports && *left > 0);
            }
            News::Progress { .. } => return,
            News::LongContext(is_wanted) => return host.follow_copilot(is_wanted),
            News::Imported { session, imported } => {
                self.has_imported(host, session, imported.session, imported.what);
                self.one_less();
                host.sessions.tell(imported.session, Job::Imported);
            }
            News::Skipped(_) => self.one_less(),
            News::Failed {
                session: Some(session),
                problem,
            } => {
                tracing::warn!(%session, "couldn't import a session: {problem}");
                self.has_failed(host, session, problem);
                self.one_less();
            }
            News::Failed {
                session: None,
                problem,
            } => {
                tracing::error!("couldn't look for sessions: {problem}");
                self.lock().problems = vec![problem];
            }
            News::Finished { round, has_all } => {
                let mut state = self.lock();
                state.finished = round;
                state.left = None;
                drop(state);
                if has_all {
                    let change = |memory: &mut Memory| memory.has_imported = true;
                    if let Err(error) = host.remembered.change(change) {
                        // The next start only takes a little longer.
                        tracing::warn!(%error, "couldn't save that everything is imported");
                    }
                }
            }
        }
        host.about.change(&host.hub, |state| {
            state.importing = self.lock().left;
            let memory = host.remembered.get();
            state.choices = Some(host.choices.show(&memory, self.not_copied()));
        });
        // Not before that, because whoever waits for the first look then goes by what clients know.
        if is_look {
            let mut state = self.lock();
            state.has_looked = true;
            state.is_looking = false;
        }
        self.changed.notify_all();
    }

    fn one_less(&self) {
        let mut state = self.lock();
        state.left = state.left.map(|left| left.saturating_sub(1));
    }

    /// Takes in what a look has found, and tells clients what's different.
    fn compare(&self, host: &Host, mut list: List) {
        // Whoever imports a session in the meantime tells about it after this.
        let order = self.order();
        let listed = match host.store.list() {
            Ok(listed) => listed,
            Err(error) => {
                // The next look may have more luck.
                tracing::error!(%error, "couldn't compare the sessions with the ones of Sepulkit");
                return;
            }
        };
        self.look_at_folders(host, &mut list, &listed);
        // Before the lock, because this needs others.
        let own = listed
            .iter()
            .map(|listed| (listed.info.id, summary::listed_in(host, listed)));
        let own: HashMap<SessionId, SessionSummary> = own.collect();
        let mut state = self.lock();
        let mut known = HashMap::new();
        let mut outdated = Vec::new();
        for found in list.sessions {
            let id = found.id;
            if found.is_left_out || state.deleted.contains(&id) {
                continue;
            }
            match &found.state {
                FoundState::Failed(problem) => {
                    state.failed.insert(id, problem.clone());
                }
                FoundState::Imported => drop(state.failed.remove(&id)),
                FoundState::Outdated => outdated.push(id),
                FoundState::New => {}
            }
            let own = own.get(&id);
            let summary = match own {
                Some(summary) => summary.clone(),
                None => summary::found(&host.chats, &found, state.failed.get(&id).cloned()),
            };
            let new = Known {
                found,
                summary,
                is_in_store: own.is_some(),
            };
            known.insert(id, new);
        }

        let mut more = 0;
        for (id, new) in &known {
            match state.known.get(id) {
                // Whoever changes it tells about that.
                Some(old) if old.is_in_store && new.is_in_store => {}
                // Maybe it was imported a moment ago, and nobody has told yet.
                Some(old) => tell_changes(host, &old.summary, &new.summary),
                None if new.is_in_store => {}
                None => {
                    more += 1;
                    tell_added(host, &new.summary);
                }
            }
        }
        for (id, old) in &state.known {
            if !known.contains_key(id) && !own.contains_key(id) {
                more -= 1;
                tell_removed(host, &old.summary);
            }
        }
        host.root.count_sessions(&host.hub, more);
        state.known = known;
        state.has_list = true;
        state.problems = list.problems;
        drop(state);
        drop(order);
        // Nobody else can import those that are open.
        for id in outdated {
            host.sessions.tell(id, Job::Outdated);
        }
    }

    /// The store has more of `session` now. If the user has gone on with it in Sepulkit, that's in
    /// another one.
    fn has_imported(&self, host: &Host, found: SessionId, session: SessionId, what: What) {
        let _order = self.order();
        let listed = host.store.list();
        let listed = listed.inspect_err(|error| {
            tracing::error!(%session, %error, "couldn't look at an imported session");
        });
        let listed = listed.into_iter().flatten();
        let summary = listed
            .filter(|listed| listed.info.id == session)
            .map(|listed| summary::listed_in(host, &listed))
            .next();
        let name = session.to_string();
        let mut state = self.lock();
        if what != What::Unchanged {
            // Whoever has one of its sub-agents open comes back and gets what's there now.
            let mut outdated = host.hub.channels_below(&names::branches_of(&name));
            // If somebody waits for the session, its thread tells everyone what's new. If not, some
            // may still come back and believe that nothing has happened.
            if !state.coming.contains(&session) {
                outdated.extend([names::session_uri(&name), names::chat_uri(&name)]);
            }
            outdated.iter().for_each(|channel| host.hub.reset(channel));
        }
        state.failed.remove(&found);
        state.imported.push(what);
        let Some(summary) = summary.filter(|_| !state.deleted.contains(&session)) else {
            return;
        };
        if let Some(known) = state.known.get_mut(&session) {
            tell_changes(host, &known.summary, &summary);
            known.summary = summary;
            known.is_in_store = true;
        } else if what == What::Copied {
            tell_added(host, &summary);
            host.root.count_sessions(&host.hub, 1);
            // From now on, it's the one that gets what's new.
            if let Some(known) = state.known.remove(&found) {
                let found = Found {
                    id: session,
                    ..known.found
                };
                let known = Known {
                    found,
                    summary,
                    is_in_store: true,
                };
                state.known.insert(session, known);
            }
        }
    }

    fn has_failed(&self, host: &Host, session: SessionId, problem: String) {
        let is_in_store = host.store.read(session).is_ok();
        let mut state = self.lock();
        state.failed.insert(session, problem.clone());
        if let Some(known) = state.known.get_mut(&session)
            && !is_in_store
        {
            let summary = summary::found(&host.chats, &known.found, Some(problem));
            tell_changes(host, &known.summary, &summary);
            known.summary = summary;
        }
    }

    /// Looks for something new, unless there was a look a moment ago.
    pub fn look_again(&self) {
        let mut state = self.lock();
        let is_recent = |looked: Instant| looked.elapsed() < LOOK_EVERY;
        if self.importer.is_none() || state.looked.is_some_and(is_recent) {
            return;
        }
        state.note_look();
        drop(state);
        if let Some(background) = &*self.background() {
            background.look_again();
        }
    }

    /// If somebody has just wanted a look, blocks until it's over, but not for long.
    pub fn wait_for_look(&self) {
        let is_looking = |state: &mut State| state.is_looking;
        let changed = &self.changed;
        drop(changed.wait_timeout_while(self.lock(), LONGEST_FIRST_LOOK, is_looking));
    }

    /// Looks for something new, and waits until that's imported. `all` says whether that happens
    /// even if the user usually doesn't want it. Blocks, maybe for minutes.
    pub fn import_now(&self, host: &Host, all: bool) -> Result<ImportReport, Fault> {
        const PAUSE: Duration = Duration::from_millis(200);
        let about_to_end = || Fault::internal("The host is about to end.");
        if self.importer.is_none() {
            let problem = "There are no sessions of GitHub Copilot on this computer.".into();
            let session = None;
            return Ok(ImportReport {
                problems: vec![ImportProblem { session, problem }],
                ..ImportReport::default()
            });
        }
        let first = self.lock().imported.len();
        let round = self.background().as_ref().map(|background| match all {
            true => background.import_all(),
            false => background.look_again(),
        });
        let round = round.ok_or_else(about_to_end)?;
        let mut state = self.lock();
        state.note_look();
        while state.finished < round {
            if host.stop.is_cancelled() {
                return Err(about_to_end());
            }
            let waited = self.changed.wait_timeout(state, PAUSE);
            state = waited.unwrap_or_else(PoisonError::into_inner).0;
        }

        let count = |is_it: fn(&What) -> bool| {
            let imported = state.imported[first..].iter();
            u32::try_from(imported.filter(|what| is_it(what)).count()).unwrap_or(u32::MAX)
        };
        let general = state.problems.iter().map(|problem| ImportProblem {
            session: None,
            problem: problem.clone(),
        });
        let mut single: Vec<_> = state.failed.iter().collect();
        single.sort();
        let single = single.into_iter().map(|(session, problem)| ImportProblem {
            session: Some(names::session_uri(&session.to_string())),
            problem: problem.clone(),
        });
        Ok(ImportReport {
            sessions: u32::try_from(state.known.len()).unwrap_or(u32::MAX),
            new: count(|what| matches!(what, What::New)),
            updated: count(|what| matches!(what, What::Updated | What::Copied)),
            problems: general.chain(single).collect(),
        })
    }

    /// The session whose agent has started this one. Missing if it was the user, or if nobody knows.
    pub fn starter(&self, source: &Source) -> Option<Starter> {
        let starter = self.starters.of(&source.name);
        starter.as_ref().map(summary::starter)
    }

    /// Tells clients about a session that was closed just before it could do that itself. Asks the disk.
    pub fn tell_closed(&self, host: &Host, session: SessionId) {
        let all = host.store.list().unwrap_or_default();
        if let Some(listed) = all.iter().find(|listed| listed.info.id == session) {
            catalogue::tell_closed(host, listed);
        }
    }

    // What was said in there, also if it isn't imported.

    /// The sessions that other programs have at the moment, and when they've changed. `None` if nobody knows
    /// them yet.
    pub fn logs(&self) -> Option<HashMap<SessionId, Timestamp>> {
        let state = self.lock();
        let known = state.known.iter().map(|(id, it)| (*id, it.found.changed));
        (state.has_list || self.importer.is_none()).then(|| known.collect())
    }

    /// See [`Importer::stamp`]. `None` if its log is gone. Blocks for a moment.
    pub fn stamp(&self, id: SessionId) -> Option<Stamp> {
        self.importer.as_ref()?.stamp(id).ok()
    }

    /// See [`Importer::log`].
    pub fn log(&self, id: SessionId, place: Option<LogPlace>) -> Result<Log, ImportError> {
        let importer = self.importer.as_ref().ok_or(ImportError::NotFound)?;
        importer.log(id, place)
    }

    // A single session.

    /// Whether another program has this session.
    pub fn knows(&self, id: SessionId) -> bool {
        self.lock().known.contains_key(&id)
    }

    /// Whether it has to be imported before anyone can use it. Then this is the size of what there
    /// is to import, in bytes. Blocks for some milliseconds.
    pub fn is_missing(&self, store: &Store, id: SessionId) -> Option<u64> {
        let importer = self.importer.as_ref()?;
        let is_own = match store.read(id).and_then(|reader| reader.info()) {
            Ok(info) if Source::of(&info).is_none() => return None,
            Ok(_) => true,
            Err(StoreError::NotFound) => {
                let state = self.after_first_look(LONGEST_FIRST_LOOK);
                if !state.known.contains_key(&id) {
                    return None;
                }
                false
            }
            Err(_) => false,
        };
        let found = importer.look_at(id).unwrap_or_else(|error| {
            tracing::warn!(session = %id, %error, "couldn't see whether there's something new");
            None
        });
        let found = found.filter(|found| !found.is_left_out)?;
        let is_missing = match found.state {
            FoundState::New | FoundState::Outdated => true,
            // It may work now. If not, the user learns why.
            FoundState::Failed(_) => !is_own,
            FoundState::Imported => found.is_running,
        };
        is_missing.then_some(found.size)
    }

    /// The end of a session that isn't imported yet. Blocks for less than a second.
    pub fn recent(&self, id: SessionId) -> Option<Recent> {
        let recent = self.importer.as_ref()?.recent(id);
        let recent = recent.inspect_err(|error| {
            tracing::debug!(session = %id, %error, "couldn't show the recent part");
        });
        recent.ok()
    }

    /// Imports a session before all others. Blocks until it's done, or until `watch` breaks it off.
    pub fn import(
        &self,
        host: &Host,
        id: SessionId,
        watch: impl FnMut(Progress) -> ControlFlow<()>,
    ) -> Result<(), ImportError> {
        let importer = self.importer.as_ref().ok_or(ImportError::NotFound)?;
        match importer.import(id, watch) {
            Ok(imported) => {
                self.has_imported(host, id, imported.session, imported.what);
                host.show_choices();
                Ok(())
            }
            Err(ImportError::Stopped) => Err(ImportError::Stopped),
            Err(error) => {
                tracing::warn!(session = %id, %error, "couldn't import a session");
                self.has_failed(host, id, error.to_string());
                Err(error)
            }
        }
    }

    /// Says whether somebody has opened this session and waits for it.
    pub fn set_coming(&self, id: SessionId, is_coming: bool) {
        let mut state = self.lock();
        match is_coming {
            true => drop(state.coming.insert(id)),
            false => drop(state.coming.remove(&id)),
        }
    }

    pub fn is_coming(&self, id: SessionId) -> bool {
        self.lock().coming.contains(&id)
    }

    pub fn is_any_coming(&self) -> bool {
        !self.lock().coming.is_empty()
    }

    /// The user is about to delete this session. Returns whether another program has it, or had it.
    /// Then it won't come back. Blocks for a moment if it's just being imported.
    pub fn leave_out(&self, store: &Store, id: SessionId) -> Result<bool, ImportError> {
        let Some(importer) = &self.importer else {
            return Ok(false);
        };
        let info = store.read(id).and_then(|reader| reader.info()).ok();
        // If it's in the store, there's no need to wait.
        let mut state = match info {
            Some(_) => self.lock(),
            None => self.after_first_look(LONGEST_FIRST_LOOK),
        };
        let is_imported = info.and_then(|info| Source::of(&info)).is_some();
        if !is_imported && !state.known.contains_key(&id) {
            return Ok(false);
        }
        state.deleted.insert(id);
        state.failed.remove(&id);
        let removed = state.known.remove(&id);
        drop(state);
        match importer.leave_out(id, true) {
            // By now, the other program may have deleted it, too.
            Ok(()) | Err(ImportError::NotFound) => Ok(true),
            Err(error) => {
                let mut state = self.lock();
                state.deleted.remove(&id);
                state.known.extend(removed.map(|known| (id, known)));
                Err(error)
            }
        }
    }

    /// Deleting it didn't work after all.
    pub fn take_back(&self, id: SessionId) {
        self.lock().deleted.remove(&id);
        if let Some(importer) = &self.importer
            && let Err(error) = importer.leave_out(id, false)
        {
            tracing::warn!(session = %id, %error, "a session won't get anything new any more");
        }
    }
}

fn tell_added(host: &Host, summary: &SessionSummary) {
    let params = SessionAddedParams {
        channel: ROOT_RESOURCE_URI.into(),
        summary: summary.clone(),
    };
    host.hub
        .notify(ROOT_RESOURCE_URI, "root/sessionAdded", &params);
}

fn tell_removed(host: &Host, summary: &SessionSummary) {
    let params = SessionRemovedParams {
        channel: ROOT_RESOURCE_URI.into(),
        session: summary.resource.clone(),
    };
    host.hub
        .notify(ROOT_RESOURCE_URI, "root/sessionRemoved", &params);
}

fn tell_changes(host: &Host, old: &SessionSummary, new: &SessionSummary) {
    // Here, the time alone is worth a message, because it doesn't change often.
    let time = (old.modified_at != new.modified_at).then(|| PartialSessionSummary {
        modified_at: Some(new.modified_at.clone()),
        ..PartialSessionSummary::default()
    });
    if let Some(changes) = summary::changes(old, new).or(time) {
        let params = SessionSummaryChangedParams {
            channel: ROOT_RESOURCE_URI.into(),
            session: new.resource.clone(),
            changes,
        };
        host.hub
            .notify(ROOT_RESOURCE_URI, "root/sessionSummaryChanged", &params);
    }
}
