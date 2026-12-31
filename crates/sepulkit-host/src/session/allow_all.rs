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
//! But a yes only counts for what the user has read. An older client has told them that it's only about the run on
//! their screen, so that's all it counts for. See [`InRun`].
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

/// What they've said about all runs of the automation that has made a session.
#[derive(Clone, Copy)]
pub enum OfRuns {
    /// The host has only just started, or it can't read the automations. As long as nobody knows it, the session
    /// asks.
    Unknown,
    /// It's one choice for all of them.
    Shared(AllRuns),
    /// The session goes by its own choice. No automation has made it, or that one isn't there any more, or
    /// doesn't have any more runs like this one.
    Apart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllRuns {
    /// `None` if they haven't said anything about it yet, or have taken that back.
    pub said: Option<AllowAll>,
    /// How often they've said something about it.
    pub count: u32,
}

/// What they've said only about this run, although it's one choice for all of them. It's their last word here until
/// they say something about all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InRun {
    said: AllowAll,
    /// What [`AllRuns::count`] was by then.
    count: u32,
}

impl Host {
    fn still_counts(&self, said: &AllowAll) -> bool {
        !said.on || self.devices.check(said.by).is_ok()
    }

    /// Whether everything is allowed where this is what the user has said. If it's nothing, or doesn't count any
    /// more, it goes by what they've said about all sessions. The inner `Option` is the right with which they've
    /// allowed it.
    fn allowed(&self, said: Option<AllowAll>) -> Option<Option<GrantId>> {
        let mut said = said.into_iter().chain(self.remembered.allow_all());
        let said = said.find(|said| self.still_counts(said))?;
        said.on.then_some(said.by)
    }

    /// The same where they haven't said anything about the session itself.
    pub fn allows_all(&self) -> bool {
        self.allowed(None).is_some()
    }

    /// Whether nothing asks in the runs of an automation. `said` is what they've said about these, and `session`
    /// where the agent has set it up, or where all of them go on. Blocks.
    pub fn allows_all_in_runs(&self, said: Option<bool>, session: Option<&str>) -> bool {
        let said = said.map(|on| AllowAll { on, by: None });
        let said = said.or_else(|| self.allowed_like_in(session, None));
        self.allowed(said).is_some()
    }

    fn said_of_runs(&self, marks: &Marks) -> OfRuns {
        match &marks.run {
            Some(run) => self.automations.allows_all(&run.automation),
            None => OfRuns::Apart,
        }
    }

    /// What they've said only about this run, as far as it still counts.
    fn said_in_run(&self, marks: &Marks, of_runs: OfRuns) -> Option<AllowAll> {
        let is_last = |it: &InRun| match of_runs {
            OfRuns::Shared(all) => it.count == all.count,
            OfRuns::Unknown | OfRuns::Apart => true,
        };
        let said = marks.allow_all_in_run.filter(is_last)?.said;
        Some(said).filter(|said| self.still_counts(said))
    }

    /// What they've said that counts in a session, before what they've said about all of them.
    fn said_in(&self, marks: &Marks, of_runs: OfRuns) -> Option<AllowAll> {
        let of_all_runs = match of_runs {
            OfRuns::Shared(all) => all.said,
            OfRuns::Unknown | OfRuns::Apart => marks.allow_all_in_runs,
        };
        // A run has taken the last one over from the session of the agent that has set it up.
        let said = [
            self.said_in_run(marks, of_runs),
            of_all_runs,
            marks.allow_all,
        ];
        let mut said = said.into_iter().flatten();
        said.find(|said| self.still_counts(said))
    }

    /// Adds to what clients see of a session what they have to know about that.
    pub fn show_allow_all_in(&self, marks: &Marks, extra: &mut SessionExtra) {
        let of_runs = self.said_of_runs(marks);
        let is_only_here = self.said_in_run(marks, of_runs).is_some();
        extra.allows_all = self.said_in(marks, of_runs).map(|said| said.on);
        extra.for_all_runs = matches!(of_runs, OfRuns::Shared(_)) && !is_only_here;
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
    /// has said anything about that, or about all runs like it. Otherwise, it would wait for a yes that nobody
    /// expects, or it would be a way around the questions. `by` is the right with which it's created. Blocks.
    pub fn allowed_like_in(&self, session: Option<&str>, by: Option<GrantId>) -> Option<AllowAll> {
        let Some(names::Channel::Session(name)) = names::Channel::parse(session?) else {
            return None;
        };
        let reader = self.store.read(names::session_id(name)).ok()?;
        let marks = Marks::of(&reader.info().ok()?);
        if marks.run.is_some() {
            self.automations.shown.wait();
        }
        let said = match self.said_of_runs(&marks) {
            // At the moment, that one asks, too.
            OfRuns::Unknown => AllowAll {
                on: false,
                by: None,
            },
            of_runs => self.said_in(&marks, of_runs)?,
        };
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
    ///
    /// Without `for_all_runs`, they've only read that it's about this session.
    pub fn allow_all(
        &mut self,
        on: Option<bool>,
        call: Option<&str>,
        for_all_runs: bool,
        by: Option<GrantId>,
    ) -> Result<Accepted, Trouble> {
        let host = self.host.clone();
        let of_runs = host.said_of_runs(&self.marks);
        if matches!(of_runs, OfRuns::Unknown) {
            let problem = "The automations can't be read at the moment, so nothing has changed.";
            return Err(Fault::internal(problem).into());
        }
        if call.is_some_and(|call| !self.asks_about(call)) {
            return Err(Refusal::NotOpen.into());
        }
        let is_yes = call.is_some() && on != Some(false);
        // If it's allowed anyway, a yes only takes back the no.
        let say = |is_allowed_anyway: bool| match is_yes {
            true => (!is_allowed_anyway).then_some(true),
            false => on,
        };
        let in_run = host.said_in_run(&self.marks, of_runs);
        match (of_runs, &self.marks.run) {
            (OfRuns::Shared(all), Some(run)) if for_all_runs => {
                let on = say(host.allowed(self.marks.allow_all).is_some());
                if in_run.is_none() && all.said == on.map(|on| AllowAll { on, by }) {
                    return Ok(Accepted::Already);
                }
                host.allow_all_in_runs(&run.automation, on, by)?;
            }
            (OfRuns::Shared(all), _) => {
                let on = is_yes || on.unwrap_or_else(|| host.allows_all());
                let said = AllowAll { on, by };
                if in_run == Some(said) {
                    return Ok(Accepted::Already);
                }
                let count = all.count;
                self.save_decision(|marks| marks.allow_all_in_run = Some(InRun { said, count }))?;
                self.log_allow_all(Some(said), "what's allowed in a single run");
            }
            _ => {
                let said = say(host.allows_all()).map(|on| AllowAll { on, by });
                let of_runs = self.marks.allow_all_in_runs;
                if in_run.or(of_runs).or(self.marks.allow_all) == said {
                    return Ok(Accepted::Already);
                }
                self.save_decision(|marks| {
                    // They've said it here, whatever they had said about its runs before.
                    marks.allow_all = said;
                    (marks.allow_all_in_runs, marks.allow_all_in_run) = (None, None);
                })?;
                self.log_allow_all(said, "what's allowed in a session");
            }
        }
        self.look_at_allow_all();
        Ok(Accepted::Done)
    }

    fn log_allow_all(&self, said: Option<AllowAll>, what: &str) {
        let on = said.map(|said| said.on);
        let by_device = said.is_some_and(|said| said.by.is_some());
        tracing::info!(session = %self.id, ?on, by_device, "{what}");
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
        let of_runs = host.said_of_runs(&self.marks);
        let said = |marks: &Marks| {
            let of_runs = (marks.allow_all_in_runs, marks.allow_all_in_run);
            (marks.allow_all, of_runs)
        };
        let before = said(&self.marks);
        if let OfRuns::Shared(all) = of_runs {
            self.marks.allow_all_in_runs = all.said;
        }
        if host.said_in_run(&self.marks, of_runs).is_none() {
            self.marks.allow_all_in_run = None;
        }
        let is_lost = |said: &mut AllowAll| !host.still_counts(said);
        self.marks.allow_all.take_if(is_lost);
        self.marks.allow_all_in_runs.take_if(is_lost);
        if before != said(&self.marks) {
            self.marks_have_changed();
        }
        let allowed = match of_runs {
            OfRuns::Unknown => None,
            of_runs => host.allowed(host.said_in(&self.marks, of_runs)),
        };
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
