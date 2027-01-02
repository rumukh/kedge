//! All imports of a host.

use std::{
    collections::{HashMap, hash_map::Entry},
    fs, io,
    ops::ControlFlow,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, ThreadId},
    time::Duration,
};

use sepulkit_core::{agent::Limits, id::SessionId, model::ModelInfo};
use sepulkit_store::Store;

use crate::{
    Background, Beginnings, Begun, Found, FoundState, ImportError, Imported, List, Log, LogPlace,
    Models, News, Progress, Project, Recent, Source, Starters, What,
    attempts::Attempts,
    background,
    choice::Choice,
    copilot::{self, Listed, Stamp},
    import::{Task, Watch},
    journal::Journal,
    memory::Memory,
    names::session_id,
    recent,
};

/// Only a damaged file says that a session has more.
const MOST_COPIES: u32 = 1_000;

/// Brings the sessions of Copilot into a store. Cheap to clone, and any thread can use it.
///
/// All calls block, so don't make them on an async thread.
#[derive(Clone)]
pub struct Importer(Arc<Inner>);

struct Inner {
    store: Store,
    /// Copilot's.
    home: PathBuf,
    /// Sepulkit's own, for short-lived files.
    scratch: PathBuf,
    models: Mutex<Models>,
    memory: Mutex<Memory>,
    starters: Starters,
    attempts: Mutex<Attempts>,
    /// What the last look has found, by the IDs of all copies, and which one that is.
    known: Mutex<HashMap<SessionId, (Arc<Listed>, u32)>>,
    /// These two by the names that the sessions have in Copilot.
    results: Mutex<HashMap<String, Outcome>>,
    running: Mutex<HashMap<String, Arc<Run>>>,
    /// Someone has finished.
    finished: Condvar,
}

/// How the last import of a session went.
#[derive(Clone)]
struct Outcome {
    /// What there was to import.
    stamp: Stamp,
    title: String,
    is_archived: bool,
    project: Option<Project>,
    /// See [`Listed::is_uncertain`].
    is_uncertain: bool,
    /// The newest copy that the store had after that.
    newest: Option<u32>,
    problem: Option<String>,
}

impl Outcome {
    /// If the user has deleted a copy since then, it doesn't say anything any more.
    fn is_about(&self, listed: &Listed, newest: Option<&Source>) -> bool {
        let is_same = self.title == listed.title
            && self.is_archived == listed.is_archived
            && self.project == listed.project;
        self.stamp == listed.stamp
            && (listed.is_uncertain || (is_same && !self.is_uncertain))
            && self.newest == newest.map(|newest| newest.copy)
    }
}

/// A session that is being imported right now.
struct Run {
    thread: ThreadId,
    done: AtomicU64,
    total: AtomicU64,
    /// Somebody waits for it.
    is_urgent: AtomicBool,
    /// The user doesn't want this session any more.
    is_unwanted: AtomicBool,
}

/// Who wants a session to be imported.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Who {
    /// Nobody has asked for it.
    Nobody,
    /// The user wants all of them, but they don't wait for this one.
    User,
    /// Somebody waits for it.
    Waiting,
}

impl Importer {
    /// `None` if there's no Copilot on this computer.
    ///
    /// `folder` is a folder of Sepulkit, for what has to be remembered and for short-lived files.
    pub fn new(store: Store, folder: &Path) -> Result<Option<Self>, ImportError> {
        let home = copilot::home();
        home.map(|home| Self::with_home(store, folder, &home))
            .transpose()
    }

    /// For a Copilot folder in an unusual place.
    pub fn with_home(store: Store, folder: &Path, home: &Path) -> Result<Self, ImportError> {
        let scratch = folder.join("scratch");
        fs::create_dir_all(&scratch)?;
        // Whatever a crash has left there.
        for left_over in fs::read_dir(&scratch)?.flatten() {
            if let Err(error) = fs::remove_dir_all(left_over.path()) {
                tracing::warn!(%error, "couldn't remove what was left over");
            }
        }
        Ok(Self(Arc::new(Inner {
            store,
            home: home.to_owned(),
            scratch,
            models: Mutex::default(),
            memory: Mutex::new(Memory::open(folder.join("import.json"))?),
            starters: Starters::open(folder),
            attempts: Mutex::new(Attempts::open(folder.join("attempts.json"))),
            known: Mutex::default(),
            results: Mutex::default(),
            running: Mutex::default(),
            finished: Condvar::new(),
        })))
    }

    /// Which models there are. Counts for imports that start after this.
    pub fn set_models(&self, models: &[ModelInfo]) {
        lock(&self.0.models).0 = models.to_vec();
    }

    /// Who has started which session.
    pub fn starters(&self) -> &Starters {
        &self.0.starters
    }

    /// The sessions of the CLI that have begun since the last time, as soon as it's clear who has them open.
    /// Somebody should look about once a second while there may be new ones.
    pub fn begun(&self, last: &mut Beginnings) -> Vec<Begun> {
        last.look(&self.0.home).unwrap_or_else(|error| {
            tracing::debug!(%error, "couldn't look for new sessions of the CLI");
            Vec::new()
        })
    }

    /// Looks for sessions. That takes a few tenths of a second, because it doesn't read any logs.
    pub fn list(&self) -> Result<List, ImportError> {
        let look = copilot::look(&self.0.home, &self.0.scratch)?;
        let imported = self.imported()?;
        let is_gone = |name: &str| {
            !imported.contains_key(name) && !copilot::place(&self.0.home, name).exists()
        };
        self.0.starters.hear(&look.sessions, &look.in_app, is_gone);
        let mut known = HashMap::new();
        let mut sessions = Vec::new();
        for listed in look.sessions {
            let listed = Arc::new(listed);
            let newest = imported.get(&listed.name);
            let copy = newest.map(|newest| newest.copy);
            // Those that were deleted keep their IDs, because the user may want them back.
            let left_out = lock(&self.0.memory).left_out(&listed.name);
            let results = lock(&self.0.results);
            let earlier = results.get(&listed.name).and_then(|it| it.newest);
            drop(results);
            let most = copy.max(left_out).max(earlier).unwrap_or(0);
            for number in 0..=most.min(MOST_COPIES) {
                let id = SessionId(session_id(&listed.name, number));
                known.insert(id, (listed.clone(), number));
            }
            let id = SessionId(session_id(&listed.name, copy.unwrap_or(0)));
            sessions.push(self.found(id, &listed, newest));
        }
        sessions.sort_by_key(|found| std::cmp::Reverse((found.changed, found.id)));
        *lock(&self.0.known) = known;
        Ok(List {
            sessions,
            problems: look.problems,
        })
    }

    fn found(&self, id: SessionId, listed: &Listed, newest: Option<&Source>) -> Found {
        Found {
            id,
            name: listed.name.clone(),
            title: listed.title.clone(),
            folder: listed.folder.clone(),
            created: listed.created,
            changed: listed.changed,
            is_archived: listed.is_archived,
            project: listed.project.clone(),
            is_chat: listed.is_chat,
            started_by: self.0.starters.of(&listed.name),
            client: listed.client,
            size: listed.stamp.size,
            is_left_out: !self.is_wanted(&listed.name, newest),
            is_running: lock(&self.0.running).contains_key(&listed.name),
            state: self.state(listed, newest),
        }
    }

    /// What [`Importer::list`] would say about one session now. That only takes some milliseconds,
    /// because everything except for the log is known already. `None` if Copilot doesn't have it.
    ///
    /// If the user has gone on with it in Sepulkit, an import won't change it any more, so it counts
    /// as [imported](FoundState::Imported).
    pub fn look_at(&self, id: SessionId) -> Result<Option<Found>, ImportError> {
        let mut own = self.0.store.list()?.into_iter();
        let own = own.find(|listed| listed.info.id == id);
        let mut has_gone_on = false;
        let mut listed = match own.map(|own| (Source::of(&own.info), own.info)) {
            Some((None, _)) => return Ok(None),
            Some((Some(source), info)) => {
                has_gone_on = info.changed > source.changed;
                let place = copilot::place(&self.0.home, &source.name);
                Listed::known(place, source, &info)
            }
            None => match self.known(id) {
                Ok((listed, _)) => Listed::clone(&listed),
                Err(ImportError::NotFound) => return Ok(None),
                Err(error) => return Err(error),
            },
        };
        listed.stamp = match Stamp::of(&listed.place) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            stamp => stamp?,
        };
        let newest = self.imported()?.remove(&listed.name);
        let mut found = self.found(id, &listed, newest.as_ref());
        let is_older = |newest: Source| SessionId(session_id(&newest.name, newest.copy)) != id;
        if has_gone_on || newest.is_some_and(is_older) {
            // Whatever is being imported goes into another copy.
            found.state = FoundState::Imported;
            found.is_running = false;
        }
        Ok(Some(found))
    }

    fn state(&self, listed: &Listed, newest: Option<&Source>) -> FoundState {
        let outcome = lock(&self.0.results).get(&listed.name).cloned();
        let outcome = outcome.filter(|outcome| outcome.is_about(listed, newest));
        let is_done = outcome.is_some();
        match (outcome.and_then(|outcome| outcome.problem), newest) {
            (Some(problem), _) => FoundState::Failed(problem),
            (None, None) => FoundState::New,
            (None, Some(source)) if is_done || source.is_up_to_date(listed) => FoundState::Imported,
            (None, Some(_)) => FoundState::Outdated,
        }
    }

    /// What the store has from Copilot, by Copilot's IDs. If there are several copies of a
    /// session, only the newest one counts.
    fn imported(&self) -> Result<HashMap<String, Source>, ImportError> {
        let mut sources: HashMap<String, Source> = HashMap::new();
        for listed in self.0.store.list()? {
            let Some(source) = Source::of(&listed.info) else {
                continue;
            };
            match sources.entry(source.name.clone()) {
                Entry::Occupied(known) if known.get().copy > source.copy => {}
                Entry::Occupied(mut known) => drop(known.insert(source)),
                Entry::Vacant(slot) => drop(slot.insert(source)),
            }
        }
        Ok(sources)
    }

    /// Whether the user wants what's new in this session. `newest` is the newest copy of it in the
    /// store. If only an older one was deleted, that one still gets it.
    fn is_wanted(&self, name: &str, newest: Option<&Source>) -> bool {
        let left_out = lock(&self.0.memory).left_out(name);
        left_out.is_none_or(|left_out| newest.is_some_and(|newest| newest.copy > left_out))
    }

    /// What Copilot has with this ID, and which copy that is. The ID of one is as good as that of
    /// another.
    fn known(&self, id: SessionId) -> Result<(Arc<Listed>, u32), ImportError> {
        let find = || lock(&self.0.known).get(&id).cloned();
        if let Some(known) = find() {
            return Ok(known);
        }
        self.list()?;
        find().ok_or(ImportError::NotFound)
    }

    fn source(&self, id: SessionId) -> Result<Option<Source>, ImportError> {
        let listed = self.0.store.list()?;
        let info = listed.iter().find(|listed| listed.info.id == id);
        Ok(info.and_then(|listed| Source::of(&listed.info)))
    }

    /// The end of a session, for someone who wants to see it before it's imported. Takes less than
    /// a second, no matter how large the session is.
    pub fn recent(&self, id: SessionId) -> Result<Recent, ImportError> {
        let (listed, _) = self.known(id)?;
        let models = lock(&self.0.models).clone();
        recent::recent(&self.task(&listed, &models))
    }

    /// Whether these conversations may get so [long](sepulkit_core::agent::ModelChoice::long_context)
    /// that they cost more. It's what the user has chosen in the first one where somebody has chosen
    /// anything. Takes some milliseconds for each.
    pub(crate) fn long_context(&self, sessions: &[SessionId]) -> Option<bool> {
        const PATIENCE: Duration = Duration::from_millis(100);
        sessions.iter().find_map(|session| {
            let (listed, _) = self.known(*session).ok()?;
            let journal = Journal::find(&listed.place).ok()?;
            let choice = Choice::last_of(&journal, PATIENCE).ok()?;
            choice?.long_context
        })
    }

    /// What's different if there may be something new in the log of this session. Get this before you read it,
    /// because Copilot can write more in the meantime.
    pub fn stamp(&self, id: SessionId) -> Result<Stamp, ImportError> {
        let (listed, _) = self.known(id)?;
        Ok(Stamp::of(&listed.place)?)
    }

    /// The log of a session, for someone who wants to read it without an import: from this place on, or from
    /// the start.
    pub fn log(&self, id: SessionId, place: Option<LogPlace>) -> Result<Log, ImportError> {
        let (listed, _) = self.known(id)?;
        Log::open(self.clone(), &listed, place)
    }

    /// Notes down that somebody is reading a log. `None` if Sepulkit hasn't survived that several times, and
    /// nobody wants it all the same.
    pub(crate) fn attempt(&self, name: &str, is_wanted: bool) -> Option<Attempt<'_>> {
        let mut attempts = lock(&self.0.attempts);
        if attempts.are_enough(name) && !is_wanted {
            return None;
        }
        attempts.begin(name);
        Some(Attempt {
            importer: self,
            name: name.to_owned(),
        })
    }

    /// Imports a session, or adds what's new since the last time. If someone else is already doing
    /// that, this waits for them.
    ///
    /// `watch` is told about ten times per second how far it is, and can stop the import with
    /// [`ControlFlow::Break`]. Then nothing has changed. If the user [doesn't
    /// want](Importer::leave_out) this session, it stops, too.
    pub fn import(
        &self,
        id: SessionId,
        mut watch: impl FnMut(Progress) -> ControlFlow<()>,
    ) -> Result<Imported, ImportError> {
        let imported = self.import_if_wanted(id, Who::Waiting, &mut watch)?;
        imported.ok_or(ImportError::Stopped)
    }

    /// It's only half as fast until somebody waits for it. `None` if the user doesn't want this
    /// session (any more).
    pub(crate) fn import_if_wanted(
        &self,
        id: SessionId,
        who: Who,
        watch: Watch<'_>,
    ) -> Result<Option<Imported>, ImportError> {
        let (listed, _) = self.known(id)?;
        let run = self.start_run(&listed.name, who == Who::Waiting, watch)?;
        let newest = self.imported()?.remove(&listed.name);
        // The user may have deleted it while this had to wait.
        if !self.is_wanted(&listed.name, newest.as_ref()) {
            return Ok(None);
        }
        let mut listed = Listed::clone(&listed);
        // Before anything is read. If Copilot writes more in the meantime, there's more to do.
        listed.stamp = Stamp::of(&listed.place)?;
        if self.state(&listed, newest.as_ref()) == FoundState::Imported
            && let Some(source) = newest
        {
            return Ok(Some(Imported {
                session: SessionId(session_id(&source.name, source.copy)),
                what: What::Unchanged,
                totals: source.totals,
            }));
        }
        let newest = newest.map(|newest| newest.copy);
        self.import_now(listed, newest, who, &run.run, watch)
    }

    fn import_now(
        &self,
        listed: Listed,
        newest: Option<u32>,
        who: Who,
        run: &Run,
        watch: Watch<'_>,
    ) -> Result<Option<Imported>, ImportError> {
        let models = lock(&self.0.models).clone();
        let task = self.task(&listed, &models);
        let first = newest.unwrap_or(0);
        let mut is_unwanted = false;
        let mut watch = |progress: Progress| {
            run.done.store(progress.done, Ordering::Relaxed);
            run.total.store(progress.total, Ordering::Relaxed);
            watch(progress)?;
            is_unwanted = run.is_unwanted.load(Ordering::Relaxed);
            match is_unwanted {
                true => ControlFlow::Break(()),
                false => ControlFlow::Continue(()),
            }
        };
        // Somebody may have opened it in the meantime.
        let is_wanted = who != Who::Nobody || run.is_urgent.load(Ordering::Relaxed);
        let result = match self.attempt(&listed.name, is_wanted) {
            Some(_attempt) => task.run(first, &run.is_urgent, &mut watch),
            None => Err(ImportError::TooManyAttempts),
        };
        if is_unwanted && matches!(result, Err(ImportError::Stopped)) {
            return Ok(None);
        }
        if result.as_ref().err().is_none_or(ImportError::is_lasting) {
            let id = |copy: &u32| SessionId(session_id(&listed.name, *copy));
            let newest = match &result {
                // Maybe a new one.
                Ok(imported) => (first..).find(|copy| id(copy) == imported.session),
                Err(_) => newest,
            };
            let outcome = Outcome {
                stamp: listed.stamp,
                title: listed.title.clone(),
                is_archived: listed.is_archived,
                project: listed.project.clone(),
                is_uncertain: listed.is_uncertain,
                newest,
                problem: result.as_ref().err().map(ToString::to_string),
            };
            lock(&self.0.results).insert(listed.name.clone(), outcome);
        }
        result.map(Some)
    }

    /// Waits until nobody else imports this session.
    fn start_run(
        &self,
        name: &str,
        is_urgent: bool,
        watch: Watch<'_>,
    ) -> Result<Running<'_>, ImportError> {
        const PAUSE: Duration = Duration::from_millis(100);
        let mut running = lock(&self.0.running);
        loop {
            let other = match running.entry(name.to_owned()) {
                Entry::Vacant(slot) => {
                    let run = Run {
                        thread: thread::current().id(),
                        done: AtomicU64::new(0),
                        total: AtomicU64::new(0),
                        is_urgent: AtomicBool::new(is_urgent),
                        is_unwanted: AtomicBool::new(false),
                    };
                    let run = slot.insert(Arc::new(run)).clone();
                    return Ok(Running {
                        importer: &self.0,
                        name: name.to_owned(),
                        run,
                    });
                }
                Entry::Occupied(slot) => slot.get().clone(),
            };
            other.is_urgent.fetch_or(is_urgent, Ordering::Relaxed);
            let waited = self.0.finished.wait_timeout(running, PAUSE);
            drop(waited.unwrap_or_else(PoisonError::into_inner));
            let progress = Progress {
                done: other.done.load(Ordering::Relaxed),
                total: other.total.load(Ordering::Relaxed),
            };
            if watch(progress).is_break() {
                return Err(ImportError::Stopped);
            }
            running = lock(&self.0.running);
        }
    }

    /// The user doesn't want this session in Sepulkit, or wants it back. If Sepulkit has several
    /// [copies](Source::copy) of it, the newest one gets what's new for as long as the user wants
    /// that one.
    ///
    /// Has to be called before a session is deleted from the store. Otherwise the next import would
    /// bring it back. If it's being imported right now, that stops, but it can be too late for
    /// that. So delete it in any case.
    pub fn leave_out(&self, id: SessionId, is_left_out: bool) -> Result<(), ImportError> {
        /// An import stops within a fraction of a second, unless it's just being saved.
        const PATIENCE: Duration = Duration::from_secs(10);
        let (name, copy) = match self.source(id)? {
            Some(source) => (source.name, source.copy),
            None => {
                let (listed, copy) = self.known(id)?;
                (listed.name.clone(), copy)
            }
        };
        // Before anything else, so that no other import can start.
        match is_left_out {
            true => lock(&self.0.memory).leave_out(&name, copy)?,
            false => lock(&self.0.memory).bring_back(&name)?,
        }
        let is_wanted = self.is_wanted(&name, self.imported()?.get(&name));
        let running = lock(&self.0.running);
        let Some(run) = running.get(&name).cloned() else {
            return Ok(());
        };
        run.is_unwanted.store(!is_wanted, Ordering::Relaxed);
        // Nobody can wait for himself. That's someone who is just being told about the progress.
        if !is_wanted && run.thread != thread::current().id() {
            let is_running = |running: &mut HashMap<String, Arc<Run>>| {
                let other = running.get(&name);
                other.is_some_and(|other| Arc::ptr_eq(other, &run))
            };
            let finished = &self.0.finished;
            let _ = finished.wait_timeout_while(running, PATIENCE, is_running);
        }
        Ok(())
    }

    /// Looks for sessions in a thread of its own, now and each time that somebody
    /// [asks](Background::look_again). If it `imports_all`, it also imports everything that's new,
    /// one session after the other. It ends when the result is dropped, which waits for the thread.
    ///
    /// `news` is called on that thread, so it shouldn't take long, and it can't drop the result.
    pub fn start(&self, imports_all: bool, news: impl FnMut(News) + Send + 'static) -> Background {
        background::start(self.clone(), imports_all, news)
    }

    fn task<'a>(&'a self, listed: &'a Listed, models: &'a Models) -> Task<'a> {
        Task {
            store: &self.0.store,
            listed,
            models,
            limits: Limits::default(),
        }
    }
}

/// It's noted down for as long as this is there, see [`Importer::attempt`].
pub(crate) struct Attempt<'a> {
    importer: &'a Importer,
    name: String,
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        lock(&self.importer.0.attempts).end(&self.name);
    }
}

/// Lets others know when it's over, also after a panic.
struct Running<'a> {
    importer: &'a Inner,
    name: String,
    run: Arc<Run>,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        lock(&self.importer.running).remove(&self.name);
        self.importer.finished.notify_all();
    }
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // None of them is ever left half changed.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
