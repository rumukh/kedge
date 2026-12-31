//! "Allow all": nothing asks the user before a call any more.
//!
//! They say that for all sessions, or for one of them, and then that's what counts there. Only they can:
//! `sepulkit` refuses it if an agent calls, and the check of commands asks if one gets around that.
//!
//! If an automation has a new session for each run, that's one choice for all of them. Whoever says it at night
//! doesn't want to be asked by the next one either. What they say about all of these is with the automation and
//! nowhere else, see [`InRuns`]. Each run and whoever works for one looks it up there. So it reaches everybody, also
//! after somebody has made something else of that automation or has removed it.
//!
//! As long as they haven't said anything about its runs, each of these takes along what counts in the session of the
//! agent that has set it up. That's when it begins, or when it goes on after a failure. If they want to be asked again
//! there, that also counts for the one that's at work. A yes doesn't, because nobody has seen what that one asks.
//!
//! A word only counts for what the user has read. An older client has told them that it's only about the run on their
//! screen, so that's all it's about, see [`InRun`]. The last word counts.
//!
//! What somebody has switched on from another device only counts as long as that one may do so. Each
//! session looks at it before each job, and [`Devices::check`](crate::devices::Devices::check) knows it
//! from the memory. So no lost device keeps it on, whatever the disk does.

use std::mem;

use jiff::{Timestamp, ToSpan};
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

impl AllowAll {
    /// If this is about what somebody with this right has set going, it goes with that right, too.
    pub fn with(self, by: Option<GrantId>) -> Self {
        Self {
            by: self.by.or(by),
            ..self
        }
    }
}

/// What they've said about all runs of an automation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InRuns {
    /// `None` if they haven't said anything yet, or have taken that back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said: Option<AllowAll>,
    /// When that was. Whatever they've said before that in the session of a run doesn't count any more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
    /// What counts in the session whose agent has set it up. Each run looks there itself. So this is only for whoever
    /// wants to know what the next one will do, and for later, if that session isn't there any more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub of_agent: Option<AllowAll>,
}

impl InRuns {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn say(&mut self, said: Option<AllowAll>, now: Timestamp) {
        // Also if the clock was set back since then.
        let after = |at: Timestamp| at.checked_add(1.nanosecond()).unwrap_or(at).max(now);
        self.at = Some(self.at.map_or(now, after));
        self.said = said;
    }

    /// What the next one goes by, unless they say something else before that.
    pub fn next(&self) -> Option<AllowAll> {
        self.said.or(self.of_agent)
    }

    /// Nobody has this right any more.
    pub fn take_back(&mut self, grant: GrantId) {
        for said in [&mut self.said, &mut self.of_agent] {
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
    /// session of the user.
    #[default]
    Over,
    /// There's only one.
    Single,
    Repeating,
}

/// What counts in the session of a run, or of whoever works for one, unless they've said something about all runs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InRun {
    /// What the run has taken along from the session whose agent has set up its automation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub of_agent: Option<AllowAll>,
    #[serde(skip_serializing_if = "Option::is_none")]
    here: Option<Here>,
    /// The ID of the automation, if an agent has started this session that has worked for one of its runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub helps: Option<String>,
}

impl InRun {
    /// If this session goes by the runs of an automation.
    fn of(marks: &Marks) -> Self {
        // An older version only knows what has counted there from the beginning.
        let of_old = || Self {
            of_agent: marks.allow_all,
            ..Self::default()
        };
        marks.allow_all_in_run.clone().unwrap_or_else(of_old)
    }
}

/// What they've said only about this session. It counts until they say something about all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Here {
    /// `None` if it should be like in all other sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    said: Option<AllowAll>,
    at: Timestamp,
}

/// What a new session has from the one whose agent has started it: the same as there. Otherwise, it would wait for a
/// yes that nobody expects, or it would be a way around the questions.
#[derive(Clone, Default)]
pub struct Like {
    pub said: Option<AllowAll>,
    pub in_run: Option<InRun>,
}

/// Where the agent works that has set up an automation.
pub struct SetUpIn {
    /// `None` if it was the user.
    pub session: Option<String>,
    /// See [`InRuns::of_agent`].
    pub known: Option<AllowAll>,
}

/// Everything that they've said that matters in a session.
#[derive(Default)]
struct Words {
    /// What counts, unless that's what they've said about all sessions.
    said: Option<AllowAll>,
    /// If it goes by the runs of an automation.
    runs: Option<Runs>,
    /// The host can't read these, or has only just started.
    is_unknown: bool,
    /// They've said it here, after whatever they've said about all runs.
    is_only_here: bool,
}

impl Words {
    /// The last word counts. `known` is what they've said about all runs.
    fn in_run(marks: &Marks, known: Option<Runs>, counts: impl Fn(&AllowAll) -> bool) -> Self {
        let runs = known.unwrap_or_default();
        let InRun { of_agent, here, .. } = InRun::of(marks);
        let is_last = |here: &Here| runs.allow_all.at.is_none_or(|at| here.at >= at);
        // A device that's lost has said nothing here.
        let still_counts = |here: &Here| here.said.as_ref().is_none_or(&counts);
        let here = here.filter(is_last).filter(still_counts);
        let others = [runs.allow_all.said, of_agent].into_iter().flatten();
        Self {
            said: match here {
                Some(here) => here.said,
                None => others.into_iter().find(counts),
            },
            runs: Some(runs),
            is_unknown: known.is_none(),
            is_only_here: here.is_some(),
        }
    }
}

impl Host {
    fn still_counts(&self, said: &AllowAll) -> bool {
        !said.on || self.devices.check(said.by).is_ok()
    }

    fn words_in(&self, marks: &Marks) -> Words {
        let counts = |said: &AllowAll| self.still_counts(said);
        match marks.runs_of() {
            Some(id) => Words::in_run(marks, self.automations.runs_of(id), counts),
            None => Words {
                said: marks.allow_all.filter(counts),
                ..Words::default()
            },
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

    /// Whether nothing asks in this session. `None` if nobody can tell. Blocks.
    pub fn allows_all_in(&self, session: &str) -> Option<bool> {
        let (said, _) = self.said_in(session)?;
        Some(self.allowed(said).is_some())
    }

    /// The same for the next run of this automation, if it gets a session of its own.
    pub fn allows_all_in_next(&self, automation: &str) -> bool {
        let runs = self.automations.runs_of(automation);
        let said = runs.and_then(|runs| runs.allow_all.next());
        self.allowed(said).is_some()
    }

    /// What counts where this agent works, and the automation by whose runs its session goes. `None` if there's no
    /// such session here, or if it can't be read. Blocks.
    pub fn said_in(&self, session: &str) -> Option<(Option<AllowAll>, Option<String>)> {
        let marks = self.marks_of(session)?;
        let runs_of = marks.runs_of().map(str::to_owned);
        Some((self.words_in(&marks).said, runs_of))
    }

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
        let said = marks.allow_all.filter(|said| self.still_counts(said));
        let in_run = marks.runs_of().map(|id| {
            let InRun { of_agent, here, .. } = InRun::of(&marks);
            InRun {
                of_agent: of_agent.map(|said| said.with(by)),
                here: here.map(|here| Here {
                    said: here.said.map(|said| said.with(by)),
                    ..here
                }),
                helps: Some(id.to_owned()),
            }
        });
        Like {
            said: said.map(|said| said.with(by)),
            in_run,
        }
    }

    /// What a run takes along when it begins with this right. Blocks.
    pub fn like_agent(&self, place: &SetUpIn, by: Option<GrantId>) -> Like {
        let there = place.session.as_deref();
        let there = there.and_then(|session| self.said_in(session));
        let said = there.map_or(place.known, |(said, _)| said);
        let said = said.map(|said| said.with(by));
        Like {
            said,
            in_run: Some(InRun {
                of_agent: said,
                ..InRun::default()
            }),
        }
    }

    /// Adds to what clients see of a session what they have to know about that.
    pub fn show_allow_all_in(&self, marks: &Marks, extra: &mut SessionExtra) {
        let words = self.words_in(marks);
        let is_allowed = |said| self.allowed(said).is_some();
        // If the next one gets something else, this one is only about itself.
        let is_for_all = |runs: &Runs| {
            let next = runs.allow_all.next();
            runs.kind == Kind::Repeating && is_allowed(next) == is_allowed(words.said)
        };
        let is_run = marks.run.is_some() && !words.is_only_here;
        extra.allows_all = words.said.map(|said| said.on);
        extra.for_all_runs = is_run && words.runs.as_ref().is_some_and(is_for_all);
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
    /// The user says it for this session. `None` means that it goes by what counts for all of them.
    ///
    /// If they've read that it's `for_all_runs`, it's about all runs of its automation. Then `None` takes back what
    /// they've said about these.
    ///
    /// With a `call`, that's how they answer the question about it. From another device, it may have
    /// been on its way for long. If they've said no here in the meantime, that's what counts. Otherwise,
    /// it's a yes, also if something else counts for all of them than when they've said it.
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
        let said = |on: Option<bool>| on.map(|on| AllowAll { on, by });
        let there = words.runs.filter(|runs| runs.kind != Kind::Over);
        if let (Some(there), Some(run), true) = (there, &self.marks.run, for_all_runs) {
            let on = if is_yes { Some(true) } else { on };
            if !words.is_only_here && there.allow_all.said == said(on) {
                return Ok(Accepted::Already);
            }
            host.allow_all_in_runs(&run.automation, on, by)?;
            self.look_at_allow_all();
            return Ok(Accepted::Done);
        }
        // If it's like that in all of them anyway, a yes only takes back the no.
        let said = said(match is_yes {
            true => (!host.allows_all()).then_some(true),
            false => on,
        });
        let in_run = match words.runs {
            None if self.marks.allow_all == said => return Ok(Accepted::Already),
            Some(_) if words.is_only_here && words.said == said => return Ok(Accepted::Already),
            None => None,
            Some(runs) => {
                let now = host.automations.now();
                let at = runs.allow_all.at.map_or(now, |at| at.max(now));
                Some(InRun {
                    here: Some(Here { said, at }),
                    ..InRun::of(&self.marks)
                })
            }
        };
        self.save_decision(|marks| (marks.allow_all, marks.allow_all_in_run) = (said, in_run))?;
        // Whoever looks at what its agent has set up wants to know that, too.
        let runs_of = self.marks.runs_of();
        let automations = &host.automations;
        automations.agent_has_said(&self.session_uri, said, runs_of);
        let (on, by_device) = (said.map(|said| said.on), by.is_some());
        tracing::info!(session = %self.id, ?on, by_device, "what's allowed in a session");
        self.look_at_allow_all();
        Ok(Accepted::Done)
    }

    /// The run begins here, or goes on. What they've said in this session still counts.
    pub fn take_along(&mut self, like: Like) {
        let InRun { of_agent, .. } = like.in_run.unwrap_or_default();
        self.marks.allow_all_in_run = Some(InRun {
            of_agent,
            ..InRun::of(&self.marks)
        });
        self.marks_have_changed();
        self.look_at_allow_all();
    }

    /// Where its agent works, everything was allowed when this run began, and that's what counts there now instead.
    pub fn ask_again(&mut self, said: Option<AllowAll>) {
        // If an older version has saved this, the user may have allowed it here.
        let Some(in_run) = &mut self.marks.allow_all_in_run else {
            return;
        };
        if in_run.of_agent.take_if(|said| said.on).is_some() {
            in_run.of_agent = said;
            self.marks_have_changed();
            self.look_at_allow_all();
        }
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
        if !words.is_unknown {
            self.note_allow_all(&words);
        }
        let allowed = match words.is_unknown {
            true => None,
            false => host.allowed(words.said),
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

    /// Nobody should wonder later about what doesn't count any more. And versions before 0.7.1 only know
    /// [`Marks::allow_all`]. If the user goes back to one of them while something is waiting for a yes, that's no yes.
    fn note_allow_all(&mut self, words: &Words) {
        let mut in_run = InRun::of(&self.marks);
        if !words.is_only_here {
            in_run.here = None;
        }
        in_run
            .of_agent
            .take_if(|said| !self.host.still_counts(said));
        let is_same = in_run == InRun::of(&self.marks) || words.runs.is_none();
        if is_same && self.marks.allow_all == words.said {
            return;
        }
        self.marks.allow_all_in_run = words.runs.map(|_| in_run);
        self.marks.allow_all = words.said;
        self.marks_have_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::{super::summary::RunOf, *};

    const YES: Option<bool> = Some(true);
    const NO: Option<bool> = Some(false);

    fn said(on: Option<bool>) -> Option<AllowAll> {
        on.map(|on| AllowAll { on, by: None })
    }

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).unwrap()
    }

    /// The session of a run that has taken this along.
    fn run(of_agent: Option<bool>, here: Option<(Option<bool>, i64)>) -> Marks {
        let here = here.map(|(on, second)| Here {
            said: said(on),
            at: at(second),
        });
        Marks {
            run: Some(RunOf {
                automation: "a".into(),
                id: Uuid::nil(),
            }),
            allow_all_in_run: Some(InRun {
                of_agent: said(of_agent),
                here,
                helps: None,
            }),
            ..Marks::default()
        }
    }

    fn runs(on: Option<bool>, second: Option<i64>) -> Option<Runs> {
        let allow_all = InRuns {
            said: said(on),
            at: second.map(at),
            of_agent: None,
        };
        let kind = Kind::Repeating;
        Some(Runs { allow_all, kind })
    }

    /// What counts there, and whether that's only about this session.
    fn counts(marks: &Marks, runs: Option<Runs>) -> (Option<bool>, bool) {
        let words = Words::in_run(marks, runs, |_| true);
        (words.said.map(|said| said.on), words.is_only_here)
    }

    #[test]
    fn the_last_word_counts() {
        for (marks, runs, expected) in [
            // Nobody has said anything about the runs, so it's what the run has taken along.
            (run(None, None), runs(None, None), (None, false)),
            (run(YES, None), runs(None, None), (YES, false)),
            (run(YES, None), runs(NO, Some(1)), (NO, false)),
            // They've taken back what they've said about these.
            (run(YES, None), runs(None, Some(1)), (YES, false)),
            (run(YES, Some((NO, 2))), runs(YES, Some(1)), (NO, true)),
            (run(YES, Some((NO, 2))), runs(YES, Some(3)), (YES, false)),
            (run(YES, Some((NO, 2))), runs(None, Some(3)), (YES, false)),
            // An older version has forgotten what they've said about these.
            (run(YES, Some((NO, 2))), runs(None, None), (NO, true)),
            // It should be like everywhere, whatever else counts here.
            (run(YES, Some((None, 2))), runs(YES, Some(1)), (None, true)),
        ] {
            assert_eq!(counts(&marks, runs), expected, "{marks:?} {runs:?}");
        }
    }

    /// It has this from an older version. If the user goes back to that one, it has to find it there, too.
    #[test]
    fn an_older_version_has_only_one_word_for_a_run() {
        for (own, all, expected) in [(NO, None, NO), (YES, None, YES), (NO, YES, YES)] {
            let old = Marks {
                allow_all: said(own),
                allow_all_in_run: None,
                ..run(None, None)
            };
            let second = all.map(|_| 1);
            assert_eq!(counts(&old, runs(all, second)), (expected, false));
        }
    }

    #[test]
    fn a_new_word_is_always_the_last_one() {
        let mut all = InRuns::default();
        // The clock was set back in between.
        for (on, now) in [(YES, 10), (NO, 5)] {
            let before = all.at;
            all.say(said(on), at(now));
            assert!(before < all.at && all.said == said(on));
        }
        assert_eq!(all.at, Some(at(10) + 1.nanosecond()));
    }

    #[test]
    fn what_a_lost_device_has_allowed_does_not_count() {
        let mut marks = run(NO, Some((YES, 2)));
        let words = |marks: &Marks| Words::in_run(marks, runs(YES, Some(1)), |said| !said.on);
        let of_lost = words(&marks);
        assert_eq!((of_lost.said, of_lost.is_only_here), (said(NO), false));
        marks.allow_all_in_run = None;
        assert_eq!(words(&marks).said, None);
    }
}
