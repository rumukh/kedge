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
//! agent that has set it up when it begins. If they want to be asked again there after that, it asks again, too: the
//! automation remembers when that was, see [`Again`], and each run looks it up. A yes is only for the next one, because
//! nobody has seen what this one asks.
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
    id::{ExecutionId, GrantId, SessionId},
};
use sepulkit_link::{extension::SessionExtra, work::UNKNOWN};
use sepulkit_store::{SessionInfo, StoreError};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    Job,
    carry_out::{Accepted, Trouble},
    open::Open,
    summary::{self, Marks},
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

pub fn is_yes(said: Option<AllowAll>) -> bool {
    said.is_some_and(|said| said.on)
}

/// `now`, but always after the last time. The clock may have been set back since then.
fn after(last: Option<Timestamp>, now: Timestamp) -> Timestamp {
    let next = |at: Timestamp| at.checked_add(1.nanosecond()).unwrap_or(at).max(now);
    last.map_or(now, next)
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
    /// The last time that they've wanted to be asked again there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub again: Option<Again>,
}

/// The user has wanted to be asked again where the agent works that has set up an automation. That's also for the runs
/// that have begun before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Again {
    pub at: Timestamp,
    /// Their no. `None` if it should be like in all other sessions there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    said: Option<AllowAll>,
}

impl InRuns {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn say(&mut self, said: Option<AllowAll>, now: Timestamp) {
        self.at = Some(after(self.at, now));
        self.said = said;
    }

    /// That's what counts where its agent works. It may well be the same as before, because each host looks once.
    pub fn hear_agent(&mut self, said: Option<AllowAll>, now: Timestamp) {
        let before = mem::replace(&mut self.of_agent, said);
        let is_same = before.map(|said| said.on) == said.map(|said| said.on);
        // If they take back a no, that's no reason to ask.
        if !is_same && !is_yes(said) && (said.is_some() || is_yes(before)) {
            let at = after(self.again.map(|again| again.at), now);
            self.again = Some(Again { at, said });
        }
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
    /// What it knew by then of [`InRuns::again`].
    #[serde(skip_serializing_if = "Option::is_none")]
    again: Option<Timestamp>,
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

    /// If they've wanted to be asked again where its agent works since it has begun, it goes by that.
    fn hear(&mut self, again: Option<Again>) {
        let Some(Again { at, said }) = again.filter(|again| self.again != Some(again.at)) else {
            return;
        };
        self.again = Some(at);
        if said.is_some() || is_yes(self.of_agent) {
            self.of_agent = said;
        }
    }
}

/// What they've said only about this session. It counts until they say something about all of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Here {
    /// `None` if it should be like in all other sessions.
    #[serde(skip_serializing_if = "Option::is_none")]
    said: Option<AllowAll>,
    /// Their last word about all of them by then, see [`InRuns::at`].
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<Timestamp>,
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

/// What counts where an agent works, for another one that wants to give work to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum There {
    /// The user is asked before some calls.
    Asks,
    /// They've allowed everything.
    AllowsAll,
    /// Maybe they have, but nobody can tell.
    #[default]
    Unclear,
}

impl There {
    /// What the user has to know before somebody who has to ask them does that. `None` if they're asked there, too.
    pub fn warning(self) -> Option<&'static str> {
        match self {
            Self::Asks => None,
            Self::AllowsAll => {
                Some("You've allowed everything there, so nothing asks you while it works.")
            }
            Self::Unclear => Some("Sepulkit can't tell whether anything asks you while it works."),
        }
    }
}

/// The session that somebody calls in some way.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Called {
    pub there: There,
    /// `None` if it may be any of several, or if nobody can read it. The same goes for its ID.
    pub title: Option<String>,
    pub id: Option<SessionId>,
}

impl Called {
    /// If it may be any of these.
    fn any_of(mut all: Vec<Self>) -> Self {
        if all.len() == 1 {
            return all.remove(0);
        }
        let first = all.first().map(|it| it.there).unwrap_or_default();
        let is_same = all.iter().all(|it| it.there == first);
        Self {
            there: if is_same { first } else { There::Unclear },
            ..Self::default()
        }
    }
}

/// Everything that they've said that matters in a session.
#[derive(Default)]
struct Words {
    /// What counts, unless that's what they've said about all sessions.
    said: Option<AllowAll>,
    /// The same for a version before 0.7.1. That one doesn't know what they've said about all runs. So a yes about these
    /// isn't in here: if they take it back while this session is closed, nobody would tell that version.
    for_old: Option<AllowAll>,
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
        let of_all = runs.allow_all;
        let mut in_run = InRun::of(marks);
        in_run.hear(of_all.again);
        let InRun { of_agent, here, .. } = in_run;
        // A device that's lost has said nothing here.
        let still_counts = |here: &Here| here.said.as_ref().is_none_or(&counts);
        // Whatever the clock says. After an older version, nobody knows any more when that was.
        let is_last = |here: &Here| of_all.at.is_none() || here.after == of_all.at;
        let here = here.filter(is_last);
        let here = here.filter(still_counts);
        // The host doesn't know their no any more, for example because its file was damaged.
        let forgotten = marks.allow_all.filter(|said| !said.on);
        let forgotten = forgotten.filter(|_| of_all.at.is_none());
        let own = forgotten.or(of_agent.filter(&counts));
        let of_all = of_all.said.filter(&counts);
        let or_here = |of_all: Option<AllowAll>| match here {
            Some(here) => here.said,
            None => of_all.or(own),
        };
        Self {
            said: or_here(of_all),
            for_old: or_here(of_all.filter(|said| !said.on)),
            runs: Some(runs),
            is_unknown: known.is_none(),
            is_only_here: here.is_some(),
        }
    }

    /// If it goes by nothing but what they've said here.
    fn of(said: Option<AllowAll>) -> Self {
        Self {
            said,
            for_old: said,
            ..Self::default()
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
            None => Words::of(marks.allow_all.filter(counts)),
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

    fn there(&self, said: Option<AllowAll>) -> There {
        match self.allowed(said) {
            Some(_) => There::AllowsAll,
            None => There::Asks,
        }
    }

    /// What counts in a new session of nobody in particular.
    pub fn in_new(&self) -> There {
        self.there(None)
    }

    fn called(&self, info: &SessionInfo) -> Called {
        let words = self.words_in(&Marks::of(info));
        Called {
            there: match words.is_unknown {
                true => There::Unclear,
                false => self.there(words.said),
            },
            title: Some(summary::title(info)),
            id: Some(info.id),
        }
    }

    /// The session with exactly this name. `None` if there's none here. Blocks.
    pub fn find_exactly(&self, name: &str) -> Option<Called> {
        let reader = self.store.read(names::session_id(name));
        match reader.and_then(|reader| reader.info()) {
            Ok(info) => Some(self.called(&info)),
            Err(StoreError::NotFound) => None,
            Err(_) => Some(Called::default()),
        }
    }

    /// The session that somebody calls like this. `sepulkit` also takes a part of its ID or title, or `last`, so it may be
    /// any of several. An [`UNKNOWN`] stands for whatever nobody knows yet. Blocks.
    pub fn find_called(&self, session: &str) -> Called {
        let name = match names::Channel::parse(session) {
            Some(names::Channel::Session(name)) => name,
            _ => session,
        };
        let is_last = session.trim() == "last";
        if let Some(exact) = self.find_exactly(name).filter(|_| !is_last) {
            return exact;
        }
        let Ok(all) = self.store.list() else {
            return Called::default();
        };
        let lower = name.trim().to_lowercase();
        let is_it = |text: &str| {
            let text = text.to_lowercase();
            lower.split(UNKNOWN).all(|part| text.contains(part))
        };
        let fits = |info: &SessionInfo| {
            let name = Marks::of(info).name.unwrap_or_default();
            let texts = [info.id.to_string(), name, summary::title(info)];
            is_last || texts.iter().any(|text| is_it(text))
        };
        let fitting = all.into_iter().map(|listed| listed.info);
        let fitting: Vec<SessionInfo> = fitting.filter(fits).collect();
        let is_unknown = lower.contains(UNKNOWN);
        if let ([only], false) = (&*fitting, is_unknown) {
            // The list may not know its latest state, or that nobody can read it.
            return self.find_exactly(&only.id.to_string()).unwrap_or_default();
        }
        // It may be one of another program that isn't here yet.
        let new = (fitting.is_empty() || is_unknown).then(|| Called {
            there: self.in_new(),
            ..Called::default()
        });
        let fitting = fitting.iter().map(|info| self.called(info));
        Called::any_of(fitting.chain(new).collect())
    }

    /// What counts in the next run of this automation, if it gets a session of its own.
    pub fn in_next_run(&self, automation: &str) -> There {
        let runs = self.automations.runs_of(automation);
        runs.map_or(There::Unclear, |runs| self.there(runs.allow_all.next()))
    }

    /// What counts where this agent works, and the automation by whose runs its session goes. `None` if there's no
    /// such session here, or if it can't be read. Blocks.
    pub fn said_in(&self, session: &str) -> Option<(Option<AllowAll>, Option<String>)> {
        let marks = self.marks_of(session)?;
        let runs_of = marks.runs_of().map(str::to_owned);
        Some((self.words_in(&marks).said, runs_of))
    }

    fn marks_of(&self, session: &str) -> Option<Marks> {
        self.info_of(session).map(|info| Marks::of(&info))
    }

    /// `None` if there's no such session here, or if it can't be read. Blocks.
    pub fn info_of(&self, session: &str) -> Option<SessionInfo> {
        let Some(names::Channel::Session(name)) = names::Channel::parse(session) else {
            return None;
        };
        let reader = self.store.read(names::session_id(name)).ok()?;
        reader.info().ok()
    }

    /// What a new session gets that the agent of this one wants. `by` is the right with which it's created. Blocks.
    pub fn like_in(&self, session: Option<&str>, by: Option<GrantId>) -> Like {
        let Some(marks) = session.and_then(|session| self.marks_of(session)) else {
            return Like::default();
        };
        let said = marks.allow_all.filter(|said| self.still_counts(said));
        let in_run = marks.runs_of().map(|id| {
            let own = InRun::of(&marks);
            InRun {
                of_agent: own.of_agent.map(|said| said.with(by)),
                here: own.here.map(|here| Here {
                    said: here.said.map(|said| said.with(by)),
                    ..here
                }),
                helps: Some(id.to_owned()),
                ..own
            }
        });
        Like {
            said: said.map(|said| said.with(by)),
            in_run,
        }
    }

    /// What a run of this automation takes along when it begins with this right. If it had a session before that has only
    /// said why it can't begin, what they've said there still counts. Blocks.
    pub fn like_agent(
        &self,
        automation: &str,
        place: &SetUpIn,
        was_in: Option<&str>,
        by: Option<GrantId>,
    ) -> Like {
        // This comes first. If they want to be asked again there from now on, that's news for this run.
        let known = self.automations.runs_of(automation);
        let again = known.and_then(|runs| runs.allow_all.again);
        let there = place.session.as_deref();
        let there = there.and_then(|session| self.said_in(session));
        let said = there.map_or(place.known, |(said, _)| said);
        let said = said.map(|said| said.with(by));
        let before = was_in.and_then(|name| self.marks_of(&names::session_uri(name)));
        Like {
            said,
            in_run: Some(InRun {
                of_agent: said,
                again: again.map(|again| again.at),
                here: before.and_then(|marks| InRun::of(&marks).here),
                helps: None,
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
                let after = runs.allow_all.at;
                Some(InRun {
                    here: Some(Here { said, after }),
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

    /// The run begins here. If the user has said something in this session already, that still counts.
    pub fn take_along(&mut self, like: Like) {
        let in_run = self.marks.allow_all_in_run.as_ref();
        if in_run.is_none_or(|it| it.here.is_none()) {
            (self.marks.allow_all, self.marks.allow_all_in_run) = (like.said, like.in_run);
            self.marks_have_changed();
        }
        self.look_at_allow_all();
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
        // If they allow it there again after this, it's still a no here.
        in_run.hear(words.runs.and_then(|runs| runs.allow_all.again));
        if !words.is_only_here {
            in_run.here = None;
        }
        in_run
            .of_agent
            .take_if(|said| !self.host.still_counts(said));
        let is_same = in_run == InRun::of(&self.marks) || words.runs.is_none();
        if is_same && self.marks.allow_all == words.for_old {
            return;
        }
        self.marks.allow_all_in_run = words.runs.map(|_| in_run);
        self.marks.allow_all = words.for_old;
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

    /// The session of a run that has taken this along. `here` is what they've said in it, and after which word about all of
    /// them.
    fn run(of_agent: Option<bool>, here: Option<(Option<bool>, Option<i64>)>) -> Marks {
        let here = here.map(|(on, after)| Here {
            said: said(on),
            after: after.map(at),
        });
        Marks {
            run: Some(RunOf {
                automation: "a".into(),
                id: Uuid::nil(),
            }),
            allow_all_in_run: Some(InRun {
                of_agent: said(of_agent),
                here,
                ..InRun::default()
            }),
            ..Marks::default()
        }
    }

    fn runs(on: Option<bool>, second: Option<i64>) -> Option<Runs> {
        let allow_all = InRuns {
            said: said(on),
            at: second.map(at),
            ..InRuns::default()
        };
        let kind = Kind::Repeating;
        Some(Runs { allow_all, kind })
    }

    /// What counts there, what an older version would go by, and whether that's only about this session.
    fn counts(marks: &Marks, runs: Option<Runs>) -> (Option<bool>, Option<bool>, bool) {
        let words = Words::in_run(marks, runs, |_| true);
        let [said, for_old] = [words.said, words.for_old].map(|it| it.map(|said| said.on));
        (said, for_old, words.is_only_here)
    }

    /// If a name fits several sessions, nobody knows which one it will be.
    #[test]
    fn it_is_unclear_if_it_may_be_one_that_asks_or_one_that_does_not() {
        use There::{AllowsAll, Asks, Unclear};
        for (all, there, has_title) in [
            (&[Asks][..], Asks, true),
            (&[AllowsAll], AllowsAll, true),
            (&[Unclear], Unclear, true),
            (&[Asks, Asks], Asks, false),
            (&[AllowsAll, AllowsAll], AllowsAll, false),
            (&[Asks, AllowsAll], Unclear, false),
            (&[Asks, Unclear, Asks], Unclear, false),
        ] {
            let id = SessionId::new();
            let called = all.iter().map(|there| Called {
                there: *there,
                title: Some("A".into()),
                id: Some(id),
            });
            let expected = Called {
                there,
                title: has_title.then(|| "A".into()),
                id: has_title.then_some(id),
            };
            assert_eq!(Called::any_of(called.collect()), expected, "{all:?}");
        }
    }

    #[test]
    fn the_last_word_counts() {
        let no_here = |after| Some((NO, after));
        for (marks, runs, expected) in [
            // Nobody has said anything about the runs, so it's what the run has taken along.
            (run(None, None), runs(None, None), (None, None, false)),
            (run(YES, None), runs(None, None), (YES, YES, false)),
            (run(YES, None), runs(NO, Some(1)), (NO, NO, false)),
            // They've taken back what they've said about these.
            (run(YES, None), runs(None, Some(1)), (YES, YES, false)),
            // An older version wouldn't hear of it if they took this back.
            (run(None, None), runs(YES, Some(1)), (YES, None, false)),
            (run(NO, None), runs(YES, Some(1)), (YES, NO, false)),
            (run(YES, no_here(None)), runs(None, None), (NO, NO, true)),
            (
                run(YES, no_here(Some(1))),
                runs(YES, Some(1)),
                (NO, NO, true),
            ),
            (
                run(YES, no_here(None)),
                runs(YES, Some(1)),
                (YES, YES, false),
            ),
            (
                run(YES, no_here(Some(1))),
                runs(YES, Some(3)),
                (YES, YES, false),
            ),
            (
                run(YES, no_here(Some(1))),
                runs(None, Some(3)),
                (YES, YES, false),
            ),
            // An older version has forgotten what they've said about these.
            (run(YES, no_here(Some(1))), runs(None, None), (NO, NO, true)),
            // The clock was ahead when they said it here.
            (
                run(None, Some((YES, Some(9)))),
                runs(NO, Some(1)),
                (NO, NO, false),
            ),
            // It should be like everywhere, whatever else counts here.
            (
                run(YES, Some((None, Some(1)))),
                runs(YES, Some(1)),
                (None, None, true),
            ),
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
            assert_eq!(counts(&old, runs(all, second)), (expected, own, false));
        }
    }

    /// The file with the automations was damaged, for example. The session still knows that they've said no.
    #[test]
    fn a_no_that_only_the_session_still_knows_counts() {
        for (second, own, expected) in [
            (None, NO, NO),
            (None, YES, None),
            // They've taken it back.
            (Some(1), NO, None),
        ] {
            let marks = Marks {
                allow_all: said(own),
                ..run(None, None)
            };
            let found = counts(&marks, runs(None, second));
            assert_eq!(found, (expected, expected, false), "{second:?} {own:?}");
        }
    }

    /// What they say where its agent works, one word after the other. The run begins after the first one. Its session looks
    /// each time if it's open, and otherwise only at the end.
    #[test]
    fn a_run_asks_again_once_they_want_that_where_its_agent_works() {
        for (words, open, closed) in [
            (&[YES][..], YES, YES),
            (&[YES, NO], NO, NO),
            (&[YES, None], None, None),
            (&[None, NO], NO, NO),
            // Nobody has seen what this one asks.
            (&[None, YES], None, None),
            (&[NO, YES], NO, NO),
            (&[YES, NO, YES], NO, NO),
            (&[YES, None, YES], None, None),
            // To take back a no is no yes.
            (&[NO, None], NO, NO),
            (&[YES, NO, None], NO, NO),
            // Nobody has asked anything in there since the no.
            (&[YES, NO, YES, None], NO, None),
        ] {
            for (looks, expected) in [(true, open), (false, closed)] {
                let mut all = InRuns::default();
                all.hear_agent(said(words[0]), at(1));
                let mut in_run = InRun {
                    of_agent: said(words[0]),
                    again: all.again.map(|again| again.at),
                    ..InRun::default()
                };
                for on in &words[1..] {
                    // Also if the clock has stopped.
                    all.hear_agent(said(*on), at(1));
                    if looks {
                        in_run.hear(all.again);
                    }
                }
                let marks = Marks {
                    allow_all_in_run: Some(in_run),
                    ..run(None, None)
                };
                let allow_all = all;
                let kind = Kind::Repeating;
                let found = counts(&marks, Some(Runs { allow_all, kind }));
                assert_eq!(found, (expected, expected, false), "{words:?} {looks}");
            }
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
        let mut marks = run(NO, Some((YES, Some(1))));
        let words = |marks: &Marks| Words::in_run(marks, runs(YES, Some(1)), |said| !said.on);
        let of_lost = words(&marks);
        assert_eq!((of_lost.said, of_lost.is_only_here), (said(NO), false));
        marks.allow_all_in_run = None;
        assert_eq!(words(&marks).said, None);
    }
}
