//! Shows what a session contains.

use std::{collections::HashMap, ops::RangeBounds};

use sepulkit_core::{
    agent::{CallEnded, Changed, Entry, Kept, Turn, TurnHead},
    id::{ExecutionId, PromptId},
    message::Cost,
    time::Timestamp,
};
use serde_json::Value;

use crate::{
    AllChanged, Branch, CallHead, SessionInfo, Since, Spent, StoreError,
    file::{
        SessionFile, read_all_changed, read_branches, read_call, read_call_heads, read_changed,
        read_cost, read_heads, read_info, read_kept, read_said, read_starts, read_times_kept,
        read_turn,
    },
    import::since,
};

/// Shows what a session contains, also while it's running. It has its own connection, so it
/// never holds up the agent.
pub struct Reader(SessionFile);

impl Reader {
    pub(crate) fn new(file: SessionFile) -> Self {
        Self(file)
    }

    pub fn info(&self) -> Result<SessionInfo, StoreError> {
        let info = read_info(self.0.db())?;
        info.map(|(info, _)| info).ok_or(StoreError::NotFound)
    }

    /// Turns without their content, oldest first: the newest ones, or the newest ones before
    /// another turn.
    pub fn heads(
        &self,
        before: Option<PromptId>,
        newest: usize,
    ) -> Result<Vec<TurnHead>, StoreError> {
        read_heads(self.0.db(), before, newest)
    }

    /// One turn. So that it's quick even with hundreds of calls, outputs of more than
    /// [`LARGEST_SHOWN`](sepulkit_core::agent::LARGEST_SHOWN) bytes are left out. [`Reader::call`]
    /// gets them.
    ///
    /// If the turn is running, the reply that's still being written is missing, see
    /// [`Session::running_turn`](crate::Session::running_turn).
    pub fn turn(&self, id: PromptId) -> Result<Option<Turn>, StoreError> {
        read_turn(self.0.db(), id)
    }

    /// What has changed in this turn, see [`Record::Changed`](sepulkit_core::agent::Record::Changed), complete. `None` if
    /// the host hasn't said anything about it.
    pub fn changed(&self, turn: PromptId) -> Result<Option<Changed>, StoreError> {
        read_changed(self.0.db(), turn)
    }

    /// The same for several turns, such as `..=turn`. They always begin with the first one.
    pub fn all_changed(&self, turns: impl RangeBounds<PromptId>) -> Result<AllChanged, StoreError> {
        read_all_changed(self.0.db(), turns.end_bound())
    }

    /// Other conversations that belong to this one, such as those of sub-agents. The oldest first.
    /// [`Store::branch`](crate::Store::branch) opens them.
    pub fn branches(&self) -> Result<Vec<Branch>, StoreError> {
        read_branches(self.0.db())
    }

    /// What the last import has left for the next one, see [`Recording::state`]. `None` if the
    /// session wasn't imported.
    ///
    /// [`Recording::state`]: crate::Recording::state
    pub fn import_state(&self) -> Result<Option<Value>, StoreError> {
        self.0.import_state()
    }

    /// The same as [`Recording::since`](crate::Recording::since).
    pub fn since(&self, last: i64) -> Result<Since, StoreError> {
        since(&self.0, last)
    }

    /// All records from this one on, complete. The first one is number 1.
    #[doc(hidden)]
    pub fn log(&self, first: i64) -> Result<Vec<Entry>, StoreError> {
        self.0.entries(first)
    }

    /// What the session has cost. If it was paid in several units, it's the one of the newest turn.
    pub fn cost(&self) -> Result<Option<Spent>, StoreError> {
        read_cost(self.0.db())
    }

    /// What was paid after each turn only to keep the conversation in the server's cache. It isn't
    /// in the usage of the turn. Turns without that are missing.
    pub fn costs_of_keeping(&self) -> Result<HashMap<PromptId, Cost>, StoreError> {
        read_kept(self.0.db())
    }

    /// The times in which the conversation was only kept, and whether that has helped. The oldest comes first.
    pub fn times_kept(&self) -> Result<Vec<Kept>, StoreError> {
        read_times_kept(self.0.db())
    }

    /// Calls that have ended, the newest first: all, or those whose ID ends like this. If there's a
    /// call in `before`, they have ended before that one.
    pub fn calls(
        &self,
        id_ends_with: Option<&str>,
        before: Option<ExecutionId>,
        newest: usize,
    ) -> Result<Vec<CallHead>, StoreError> {
        read_call_heads(self.0.db(), id_ends_with, before, newest)
    }

    /// Everything a call has returned. `None` if it hasn't ended.
    pub fn call(&self, id: ExecutionId) -> Result<Option<CallEnded>, StoreError> {
        Ok(self.end_of_call(id)?.map(|(_, ended)| ended))
    }

    /// The same, and when that was.
    pub fn end_of_call(
        &self,
        id: ExecutionId,
    ) -> Result<Option<(Timestamp, CallEnded)>, StoreError> {
        read_call(self.0.db(), id)
    }

    /// The next records after this one in which somebody has said something, with their numbers: the
    /// starts of turns, replies, and calls that the user didn't allow. Records that can't be read are left
    /// out.
    pub fn said(&self, after: i64, most: usize) -> Result<Vec<(i64, Entry)>, StoreError> {
        read_said(self.0.db(), after, most)
    }

    /// The numbers of the records with which these turns start: the first and the last one whose ID ends like
    /// this. `None` if there's none.
    pub fn starts_of_turns(&self, id_ends_with: &str) -> Result<Option<(i64, i64)>, StoreError> {
        read_starts(self.0.db(), id_ends_with)
    }
}
