//! "Allow all": nothing asks the user before a call any more.
//!
//! They say that for all sessions, or for one of them, and then that's what counts there. Only they can:
//! `sepulkit` refuses it if an agent calls, and the check of commands asks if one gets around that.
//!
//! If an automation has a new session for each run, that's one choice for all of them. Whoever says it at night
//! doesn't want to be asked by the next one either. So it's kept with the automation, see
//! [`Automation::allow_all`](crate::automations). A session of the user goes by its own choice, also if an
//! automation goes on there.
//!
//! What somebody has switched on from another device only counts as long as that one may do so. Each
//! session looks at it before each job, and [`Devices::check`](crate::devices::Devices::check) knows it
//! from the memory. So no lost device keeps it on, whatever the disk does.

use std::mem;

use sepulkit_core::{
    agent::{Input, Refusal},
    id::{ExecutionId, GrantId},
};
use sepulkit_link::extension::SessionExtra;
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

    /// Whether everything is allowed where the user has said this. The first that counts is it, and what they've
    /// said about all sessions comes after that. The inner `Option` is the right with which they've allowed it.
    fn allowed(&self, said: &[Option<AllowAll>]) -> Option<Option<GrantId>> {
        let for_all = self.remembered.allow_all();
        let mut said = said.iter().copied().chain([for_all]).flatten();
        let said = said.find(|said| self.still_counts(said))?;
        said.on.then_some(said.by)
    }

    /// The same where they haven't said anything about the session itself.
    pub fn allows_all(&self) -> bool {
        self.allowed(&[]).is_some()
    }

    /// Whether nothing asks in the runs of an automation. `said` is what they've said about these, and `session`
    /// where the agent has set it up, or where all of them go on. Blocks.
    pub fn allows_all_in_runs(&self, said: Option<bool>, session: Option<&str>) -> bool {
        let said = said.map(|on| AllowAll { on, by: None });
        let said = [said, self.allowed_like_in(session, None)];
        self.allowed(&said).is_some()
    }

    /// If this session was made for a run, and there's one choice for all runs of its automation, what the user
    /// has said about that.
    fn said_of_runs(&self, marks: &Marks) -> Option<Option<AllowAll>> {
        let run = marks.run.as_ref()?;
        self.automations.allows_all(&run.automation)
    }

    /// Adds to what clients see of a session what they have to know about that, if it's one of these.
    pub fn show_allow_all_in(&self, marks: &Marks, extra: &mut SessionExtra) {
        if let Some(said) = self.said_of_runs(marks) {
            let said = said.filter(|said| self.still_counts(said));
            extra.allows_all = said.or(marks.allow_all).map(|said| said.on);
            extra.for_all_runs = true;
        }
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

    /// Says it for all runs of this automation. Blocks.
    pub fn allow_all_in_runs(
        &self,
        automation: &str,
        on: Option<bool>,
        by: Option<GrantId>,
    ) -> Result<(), Fault> {
        let said = on.map(|on| AllowAll { on, by });
        self.automations.allow_all(self, automation, said, by)?;
        tracing::info!(
            automation,
            ?on,
            by_device = by.is_some(),
            "what's allowed in the runs of an automation"
        );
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
    /// The user says it for this session, or for all runs of its automation. `None` means that it goes by what
    /// counts without that.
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
        let of_runs = self.host.said_of_runs(&self.marks);
        // What counts if they say nothing. A run has taken the second one over from the session of an agent.
        let is_allowed_anyway = || match of_runs {
            Some(_) => self.host.allowed(&[self.marks.allow_all]).is_some(),
            None => self.host.allows_all(),
        };
        let on = match (call, on) {
            (Some(call), _) if !self.asks_about(call) => return Err(Refusal::NotOpen.into()),
            (Some(_), None | Some(true)) => (!is_allowed_anyway()).then_some(true),
            (_, on) => on,
        };
        let said = on.map(|on| AllowAll { on, by });
        if of_runs.unwrap_or(self.marks.allow_all) == said {
            return Ok(Accepted::Already);
        }
        match &self.marks.run {
            Some(run) if of_runs.is_some() => {
                self.host.allow_all_in_runs(&run.automation, on, by)?;
            }
            _ => self.allow_all_here(said)?,
        }
        self.look_at_allow_all();
        Ok(Accepted::Done)
    }

    fn allow_all_here(&mut self, said: Option<AllowAll>) -> Result<(), Fault> {
        let before = mem::replace(&mut self.marks.allow_all, said);
        if !self.save_marks() {
            self.marks.allow_all = before;
            return Err(Fault::internal("This can't be saved at the moment."));
        }
        let on = said.map(|said| said.on);
        let by_device = said.is_some_and(|said| said.by.is_some());
        tracing::info!(session = %self.id, ?on, by_device, "what's allowed in a session");
        Ok(())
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
        if self.marks.run.is_some() {
            // Right after the start, nobody knows yet what the user has said about its automation.
            host.automations.shown.wait();
        }
        let of_runs = host.said_of_runs(&self.marks).flatten();
        let allowed = host.allowed(&[of_runs, self.marks.allow_all]);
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
