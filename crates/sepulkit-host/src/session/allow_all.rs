//! "Allow all": nothing asks the user before a call any more.
//!
//! They say that for all sessions, or for one of them, and then that's what counts there. Only they can:
//! `sepulkit` refuses it if an agent calls, and the check of commands asks if one gets around that.
//!
//! If an automation has a new session for each run, that's one choice for all of them. Whoever says it at night
//! doesn't want to be asked by the next one either. As long as they haven't said anything about its runs, these go by
//! the session of the agent that has set it up.
//!
//! A word is only where the user has said it, and nobody copies it: a run and whoever works for it look it up with
//! the automation, see [`InRuns`]. It's still there after somebody has made something else of that one or has removed
//! it. So a no always reaches everybody, and none gets lost on the way.
//!
//! But a yes only counts for what the user has read. An older client has told them that it's only about the run on
//! their screen, so that's all it counts for, see [`InRun`]. And if they say it in the session of that agent while a
//! run is at work, it only counts from the next one on, because they haven't seen what this one asks.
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

/// What they've said about the runs of an automation. That's where it is, and nowhere else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InRuns {
    /// About all of them. `None` if they haven't said anything yet, or have taken that back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said: Option<AllowAll>,
    /// How often they've said something about all of them.
    pub count: u32,
    /// In the session whose agent has set it up. It counts as long as there's nothing about its runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub of_agent: Option<AllowAll>,
    /// The same, but it only counts from the next run on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub later: Option<AllowAll>,
}

impl InRuns {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// What counts in a run that's at work.
    pub fn now(&self) -> Option<AllowAll> {
        self.said.or(self.of_agent)
    }

    /// What counts in the next one.
    pub fn next(&self) -> Option<AllowAll> {
        self.said.or(self.later).or(self.of_agent)
    }

    /// Nobody has this right any more.
    pub fn take_back(&mut self, grant: GrantId) {
        for said in [&mut self.said, &mut self.of_agent, &mut self.later] {
            said.take_if(|said| said.on && said.by == Some(grant));
        }
    }
}

/// The runs of an automation, as their sessions see them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Runs {
    pub allow_all: InRuns,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// There won't be another one with a session of its own: the automation isn't there any more, or it goes on in a
    /// session of the user. So what they say in one of these is only about that one.
    #[default]
    Over,
    /// There's only one.
    Single,
    Repeating,
}

/// What they've said only about this session, although it goes by the runs of an automation. It's their last word
/// here until they say something about all of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InRun {
    said: AllowAll,
    /// What [`InRuns::count`] was by then.
    count: u32,
}

/// What a new session has from the one whose agent has started it: the same as there. Otherwise, it would wait for a
/// yes that nobody expects, or it would be a way around the questions.
#[derive(Default)]
pub struct Like {
    pub said: Option<AllowAll>,
    pub runs_of: Option<String>,
    pub in_run: Option<InRun>,
}

/// Everything that they've said that matters in a session.
struct Words {
    /// It goes by the runs of an automation, and the host can't read those, or has only just started.
    is_unknown: bool,
    runs: Option<Runs>,
    in_run: Option<AllowAll>,
    /// The first one that counts. What they've said about all sessions comes after that.
    first: Option<AllowAll>,
}

impl Host {
    fn still_counts(&self, said: &AllowAll) -> bool {
        !said.on || self.devices.check(said.by).is_ok()
    }

    fn words_in(&self, marks: &Marks) -> Words {
        let runs = marks.runs_of().map(|id| self.automations.runs_of(id));
        let is_unknown = matches!(runs, Some(None));
        let runs = runs.flatten();
        let all = runs.map(|runs| runs.allow_all);
        let is_last = |it: &InRun| all.is_none_or(|all| all.count == it.count);
        let in_run = marks.allow_all_in_run.filter(is_last).map(|it| it.said);
        let in_run = in_run.filter(|said| self.still_counts(said));
        let of_all_runs = all.and_then(|all| all.said);
        let of_agent = all.and_then(|all| all.of_agent);
        let mut said = [in_run, of_all_runs, of_agent, marks.allow_all]
            .into_iter()
            .flatten();
        Words {
            is_unknown,
            runs,
            in_run,
            first: said.find(|said| self.still_counts(said)),
        }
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

    /// Whether nothing asks where they've said this.
    pub fn allows_all_where(&self, said: Option<bool>) -> bool {
        let said = said.map(|on| AllowAll { on, by: None });
        self.allowed(said).is_some()
    }

    /// What they've said where this agent works, and the automation by whose runs its session goes. Blocks.
    pub fn said_in(&self, session: &str) -> Option<(Option<AllowAll>, Option<String>)> {
        let marks = self.marks_of(session)?;
        let runs_of = marks.runs_of().map(str::to_owned);
        Some((self.words_in(&marks).first, runs_of))
    }

    /// `None` if there's no such session here, or if it can't be read.
    fn marks_of(&self, session: &str) -> Option<Marks> {
        let Some(names::Channel::Session(name)) = names::Channel::parse(session) else {
            return None;
        };
        let reader = self.store.read(names::session_id(name)).ok()?;
        Some(Marks::of(&reader.info().ok()?))
    }

    /// What a new session gets that the agent of this one wants. `by` is the right with which it's created. Blocks.
    pub fn like_in(&self, session: Option<&str>, by: Option<GrantId>) -> Like {
        let Some(marks) = session.and_then(|session| self.marks_of(session)) else {
            return Like::default();
        };
        let with_right = |said: AllowAll| AllowAll {
            by: said.by.or(by),
            ..said
        };
        let said = marks.allow_all.filter(|said| self.still_counts(said));
        Like {
            said: said.map(with_right),
            runs_of: marks.runs_of().map(str::to_owned),
            in_run: marks.allow_all_in_run.map(|it| InRun {
                said: with_right(it.said),
                ..it
            }),
        }
    }

    /// Adds to what clients see of a session what they have to know about that.
    pub fn show_allow_all_in(&self, marks: &Marks, extra: &mut SessionExtra) {
        let words = self.words_in(marks);
        // If the next one gets something else, this one is only about itself.
        let is_like_next = |all: &InRuns| all.now().map(|it| it.on) == all.next().map(|it| it.on);
        let is_for_all = |runs: &Runs| {
            marks.run.is_some() && runs.kind == Kind::Repeating && is_like_next(&runs.allow_all)
        };
        extra.allows_all = words.first.map(|said| said.on);
        extra.for_all_runs = words.in_run.is_none() && words.runs.as_ref().is_some_and(is_for_all);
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
        let words = host.words_in(&self.marks);
        if words.is_unknown {
            let problem = "The automations can't be read at the moment, so nothing has changed.";
            return Err(Fault::internal(problem).into());
        }
        if call.is_some_and(|call| !self.asks_about(call)) {
            return Err(Refusal::NotOpen.into());
        }
        let is_yes = call.is_some() && on != Some(false);
        // If it's allowed anyway, a yes only takes back the no.
        let say = |is_allowed_anyway: bool| {
            let on = match is_yes {
                true => (!is_allowed_anyway).then_some(true),
                false => on,
            };
            on.map(|on| AllowAll { on, by })
        };
        let is_for_all = |runs: &Runs| match runs.kind {
            Kind::Over => false,
            Kind::Single => true,
            Kind::Repeating => for_all_runs,
        };
        match (words.runs, &self.marks.run) {
            (Some(runs), Some(run)) if is_for_all(&runs) => {
                let said = say(host.allowed(runs.allow_all.of_agent).is_some());
                if words.in_run.is_none() && runs.allow_all.said == said {
                    return Ok(Accepted::Already);
                }
                host.allow_all_in_runs(&run.automation, said.map(|said| said.on), by)?;
                self.look_at_allow_all();
                return Ok(Accepted::Done);
            }
            (Some(runs), _) => {
                let on = is_yes || on.unwrap_or_else(|| host.allows_all());
                let said = AllowAll { on, by };
                if words.in_run == Some(said) {
                    return Ok(Accepted::Already);
                }
                let count = runs.allow_all.count;
                self.save_decision(|marks| marks.allow_all_in_run = Some(InRun { said, count }))?;
            }
            (None, _) => {
                let said = say(host.allows_all());
                if self.marks.allow_all == said {
                    return Ok(Accepted::Already);
                }
                self.save_decision(|marks| marks.allow_all = said)?;
            }
        }
        // What its agent has set up goes by that, too.
        let said = host.words_in(&self.marks).first;
        host.automations.agent_has_said(&self.session_uri, said);
        let on = said.map(|said| said.on);
        let by_device = by.is_some();
        tracing::info!(session = %self.id, ?on, by_device, "what's allowed in a session");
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
        let words = host.words_in(&self.marks);
        // Nobody should wonder later about what doesn't count any more.
        let is_lost = |said: &mut AllowAll| !host.still_counts(said);
        let own = self.marks.allow_all.take_if(is_lost);
        let is_over = !words.is_unknown && words.in_run.is_none();
        let in_run = self.marks.allow_all_in_run.take_if(|_| is_over);
        if own.is_some() || in_run.is_some() {
            self.marks_have_changed();
        }
        let allowed = match words.is_unknown {
            true => None,
            false => host.allowed(words.first),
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
