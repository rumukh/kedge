//! The folder with all sessions.

use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File, OpenOptions, TryLockError},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use sepulkit_core::{
    agent::{Agent, Output, Saved, Setup, Status},
    blob::{BlobId, Blobs},
    id::{ExecutionId, SessionId},
    time::Timestamp,
};
use serde_json::Value;

use crate::{
    Care, Listed, NewSession, Reader, Session, SessionInfo, StoreError,
    blobs::BlobFiles,
    disk::{Hurry, Safety, remove_database, remove_folder, retry, sync_folder},
    extensions::Extensions,
    file::{SessionFile, parse_session_id},
    index::{Index, Listing},
    said::Said,
};

/// How many files to look into at once.
const READERS: usize = 8;

/// The folder for files that don't count yet.
const UNFINISHED: &str = "unfinished";

/// See [`Store::looks_path`].
const LOOKS: &str = "looks";

/// A folder with sessions. Only one can be open for a folder at a time, on the whole machine.
///
/// Cheap to clone.
#[derive(Clone)]
pub struct Store(pub(crate) Arc<Inner>);

pub(crate) struct Inner {
    folder: PathBuf,
    pub blobs: Arc<BlobFiles>,
    /// How often a session has left content behind, see [`Store::sweep`].
    pub left_behind: AtomicU64,
    index: Mutex<Index>,
    said: Said,
    /// Two agents for one session would do everything twice.
    open: Mutex<HashSet<SessionId>>,
    /// Zero means random.
    seed: AtomicU64,
    safety: Safety,
    pub hurry: Hurry,
    /// Released when the store is dropped or the process dies.
    _lock: File,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let index = self.index.get_mut().unwrap_or_else(PoisonError::into_inner);
        index.leave_log(&self.hurry);
        self.said.leave_log(&self.hurry);
    }
}

impl Store {
    /// Opens the folder, and creates it if it's new.
    ///
    /// After a handover, the previous host may need a moment to let go of it. This waits up to
    /// `patience` for that, then fails with [`StoreError::InUse`].
    pub fn open(folder: &Path, patience: Duration) -> Result<Store, StoreError> {
        Self::open_with(folder, patience, Safety::PowerCut)
    }

    /// Doesn't wait for the disk, and agents choose the same IDs each time. For tests that only
    /// pretend to crash.
    #[doc(hidden)]
    pub fn open_for_simulation(folder: &Path, seed: u64) -> Result<Store, StoreError> {
        // On Unix, a program that another test starts right now also has the lock until it runs.
        let patience = Duration::from_secs(10);
        let store = Self::open_with(folder, patience, Safety::None)?;
        store.0.seed.store(seed.max(1), Ordering::Relaxed);
        Ok(store)
    }

    fn open_with(folder: &Path, patience: Duration, safety: Safety) -> Result<Store, StoreError> {
        let sessions = folder.join("sessions");
        fs::create_dir_all(&sessions)?;
        let lock = lock(&folder.join("lock"), patience)?;
        // Whatever a crash has left there.
        remove_folder(&folder.join(UNFINISHED))?;
        let blobs = BlobFiles::open(&folder.join("blobs"))?;
        let files = session_files(&sessions)?;
        remove_old_looks(&folder.join(LOOKS), &files);
        let index = Index::open(&folder.join("index.db"), &files, safety)?;
        Ok(Store(Arc::new(Inner {
            folder: folder.to_owned(),
            blobs: Arc::new(blobs),
            left_behind: AtomicU64::new(0),
            index: Mutex::new(index),
            said: Said::new(folder.join("said.db"), safety),
            open: Mutex::default(),
            seed: AtomicU64::new(0),
            safety,
            hurry: Hurry::default(),
            _lock: lock,
        })))
    }

    /// Where everything is, also what other parts of Sepulkit keep there.
    pub fn folder(&self) -> &Path {
        &self.0.folder
    }

    /// Keeps the folder locked until the process ends, even if the store is dropped before. So
    /// whoever gets the lock next knows that the process is gone and doesn't use its program
    /// file any more.
    pub fn lock_until_exit(&self) -> Result<(), StoreError> {
        // Both handles share the lock, and nobody ever closes this one.
        std::mem::forget(self.0._lock.try_clone()?);
        Ok(())
    }

    /// From now on, nobody tidies up when a file is closed. That's for a process that's about to end, and that somebody
    /// waits for who goes on with the same folder.
    ///
    /// What's saved is in a log next to each database first, and that's safe. Whoever closes a database as the last one
    /// makes SQLite bring all of it into the database and delete the log, and that waits for the disk several times. On a
    /// hard disk, it was half a second for each session. Without that, the folder is as after a crash: everything is there,
    /// and it's tidied up when somebody closes the same database the next time.
    pub fn leave_logs(&self) {
        self.0.hurry.begin();
    }

    /// Creates a session, [on hold](sepulkit_core::agent::Input::Hold). The client may choose the ID, and can't use
    /// one twice.
    pub fn create(
        &self,
        new: NewSession,
        setup: Setup,
        now: Timestamp,
    ) -> Result<Session, StoreError> {
        self.create_with(new, setup, now, BTreeMap::new())
    }

    /// The same with the [host's own values](SessionInfo::extra). It has them from the beginning, whatever happens.
    pub fn create_with(
        &self,
        new: NewSession,
        setup: Setup,
        now: Timestamp,
        extra: BTreeMap<String, Value>,
    ) -> Result<Session, StoreError> {
        let ticket = self.reserve(new.id)?;
        let path = self.path(new.id);
        if path.exists() {
            if SessionFile::open(&path, self.0.safety)?.is_some() {
                return Err(StoreError::AlreadyExists);
            }
            // Creating it went wrong last time, for example because the disk was full.
            remove_database(&path)?;
        }
        let info = SessionInfo {
            id: new.id,
            title: new.title,
            folder: new.folder,
            created: now,
            changed: now,
            status: Status::Idle,
            grants: Vec::new(),
            extra,
        };
        // If a power cut undoes this, the next start finds the file all the same.
        self.index().mark(new.id, Care::Quick)?;
        let (agent, step) = Agent::new(new.id, new.model, setup, self.seed(), now);
        let file = SessionFile::create(&path, &info, &step.records, self.0.safety)?;
        sync_folder(&self.0.folder.join("sessions"))?;
        self.update_index(&info, false);
        Ok(Session::new(self.clone(), ticket, file, agent, info, false))
    }

    /// Opens a session to go on with it, [on hold](sepulkit_core::agent::Input::Hold). Fast even
    /// for huge sessions, because it only reads what the model still gets.
    ///
    /// The output says which calls were lost when the last host died. Send
    /// [`Input::Release`](sepulkit_core::agent::Input::Release) to let the agent go on.
    ///
    /// If the file is damaged, the session is set aside, and all others still work.
    pub fn session(
        &self,
        id: SessionId,
        setup: Setup,
        now: Timestamp,
    ) -> Result<(Session, Output), StoreError> {
        self.session_with(id, setup, now, Vec::new())
    }

    /// The same if some of what this session has left in the background is still there, because the last
    /// host has handed it over, see [`Saved::alive`](sepulkit_core::agent::Saved::alive).
    pub fn session_with(
        &self,
        id: SessionId,
        setup: Setup,
        now: Timestamp,
        alive: Vec<ExecutionId>,
    ) -> Result<(Session, Output), StoreError> {
        let ticket = self.reserve(id)?;
        let result = self.open_file(id).and_then(|file| {
            let (info, _) = crate::file::read_info(file.db())?.ok_or(StoreError::NotFound)?;
            let saved = Saved {
                alive,
                ..file.saved()?
            };
            let (agent, step) = Agent::restore(id, saved, setup, self.seed(), now)
                .map_err(|error| StoreError::Damaged(error.to_string()))?;
            Ok((file, info, agent, step))
        });
        let (file, info, agent, step) = match result {
            Ok(opened) => opened,
            Err(error) => return Err(self.set_aside_if_damaged(id, error)),
        };
        if agent.is_unfinished() {
            // Usually it's marked already, but not if it was set aside and somebody repaired it.
            self.index().mark(id, Care::Sync)?;
        }
        let mut session = Session::new(self.clone(), ticket, file, agent, info, true);
        let output = session.save(step)?;
        Ok((session, output))
    }

    /// Opens a session only to show it. This also works while it's running.
    pub fn read(&self, id: SessionId) -> Result<Reader, StoreError> {
        let reader = self.open_file(id).map(Reader::new);
        reader.map_err(|error| self.set_aside_if_damaged(id, error))
    }

    /// All sessions, the one that changed last first.
    pub fn list(&self) -> Result<Vec<Listed>, StoreError> {
        let mut listed: Vec<Listed> = self
            .looked_into(|listing| listing.info.is_none() && listing.damaged.is_none())?
            .into_iter()
            .map(|listing| Listed {
                info: listing.info.unwrap_or_else(|| nothing_known(listing.id)),
                damaged: listing.damaged,
            })
            .collect();
        listed.sort_by_key(|listed| std::cmp::Reverse((listed.info.changed, listed.info.id)));
        Ok(listed)
    }

    /// The sessions that may have something left to do, without opening all of them. The host has
    /// to open these when it starts. It may name too many, but never too few.
    pub fn unfinished(&self) -> Result<Vec<SessionId>, StoreError> {
        // After the index was lost, everything is marked, so this looks closer.
        let listings = self.looked_into(|listing| listing.marked && listing.info.is_none())?;
        let marked = listings.into_iter().filter(|listing| listing.marked);
        Ok(marked.map(|listing| listing.id).collect())
    }

    /// Deletes a session and its files. It must not be open. What it may share with others stays until
    /// the next [`Store::sweep`].
    pub fn delete(&self, id: SessionId) -> Result<(), StoreError> {
        let _ticket = self.reserve(id)?;
        let path = self.path(id);
        let is_there = path.exists();
        if is_there {
            self.leave_content_behind();
            remove_folder(&self.scratch_path(id))?;
            remove_folder(&self.branches_folder(id))?;
            remove_file(&self.looks_path(id))?;
            remove_database(&path)?;
            sync_folder(&self.0.folder.join("sessions"))?;
        }
        // Whoever is just reading it finds out that it's gone, so this comes after that. And it can also be
        // a session of another program that's only in there.
        if let Err(error) = self.0.said.forget(id) {
            tracing::warn!(session = %id, %error, "couldn't forget what was said in a session yet");
        }
        match is_there {
            true => self.index().remove(id),
            false => Err(StoreError::NotFound),
        }
    }

    /// Whether the session has a file here. Somebody may be about to delete it.
    pub fn has(&self, id: SessionId) -> bool {
        self.path(id).exists()
    }

    /// The copy of what was said in all sessions.
    pub fn said(&self) -> &Said {
        &self.0.said
    }

    /// Opens the file with the extensions. One per store is enough.
    pub fn extensions(&self) -> Result<Extensions, StoreError> {
        let path = self.0.folder.join("extensions.db");
        Extensions::open(&path, self.0.safety, self.0.hurry.clone())
    }

    pub fn blobs(&self) -> Arc<dyn Blobs> {
        self.0.blobs.clone()
    }

    /// Whether there's content with this hash and size. If so, it stays for long enough to save it in
    /// a session. Unlike [`Blobs::read`], this doesn't look into it.
    pub fn has_blob(&self, id: &BlobId, size: u64) -> bool {
        self.0.blobs.has(id, size)
    }

    /// The folder for [`ToolContext::scratch`](sepulkit_core::tool::ToolContext::scratch). Creates
    /// it if necessary.
    pub fn scratch(&self, id: SessionId) -> Result<PathBuf, StoreError> {
        let path = self.scratch_path(id);
        fs::create_dir_all(&path)?;
        Ok(path)
    }

    /// Where that folder is, whether it exists or not.
    pub fn scratch_path(&self, id: SessionId) -> PathBuf {
        self.0.folder.join("scratch").join(id.to_string())
    }

    /// The host can remember there what it has seen of the project in the last turn, until that's in the session. It goes
    /// with the session.
    pub fn looks_path(&self, id: SessionId) -> PathBuf {
        self.0.folder.join(LOOKS).join(format!("{id}.log"))
    }

    fn seed(&self) -> u64 {
        match self.0.seed.load(Ordering::Relaxed) {
            // The second half of an ID is random.
            0 => SessionId::new().0.as_u64_pair().1,
            _ => self.0.seed.fetch_add(1, Ordering::Relaxed),
        }
    }

    pub(crate) fn index(&self) -> MutexGuard<'_, Index> {
        // Every change is one SQL statement, so a panic can't leave anything half done.
        let index = &self.0.index;
        index.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// If this fails, the mark stays, and somebody will look into the file again.
    pub(crate) fn update_index(&self, info: &SessionInfo, marked: bool) {
        if let Err(error) = self.index().update(info, marked) {
            tracing::warn!(session = %info.id, %error, "couldn't update the list of sessions");
        }
    }

    pub(crate) fn path(&self, id: SessionId) -> PathBuf {
        self.0.folder.join("sessions").join(format!("{id}.db"))
    }

    pub(crate) fn branches_folder(&self, id: SessionId) -> PathBuf {
        self.0.folder.join("branches").join(id.to_string())
    }

    pub(crate) fn unfinished_folder(&self) -> PathBuf {
        self.0.folder.join(UNFINISHED)
    }

    pub(crate) fn safety(&self) -> Safety {
        self.0.safety
    }

    pub(crate) fn reserve(&self, id: SessionId) -> Result<Ticket, StoreError> {
        let mut open = lock_open(&self.0);
        if !open.insert(id) {
            return Err(StoreError::AlreadyOpen);
        }
        drop(open);
        Ok(Ticket {
            store: self.0.clone(),
            id,
        })
    }

    fn open_file(&self, id: SessionId) -> Result<SessionFile, StoreError> {
        let path = self.path(id);
        if !path.exists() {
            self.index().remove(id)?;
            return Err(StoreError::NotFound);
        }
        // Sepulkit may have died while creating it, and then nobody was told that it exists.
        let file = SessionFile::open(&path, self.0.safety)?.ok_or(StoreError::NotFound)?;
        self.0.hurry.leave_log(file.db());
        Ok(file)
    }

    fn set_aside_if_damaged(&self, id: SessionId, error: StoreError) -> StoreError {
        if let StoreError::Damaged(problem) = &error
            && let Err(error) = self.index().set_damaged(id, problem)
        {
            tracing::warn!(session = %id, %error, "couldn't note that a session is damaged");
        }
        error
    }

    /// The index, after looking into the files that this is necessary for.
    fn looked_into(
        &self,
        is_necessary: impl Fn(&Listing) -> bool,
    ) -> Result<Vec<Listing>, StoreError> {
        let listings = self.index().all()?;
        let ids: Vec<SessionId> = listings
            .iter()
            .filter(|listing| is_necessary(listing))
            .map(|listing| listing.id)
            .collect();
        if ids.is_empty() {
            return Ok(listings);
        }
        let share = ids.len().div_ceil(READERS);
        thread::scope(|scope| {
            for ids in ids.chunks(share) {
                scope.spawn(|| ids.iter().for_each(|id| self.look_into(*id)));
            }
        });
        self.index().all()
    }

    fn look_into(&self, id: SessionId) {
        let is_open = || lock_open(&self.0).contains(&id);
        if is_open() {
            return;
        }
        let info = self
            .open_file(id)
            .and_then(|file| crate::file::read_info(file.db()));
        match info {
            // Its owner knows better.
            _ if is_open() => {}
            Ok(Some((info, unfinished))) => self.update_index(&info, unfinished),
            Ok(None) | Err(StoreError::NotFound) => {
                if let Err(error) = self.index().remove(id) {
                    tracing::warn!(session = %id, %error, "couldn't remove an empty session");
                }
            }
            Err(error) => {
                let error = self.set_aside_if_damaged(id, error);
                tracing::warn!(session = %id, %error, "couldn't look into a session");
            }
        }
    }
}

/// Keeps anyone else from opening the session.
pub(crate) struct Ticket {
    store: Arc<Inner>,
    id: SessionId,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        lock_open(&self.store).remove(&self.id);
    }
}

fn lock_open(store: &Inner) -> MutexGuard<'_, HashSet<SessionId>> {
    store.open.lock().unwrap_or_else(PoisonError::into_inner)
}

fn lock(path: &Path, patience: Duration) -> Result<File, StoreError> {
    let file = retry(|| {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
    })?;
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if start.elapsed() < patience => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(TryLockError::WouldBlock) => return Err(StoreError::InUse),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}

fn remove_file(file: &Path) -> Result<(), StoreError> {
    if file.exists() {
        retry(|| fs::remove_file(file))?;
    }
    Ok(())
}

/// An earlier version doesn't know these, so it leaves them behind when it deletes a session.
fn remove_old_looks(folder: &Path, sessions: &HashSet<SessionId>) {
    for file in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = file.file_name();
        let id = name.to_str().and_then(|name| name.strip_suffix(".log"));
        let id = id.and_then(parse_session_id);
        if id.is_none_or(|id| !sessions.contains(&id))
            && let Err(error) = remove_file(&file.path())
        {
            tracing::warn!(%error, "couldn't remove what was seen in a session that's gone");
        }
    }
}

fn session_files(folder: &Path) -> Result<HashSet<SessionId>, StoreError> {
    let mut ids = HashSet::new();
    for file in fs::read_dir(folder)? {
        let name = file?.file_name();
        let id = name.to_str().and_then(|name| name.strip_suffix(".db"));
        ids.extend(id.and_then(parse_session_id));
    }
    Ok(ids)
}

fn nothing_known(id: SessionId) -> SessionInfo {
    SessionInfo {
        id,
        title: String::new(),
        folder: PathBuf::new(),
        created: Timestamp::default(),
        changed: Timestamp::default(),
        status: Status::Idle,
        grants: Vec::new(),
        extra: Default::default(),
    }
}
