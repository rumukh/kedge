//! "Allow all": nothing asks the user before a call any more.
//!
//! They say that for all sessions, or for one of them, and then that's what counts there. Only they can:
//! `sepulkit` refuses it if an agent calls, and the check of commands asks if one gets around that.
//!
//! What somebody has switched on from another device only counts as long as that one may do so. Each
//! session looks at it before each job, and [`Devices::check`](crate::devices::Devices::check) knows it
//! from the memory. So no lost device keeps it on, whatever the disk does.

use std::mem;

use sepulkit_core::{
    agent::{Input, Refusal},
    id::{ExecutionId, GrantId},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    Job,
    carry_out::{Accepted, Trouble},
    open::Open,
    summary::Marks,
};
use crate::{
    host::{Host, not_saved},
    names,
    rpc::Fault,
};

/// What the user has said about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowAll {
    pub on: bool,
    /// With which right they've said it. `None` means at this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<GrantId>,
}

impl Host {
    fn still_counts(&self, said: &AllowAll) -> bool {
        !said.on || self.devices.check(said.by).is_ok()
    }

    /// Whether everything is allowed in a session where the user has said this. The inner `Option` is the
    /// right with which they've allowed it.
    fn allowed(&self, own: Option<AllowAll>) -> Option<Option<GrantId>> {
        let counts = |said: &AllowAll| self.still_counts(said);
        let for_all = || self.remembered.allow_all().filter(counts);
        let said = own.filter(counts).or_else(for_all)?;
        said.on.then_some(said.by)
    }

    /// The same where they haven't said anything about the session itself.
    pub fn allows_all(&self) -> bool {
        self.allowed(None).is_some()
    }

    /// Says it for all sessions where they haven't said anything else. Blocks.
    pub fn allow_all(&self, on: bool, by: Option<GrantId>) -> Result<(), Fault> {
        let said = on.then_some(AllowAll { on, by });
        let changed = self.remembered.change(|memory| memory.allow_all = said);
        changed.map_err(not_saved)?;
        tracing::info!(
            on,
            by_device = by.is_some(),
            "what's allowed in all sessions"
        );
        self.show_allow_all();
        self.sessions.tell_all(|| Job::AllowAllChanged);
        Ok(())
    }

    /// What counts in a new session that the agent of this one wants: the same as there, if the user
    /// has said anything about that. Otherwise, it would wait for a yes that nobody expects, or it would
    /// be a way around the questions. `by` is the right with which it's created. Blocks.
    pub fn allowed_like_in(&self, session: Option<&str>, by: Option<GrantId>) -> Option<AllowAll> {
        let Some(names::Channel::Session(name)) = names::Channel::parse(session?) else {
            return None;
        };
        let reader = self.store.read(names::session_id(name)).ok()?;
        let said = Marks::of(&reader.info().ok()?).allow_all?;
        Some(AllowAll {
            by: said.by.or(by),
            ..said
        })
    }

    fn show_allow_all(&self) {
        self.about.change(&self.hub, |state| {
            state.allows_all = Some(self.allows_all());
        });
    }

    /// Whoever had this right doesn't have it any more, so what they've said doesn't count. The rest is
    /// only so that nobody wonders about it later. Blocks.
    pub fn forget_lost_allow_all(&self, grant: GrantId) {
        self.show_allow_all();
        let changed = self.remembered.change(|memory| {
            memory.allow_all.take_if(|said| said.by == Some(grant));
        });
        if let Err(error) = changed {
            tracing::warn!(%error, "couldn't forget what a lost device has allowed");
        }
    }
}

impl Open {
    /// The user says it for this session. `None` means that it goes by what counts for all of them.
    ///
    /// With a `call`, that's how they answer the question about it. From another device, it may have
    /// been on its way for long. If they've said no here in the meantime, that's what counts. Otherwise,
    /// it's a yes, also if something else counts for all of them than when they've said it.
    pub fn allow_all(
        &mut self,
        on: Option<bool>,
        call: Option<&str>,
        by: Option<GrantId>,
    ) -> Result<Accepted, Trouble> {
        let on = match (call, on) {
            (Some(call), _) if !self.asks_about(call) => return Err(Refusal::NotOpen.into()),
            (Some(_), None | Some(true)) => (!self.host.allows_all()).then_some(true),
            (_, on) => on,
        };
        let said = on.map(|on| AllowAll { on, by });
        let before = mem::replace(&mut self.marks.allow_all, said);
        if before == said {
            return Ok(Accepted::Already);
        }
        if !self.save_marks() {
            self.marks.allow_all = before;
            return Err(Fault::internal("This can't be saved at the moment.").into());
        }
        tracing::info!(session = %self.id, ?on, by_device = by.is_some(), "what's allowed in a session");
        self.look_at_allow_all();
        Ok(Accepted::Done)
    }

    /// Whether the user still has to decide about this call.
    fn asks_about(&self, call: &str) -> bool {
        let questions = self.agent.agent().questions();
        let call = Uuid::try_parse(call).map(ExecutionId);
        call.is_ok_and(|call| questions.iter().any(|question| question.id == call))
    }

    /// Tells the agent if something else counts than before.
    pub fn look_at_allow_all(&mut self) {
        let host = self.host.clone();
        let is_lost = |said: &mut AllowAll| !host.still_counts(said);
        if self.marks.allow_all.take_if(is_lost).is_some() {
            self.marks_have_changed();
        }
        let allowed = host.allowed(self.marks.allow_all);
        if self.allowed == allowed {
            return;
        }
        self.allowed = allowed;
        // Whatever runs because of that ends with the right of whoever has allowed it.
        let by = mem::replace(&mut self.by, allowed.flatten());
        self.report(Input::AllowAll(allowed.is_some()));
        self.by = by;
    }
}
