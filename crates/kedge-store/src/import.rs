//! Writes what another program has recorded.
//!
//! The result is a session like any other, so everything that reads sessions works with it. It can
//! have [branches](Branch). Each is a conversation of its own, in a file of the same kind.
//!
//! A new file only gets its name once it's complete. One that's there already changes in a single
//! transaction. So whoever reads it sees all of an import or nothing. But a session and its
//! branches are several files. If Kedge dies after some of them, the session is
//! [torn](Import::is_torn).

use std::{fs, ops::ControlFlow, path::PathBuf};

use kedge_core::{
    agent::{Entry, ModelChoice, Record, Stretch, TurnHead},
    id::{ExecutionId, PromptId, SessionId},
    time::Timestamp,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Reader, SessionInfo, Store, StoreError,
    disk::{Safety, open_database, publish, remove_database, retry, sync_folder},
    file::{SessionFile, read_branches, read_heads, read_info},
    store::Ticket,
};

/// Another conversation that belongs to a session, see [`Store::branch`]. It can only be read.
///
/// This is stored, so new fields need a default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Branch {
    /// As unique as the ID of a session.
    pub id: SessionId,
    pub title: String,
    pub origin: Origin,
    pub created: Timestamp,
    pub changed: Timestamp,
}

/// Why a session has a [`Branch`]. An older version doesn't show a branch if it doesn't know this.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// What a sub-agent did. `call` is the one that started it, if that's known. It's in the
    /// session, or in the branch `caller` if that was another sub-agent.
    Agent {
        call: Option<ExecutionId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caller: Option<SessionId>,
    },
    /// The user went back from here and took another way. `after` is the last turn that both have,
    /// or `None` if they have none. The branch has everything from the beginning.
    Left { after: Option<PromptId> },
}

/// Writes one session and its branches. In the meantime, everyone can read the session, but nobody
/// can open it.
pub struct Import {
    store: Store,
    session: SessionId,
    _ticket: Ticket,
}

impl Import {
    pub(crate) fn new(store: Store, session: SessionId, ticket: Ticket) -> Self {
        Self {
            store,
            session,
            _ticket: ticket,
        }
    }

    /// The session, to go on with it. `None` if it isn't there yet.
    pub fn session(&self) -> Result<Option<Recording<'_>>, StoreError> {
        self.open(self.store.path(self.session), true)
    }

    /// Starts with an empty session. If there's one already, this replaces it in the end.
    pub fn new_session(&self) -> Result<Recording<'_>, StoreError> {
        self.start(self.store.path(self.session), true)
    }

    /// The same as [`Import::session`] for a branch.
    pub fn branch(&self, id: SessionId) -> Result<Option<Recording<'_>>, StoreError> {
        self.open(self.store.branch_path(self.session, id), false)
    }

    /// The same as [`Import::new_session`] for a branch. The session has to
    /// [know](Recording::add_branch) it.
    pub fn new_branch(&self, id: SessionId) -> Result<Recording<'_>, StoreError> {
        self.start(self.store.branch_path(self.session, id), false)
    }

    /// Lets the session that's there now know these branches, before anything of it is replaced.
    pub fn add_branches(&self, branches: &[Branch]) -> Result<(), StoreError> {
        let session = SessionFile::open(&self.store.path(self.session), self.safety())?;
        let session = session.ok_or(StoreError::NotFound)?;
        session.start_change()?;
        for branch in branches {
            session.add_branch(branch)?;
        }
        session.commit()
    }

    /// Saves the session, or one of its branches, as it is now under another ID, because it's about
    /// to be replaced. The new session has to [know](Recording::add_branch) it.
    ///
    /// Branches that were kept like that before take the place of the originals in it.
    pub fn keep(
        &self,
        which: Option<SessionId>,
        branch: &Branch,
        instead: &[(SessionId, Branch)],
    ) -> Result<(), StoreError> {
        let path = match which {
            Some(id) => self.store.branch_path(self.session, id),
            None => self.store.path(self.session),
        };
        let session = open_database(&path, false, self.safety())?;
        let unfinished = self.unfinished(branch.id)?;
        remove_database(&unfinished)?;
        let name = unfinished
            .to_str()
            .ok_or_else(|| StoreError::Disk("the name of the folder isn't valid Unicode".into()))?;
        session.execute("VACUUM INTO ?1", [name])?;
        drop(session);

        let copy = SessionFile::open(&unfinished, Safety::None)?.ok_or(StoreError::NotFound)?;
        let (info, _) = read_info(copy.db())?.ok_or(StoreError::NotFound)?;
        copy.start_change()?;
        copy.set_info(&SessionInfo {
            id: branch.id,
            title: branch.title.clone(),
            created: branch.created,
            changed: branch.changed,
            ..info
        })?;
        for (original, kept) in instead {
            copy.remove_branch(*original)?;
            copy.add_branch(kept)?;
        }
        copy.commit()?;
        drop(copy);
        let path = self.store.branch_path(self.session, branch.id);
        self.publish(&unfinished, &path)
    }

    /// Whether Kedge died when some branches were finished, but not the session. Then they may have
    /// more than the session knows, and it has to be written from the start.
    pub fn is_torn(&self) -> bool {
        self.mark().exists()
    }

    /// Exists for as long as the session may be torn.
    fn mark(&self) -> PathBuf {
        self.store.branches_folder(self.session).join("torn")
    }

    fn open(&self, path: PathBuf, is_listed: bool) -> Result<Option<Recording<'_>>, StoreError> {
        if !path.exists() {
            return Ok(None);
        }
        let Some(file) = SessionFile::open(&path, self.safety())? else {
            return Ok(None);
        };
        file.start_change()?;
        Ok(Some(Recording {
            file: Some(file),
            unfinished: None,
            path,
            is_listed,
            import: self,
        }))
    }

    fn start(&self, path: PathBuf, is_listed: bool) -> Result<Recording<'_>, StoreError> {
        let id = path.file_stem().and_then(|name| name.to_str());
        let id = id.and_then(crate::file::parse_session_id);
        let unfinished = self.unfinished(id.unwrap_or(self.session))?;
        Ok(Recording {
            file: Some(SessionFile::start_new(&unfinished)?),
            unfinished: Some(unfinished),
            path,
            is_listed,
            import: self,
        })
    }

    fn unfinished(&self, id: SessionId) -> Result<PathBuf, StoreError> {
        let folder = self.store.unfinished_folder();
        fs::create_dir_all(&folder)?;
        Ok(folder.join(format!("{id}.db")))
    }

    fn publish(
        &self,
        unfinished: &std::path::Path,
        path: &std::path::Path,
    ) -> Result<(), StoreError> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        publish(unfinished, path, self.safety())
    }

    fn safety(&self) -> Safety {
        self.store.safety()
    }
}

/// A conversation that's being written. Nothing of it counts before [`Recording::finish`].
pub struct Recording<'a> {
    /// `None` only at the very end.
    file: Option<SessionFile>,
    /// Where it is until it's complete. `None` if it was there before.
    unfinished: Option<PathBuf>,
    path: PathBuf,
    /// Sessions are in the list, but branches aren't.
    is_listed: bool,
    import: &'a Import,
}

impl Recording<'_> {
    fn file(&self) -> Result<&SessionFile, StoreError> {
        self.file.as_ref().ok_or(StoreError::NotFound)
    }

    /// Closes a new file for a while, because not too many can be open at once. Until it's
    /// [resumed](Recording::resume), nothing else works. One that was there before stays open,
    /// because nobody may see half of a change.
    pub fn pause(&mut self) -> Result<(), StoreError> {
        if self.unfinished.is_none() {
            return Ok(());
        }
        self.file.take().map_or(Ok(()), SessionFile::pause)
    }

    pub fn resume(&mut self) -> Result<(), StoreError> {
        if let (None, Some(unfinished)) = (&self.file, &self.unfinished) {
            self.file = Some(SessionFile::go_on_with_new(unfinished)?);
        }
        Ok(())
    }

    /// What it was before this import. `None` if it's new.
    pub fn info(&self) -> Result<Option<SessionInfo>, StoreError> {
        if self.unfinished.is_some() {
            return Ok(None);
        }
        Ok(read_info(self.file()?.db())?.map(|(info, _)| info))
    }

    /// What the last import has given to [`Recording::finish`]. `None` if there was none.
    pub fn state(&self) -> Result<Option<Value>, StoreError> {
        self.file()?.import_state()
    }

    /// Adds records at the end.
    pub fn add(&mut self, entries: &[Entry]) -> Result<(), StoreError> {
        self.file.as_mut().ok_or(StoreError::NotFound)?.add(entries)
    }

    /// The number of the last record. Zero if there's none yet.
    pub fn last(&self) -> Result<i64, StoreError> {
        self.file()?.last()
    }

    /// Removes this record and all after it. There must be no start of a turn among them.
    pub fn take_back(&mut self, first: i64) -> Result<(), StoreError> {
        let file = self.file.as_mut().ok_or(StoreError::NotFound)?;
        file.take_back(first)
    }

    /// What an agent has added after this record.
    pub fn since(&self, last: i64) -> Result<Since, StoreError> {
        since(self.file()?, last)
    }

    /// The kind of a record, and all of it as it was saved. If two recordings of the same source
    /// have the same one with the same number, they also have the same ones before it.
    pub fn raw_record(&self, number: i64) -> Result<Option<(String, String)>, StoreError> {
        self.file()?.raw_record(number)
    }

    /// Goes through all records, the newest first, for as long as `visit` wants to.
    pub fn go_back(&self, visit: impl FnMut(Entry) -> ControlFlow<()>) -> Result<(), StoreError> {
        self.file()?.go_back(visit)
    }

    /// The newest fresh stretch, complete.
    pub fn newest_stretch(&self) -> Result<Option<Stretch>, StoreError> {
        self.file()?.newest_stretch()
    }

    /// The same as [`Reader::heads`].
    pub fn heads(
        &self,
        before: Option<PromptId>,
        newest: usize,
    ) -> Result<Vec<TurnHead>, StoreError> {
        read_heads(self.file()?.db(), before, newest)
    }

    /// The IDs of all turns, oldest first.
    pub fn turns(&self) -> Result<Vec<PromptId>, StoreError> {
        self.file()?.turns()
    }

    /// The same as [`Reader::branches`].
    pub fn branches(&self) -> Result<Vec<Branch>, StoreError> {
        read_branches(self.file()?.db())
    }

    /// Lets the session know a branch, or something new about it.
    pub fn add_branch(&self, branch: &Branch) -> Result<(), StoreError> {
        self.file()?.add_branch(branch)
    }

    /// Lets the session forget a branch. Its file stays until there's a new one with this ID.
    pub fn forget_branch(&self, id: SessionId) -> Result<(), StoreError> {
        self.file()?.remove_branch(id)
    }

    /// Makes it count, all at once. The branches of a session have to be finished before it.
    ///
    /// The next import gets `state`, see [`Recording::state`].
    pub fn finish(mut self, info: &SessionInfo, state: &Value) -> Result<(), StoreError> {
        let store = &self.import.store;
        let file = self.file.take().ok_or(StoreError::NotFound)?;
        file.set_info(info)?;
        file.set_import_state(state)?;
        if self.is_listed && self.path.exists() {
            // If Kedge dies now, somebody will look into it again.
            store.index().mark(info.id)?;
        }
        let mark = self.import.mark();
        let is_there = store.path(self.import.session).exists();
        if !self.is_listed && is_there && !mark.exists() {
            fs::create_dir_all(store.branches_folder(self.import.session))?;
            fs::File::create(&mark)?.sync_all()?;
            sync_folder(&store.branches_folder(self.import.session))?;
        }
        match &self.unfinished {
            Some(unfinished) => {
                if self.path.exists() {
                    store.leave_content_behind();
                }
                file.complete()?;
                self.import.publish(unfinished, &self.path)?;
            }
            None => file.commit()?,
        }
        if self.is_listed {
            store.update_index(info, false);
            if mark.exists()
                && let Err(error) = retry(|| fs::remove_file(&mark))
            {
                // Then the next import writes everything once more.
                tracing::warn!(%error, "couldn't remove a mark");
            }
        }
        Ok(())
    }
}

impl Drop for Recording<'_> {
    fn drop(&mut self) {
        // Closing the file also takes back what isn't committed.
        self.file = None;
        if let Some(unfinished) = &self.unfinished
            && let Err(error) = remove_database(unfinished)
        {
            tracing::warn!(%error, "couldn't remove an unfinished file");
        }
    }
}

/// See [`Recording::since`].
pub(crate) fn since(file: &SessionFile, last: i64) -> Result<Since, StoreError> {
    if file.last()? <= last {
        return Ok(Since::Nothing);
    }
    if file.has_more_since(last)? {
        return Ok(Since::More);
    }
    let newest = file.entries(last + 1)?.pop();
    Ok(match newest.map(|entry| entry.record) {
        Some(Record::ModelChosen(model)) => Since::Model(model),
        _ => Since::More,
    })
}

/// What an agent has added to an imported session.
#[derive(Clone, Debug, PartialEq)]
pub enum Since {
    Nothing,
    /// The user has only chosen another model.
    Model(ModelChoice),
    More,
}

impl Store {
    /// Starts to write a session that another program has recorded. Fails with
    /// [`StoreError::AlreadyOpen`] while the session is open.
    pub fn import(&self, id: SessionId) -> Result<Import, StoreError> {
        let ticket = self.reserve(id)?;
        Ok(Import::new(self.clone(), id, ticket))
    }

    /// Opens a branch of a session to show it, see [`Reader::branches`].
    pub fn branch(&self, session: SessionId, branch: SessionId) -> Result<Reader, StoreError> {
        let path = self.branch_path(session, branch);
        if !path.exists() {
            return Err(StoreError::NotFound);
        }
        let file = SessionFile::open(&path, self.safety())?;
        file.map(Reader::new).ok_or(StoreError::NotFound)
    }

    fn branch_path(&self, session: SessionId, branch: SessionId) -> PathBuf {
        self.branches_folder(session).join(format!("{branch}.db"))
    }
}
