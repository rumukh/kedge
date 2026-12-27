//! All imports of a host.

use std::{
    collections::{HashMap, hash_map::Entry},
    fs,
    ops::ControlFlow,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, ThreadId},
    time::Duration,
};

use kedge_core::{agent::Limits, id::SessionId, model::ModelInfo};
use kedge_store::Store;

use crate::{
    Background, Found, FoundState, ImportError, Imported, List, Models, News, Progress, Recent,
    Source, What, background,
    copilot::{self, Listed, Stamp},
    import::{Task, Watch},
    memory::Memory,
    names::session_id,
    recent,
};

/// Brings the sessions of Copilot into a store. Cheap to clone, and any thread can use it.
///
/// All calls block, so don't make them on an async thread.
#[derive(Clone)]
pub struct Importer(Arc<Inner>);

struct Inner {
    store: Store,
    /// Copilot's.
    home: PathBuf,
    /// Kedge's own, for short-lived files.
    scratch: PathBuf,
    models: Mutex<Models>,
    memory: Mutex<Memory>,
    /// What the last look has found.
    known: Mutex<HashMap<SessionId, Arc<Listed>>>,
    results: Mutex<HashMap<SessionId, Outcome>>,
    running: Mutex<HashMap<SessionId, Arc<Run>>>,
    /// Someone has finished.
    finished: Condvar,
}

/// How the last import of a session went.
#[derive(Clone)]
struct Outcome {
    /// What there was to import.
    stamp: Stamp,
    title: String,
    /// See [`Listed::is_uncertain`].
    is_uncertain: bool,
    problem: Option<String>,
}

impl Outcome {
    fn is_about(&self, listed: &Listed) -> bool {
        let has_same_title = self.title == listed.title && !self.is_uncertain;
        self.stamp == listed.stamp && (has_same_title || listed.is_uncertain)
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

impl Importer {
    /// `None` if there's no Copilot on this computer.
    ///
    /// `folder` is a folder of Kedge, for what has to be remembered and for short-lived files.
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

    /// Looks for sessions. That takes a few tenths of a second, because it doesn't read any logs.
    pub fn list(&self) -> Result<List, ImportError> {
        let (listed, problems) = copilot::list(&self.0.home, &self.0.scratch)?;
        let imported = self.imported()?;
        let mut known = HashMap::new();
        let mut sessions = Vec::new();
        for listed in listed {
            let id = SessionId(session_id(&listed.name, 0));
            let newest = imported.get(&listed.name);
            let state = self.state(id, &listed, newest);
            sessions.push(Found {
                id,
                title: listed.title.clone(),
                folder: listed.folder.clone(),
                created: listed.created,
                changed: listed.changed,
                is_archived: listed.is_archived,
                client: listed.client,
                size: listed.stamp.size,
                is_left_out: !self.is_wanted(&listed.name, newest),
                state,
            });
            known.insert(id, Arc::new(listed));
        }
        sessions.sort_by_key(|found| std::cmp::Reverse((found.changed, found.id)));
        *lock(&self.0.known) = known;
        Ok(List { sessions, problems })
    }

    fn state(&self, id: SessionId, listed: &Listed, source: Option<&Source>) -> FoundState {
        let outcome = lock(&self.0.results).get(&id).cloned();
        let outcome = outcome.filter(|outcome| outcome.is_about(listed));
        let is_done = outcome.is_some();
        match (outcome.and_then(|outcome| outcome.problem), source) {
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

    /// What Copilot has with this ID. The ID of a copy is as good as the one of the original.
    fn known(&self, id: SessionId) -> Result<Arc<Listed>, ImportError> {
        let find = |id| lock(&self.0.known).get(&id).cloned();
        if let Some(listed) = find(id) {
            return Ok(listed);
        }
        let source = self.source(id)?;
        let original = source.map_or(id, |source| SessionId(session_id(&source.name, 0)));
        if let Some(listed) = find(original) {
            return Ok(listed);
        }
        self.list()?;
        find(original).ok_or(ImportError::NotFound)
    }

    fn source(&self, id: SessionId) -> Result<Option<Source>, ImportError> {
        let listed = self.0.store.list()?;
        let info = listed.iter().find(|listed| listed.info.id == id);
        Ok(info.and_then(|listed| Source::of(&listed.info)))
    }

    /// The end of a session, for someone who wants to see it before it's imported. Takes less than
    /// a second, no matter how large the session is.
    pub fn recent(&self, id: SessionId) -> Result<Recent, ImportError> {
        let listed = self.known(id)?;
        let models = lock(&self.0.models).clone();
        recent::recent(&self.task(&listed, &models))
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
        let imported = self.import_if_wanted(id, true, &mut watch)?;
        imported.ok_or(ImportError::Stopped)
    }

    /// If it isn't urgent, it's only half as fast until somebody waits for it. `None` if the user
    /// doesn't want this session (any more).
    pub(crate) fn import_if_wanted(
        &self,
        id: SessionId,
        is_urgent: bool,
        watch: Watch<'_>,
    ) -> Result<Option<Imported>, ImportError> {
        let listed = self.known(id)?;
        let id = SessionId(session_id(&listed.name, 0));
        let run = self.start_run(id, is_urgent, watch)?;
        let newest = self.imported()?.remove(&listed.name);
        // The user may have deleted it while this had to wait.
        if !self.is_wanted(&listed.name, newest.as_ref()) {
            return Ok(None);
        }
        match self.import_now(id, &listed, newest, &run.run, watch) {
            Err(ImportError::Stopped) if run.run.is_unwanted.load(Ordering::Relaxed) => Ok(None),
            result => result.map(Some),
        }
    }

    fn import_now(
        &self,
        id: SessionId,
        listed: &Listed,
        newest: Option<Source>,
        run: &Run,
        watch: Watch<'_>,
    ) -> Result<Imported, ImportError> {
        let mut listed = listed.clone();
        // Before anything is read. If Copilot writes more in the meantime, there's more to do.
        listed.stamp = Stamp::of(&listed.place)?;
        let first = newest.as_ref().map_or(0, |newest| newest.copy);
        if self.state(id, &listed, newest.as_ref()) == FoundState::Imported
            && let Some(source) = newest
        {
            return Ok(Imported {
                session: SessionId(session_id(&source.name, source.copy)),
                what: What::Unchanged,
                totals: source.totals,
            });
        }
        let models = lock(&self.0.models).clone();
        let task = self.task(&listed, &models);
        let result = task.run(first, &run.is_urgent, &mut |progress| {
            run.done.store(progress.done, Ordering::Relaxed);
            run.total.store(progress.total, Ordering::Relaxed);
            watch(progress)?;
            match run.is_unwanted.load(Ordering::Relaxed) {
                true => ControlFlow::Break(()),
                false => ControlFlow::Continue(()),
            }
        });
        if result.as_ref().err().is_none_or(ImportError::is_lasting) {
            let outcome = Outcome {
                stamp: listed.stamp,
                title: listed.title,
                is_uncertain: listed.is_uncertain,
                problem: result.as_ref().err().map(ToString::to_string),
            };
            lock(&self.0.results).insert(id, outcome);
        }
        result
    }

    /// Waits until nobody else imports this session.
    fn start_run(
        &self,
        id: SessionId,
        is_urgent: bool,
        watch: Watch<'_>,
    ) -> Result<Running<'_>, ImportError> {
        const PAUSE: Duration = Duration::from_millis(100);
        let mut running = lock(&self.0.running);
        loop {
            let other = match running.entry(id) {
                Entry::Vacant(slot) => {
                    let run = Run {
                        thread: thread::current().id(),
                        done: AtomicU64::new(0),
                        total: AtomicU64::new(0),
                        is_urgent: AtomicBool::new(is_urgent),
                        is_unwanted: AtomicBool::new(false),
                    };
                    let run = slot.insert(Arc::new(run)).clone();
                    let importer = &self.0;
                    return Ok(Running { importer, id, run });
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

    /// The user doesn't want this session in Kedge, or wants it back. If Kedge has several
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
            None => (self.known(id)?.name.clone(), 0),
        };
        // Before anything else, so that no other import can start.
        match is_left_out {
            true => lock(&self.0.memory).leave_out(&name, copy)?,
            false => lock(&self.0.memory).bring_back(&name)?,
        }
        let is_wanted = self.is_wanted(&name, self.imported()?.get(&name));
        let original = SessionId(session_id(&name, 0));
        let running = lock(&self.0.running);
        let Some(run) = running.get(&original).cloned() else {
            return Ok(());
        };
        run.is_unwanted.store(!is_wanted, Ordering::Relaxed);
        // Nobody can wait for himself. That's someone who is just being told about the progress.
        if !is_wanted && run.thread != thread::current().id() {
            let is_running = |running: &mut HashMap<SessionId, Arc<Run>>| {
                running
                    .get(&original)
                    .is_some_and(|it| Arc::ptr_eq(it, &run))
            };
            let finished = &self.0.finished;
            let _ = finished.wait_timeout_while(running, PATIENCE, is_running);
        }
        Ok(())
    }

    /// Imports everything that's new in a thread of its own, one session after the other. It ends
    /// when the result is dropped, which waits for the thread.
    ///
    /// `news` is called on that thread, so it shouldn't take long, and it can't drop the result.
    pub fn start(&self, news: impl FnMut(News) + Send + 'static) -> Background {
        background::start(self.clone(), news)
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

/// Lets others know when it's over, also after a panic.
struct Running<'a> {
    importer: &'a Inner,
    id: SessionId,
    run: Arc<Run>,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        lock(&self.importer.running).remove(&self.id);
        self.importer.finished.notify_all();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // None of them is ever left half changed.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
