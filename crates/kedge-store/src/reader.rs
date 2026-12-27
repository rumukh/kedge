//! Shows what a session contains.

use kedge_core::{
    agent::{CallEnded, Entry, Turn, TurnHead},
    id::{ExecutionId, PromptId},
};

use crate::{
    Branch, SessionInfo, StoreError,
    file::{SessionFile, read_branches, read_call, read_heads, read_info, read_turn},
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
    /// [`LARGEST_SHOWN`](kedge_core::agent::LARGEST_SHOWN) bytes are left out. [`Reader::call`]
    /// gets them.
    ///
    /// If the turn is running, the reply that's still being written is missing, see
    /// [`Session::running_turn`](crate::Session::running_turn).
    pub fn turn(&self, id: PromptId) -> Result<Option<Turn>, StoreError> {
        read_turn(self.0.db(), id)
    }

    /// Other conversations that belong to this one, such as those of sub-agents. The oldest first.
    /// [`Store::branch`](crate::Store::branch) opens them.
    pub fn branches(&self) -> Result<Vec<Branch>, StoreError> {
        read_branches(self.0.db())
    }

    /// All records from this one on, complete. The first one is number 1.
    #[doc(hidden)]
    pub fn log(&self, first: i64) -> Result<Vec<Entry>, StoreError> {
        self.0.entries(first)
    }

    /// Everything a call has returned. `None` if it hasn't ended.
    pub fn call(&self, id: ExecutionId) -> Result<Option<CallEnded>, StoreError> {
        read_call(self.0.db(), id)
    }
}
