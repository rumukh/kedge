//! What automations do next.
//!
//! Nothing in here waits, asks the disk or looks at a clock. [`Machine::step`] gets to know what has
//! happened, changes the state and returns what has to be done. The host only does that once the
//! state is saved. So whatever was begun when a host dies, the next one knows of it and does it once
//! more, with the same IDs. Sessions take a prompt with the same ID only once.
//!
//! - **Once.** All times up to [`Automation::settled`] are over. That's saved together with the run
//!   that was begun for them, or with the look.
//! - **Never two at once.** What's due while the last run isn't over is left out. If several times
//!   were missed, there's a single run for all of them.
//! - **A clock that jumps** ahead makes automations due, once. If it goes back, nothing runs again that
//!   has run already. If it's behind for more than a day, it was wrong before, so everything goes by
//!   the new time. But not at once, because small computers wake up in 1970 and only then ask what
//!   time it is.

use std::collections::{BTreeMap, HashSet, VecDeque};

use ahp_types::state::AutomationDefinition;
use jiff::{SignedDuration, Timestamp, civil::Date};
use sepulkit_core::id::{GrantId, PromptId};
use sepulkit_link::automations::LeaveReason;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::plan::{Place, Plan};

/// Nobody has so many. If there are more, an agent has gone wild.
pub const MOST: usize = 100;

/// So many runs are kept of each. What's older is only in the list of sessions.
pub const MOST_RUNS: usize = 20;

/// So many failures in a row, and it stops.
const MOST_FAILURES: u32 = 3;

/// So many IDs of those that are gone are kept, see [`Machine::add`].
const MOST_GONE: usize = 100;

/// So many days of costs. The window shows 30.
const MOST_DAYS: usize = 60;

/// Whatever is due for longer than this is late. The host looks every few seconds.
const LATE: SignedDuration = SignedDuration::from_mins(2);

/// How long it takes until the host tries once more to give a prompt to a session that can't take it,
/// or to go on after an outage. The longer that lasts, the less often it tries.
const SHORTEST_PAUSE: SignedDuration = SignedDuration::from_mins(10);
const LONGEST_PAUSE: SignedDuration = SignedDuration::from_hours(1);

/// After an outage, it doesn't try for longer than this.
const PATIENCE: SignedDuration = SignedDuration::from_hours(24);

/// The pauses before a command that didn't work looks once more.
const PAUSES_OF_LOOK: [SignedDuration; 2] =
    [SignedDuration::from_mins(1), SignedDuration::from_mins(5)];

/// If a command has looked for so long for something that starts the agent once, and has found nothing,
/// then the agent starts anyway. Otherwise nobody would ever hear why it hasn't come.
const LONGEST_WAIT: SignedDuration = SignedDuration::from_hours(7 * 24);

/// See the [module documentation](self).
const FAR_BACK: SignedDuration = SignedDuration::from_hours(24);
const UNTIL_BELIEVED: SignedDuration = SignedDuration::from_mins(10);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Machine {
    pub all: Vec<Automation>,
    /// The IDs of the last ones that aren't there any more.
    pub gone: VecDeque<String>,
    /// Since when the clock has been far behind.
    back_since: Option<Timestamp>,
}

/// These are saved, so they may only grow.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Automation {
    /// The name that its client has given to it.
    pub id: String,
    pub definition: AutomationDefinition,
    /// What the definition means. `None` if this host doesn't understand it, for example because it
    /// doesn't know the time zone.
    #[serde(skip)]
    pub plan: Option<Plan>,
    /// The right with which somebody has set it up or changed it last. `None` is the user of this
    /// computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<GrantId>,
    /// The session whose agent has set it up. `None` if it was the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub created: Timestamp,
    pub modified: Timestamp,
    /// Every time up to this one is over.
    pub settled: Timestamp,
    /// The first one after that. It follows from the rest, but it takes a moment to find out.
    #[serde(skip)]
    due: Option<Timestamp>,
    /// How many runs have started by themselves since it was switched on.
    #[serde(default)]
    pub admitted: i64,
    /// In a row.
    #[serde(default)]
    pub failures: u32,
    /// Why it has stopped by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_out: Option<LeftOut>,
    /// What its command had printed the last time, unless nobody has cared for that yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub known: Vec<String>,
    /// When the command has looked last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looked: Option<Timestamp>,
    /// The look that's under way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<Look>,
    /// The newest comes first. That's the only one that can still go on.
    #[serde(default)]
    pub runs: VecDeque<Run>,
    /// In billionths of a credit.
    #[serde(default)]
    pub costs: BTreeMap<Date, u64>,
    /// How many automations have led to this one without a word of the user in between.
    #[serde(default)]
    pub links: u32,
    /// Maybe nobody was asked about its command, because the user trusted the folder.
    #[serde(default)]
    pub needs_trust: bool,
    /// It has done what it was for, so the next [`Event::Tick`] removes it.
    #[serde(default)]
    pub is_over: bool,
    /// Somebody has removed it, and only its last run goes on, with the same limit as before.
    #[serde(default)]
    pub is_removed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOut {
    pub count: u32,
    pub last: Timestamp,
    pub why: LeaveReason,
}

/// A command that finds out whether there's something to do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    pub id: Uuid,
    pub cause: Cause,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<GrantId>,
    /// How often it didn't work.
    #[serde(default)]
    pub failures: u32,
    /// When to try again. `None` while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<Timestamp>,
}

/// Why there's a run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    Time {
        trigger: String,
        at: Timestamp,
        is_late: bool,
    },
    /// Somebody wanted it. The text is the ID of that wish.
    Hand(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: Uuid,
    pub cause: Cause,
    /// With which right it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<GrantId>,
    pub created: Timestamp,
    /// When its session took the prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<Timestamp>,
    /// The name of its session.
    pub session: String,
    /// Whether the session is only for this run.
    pub is_own: bool,
    /// Its command didn't work, so it only finds out why. What the automation is for is still to come.
    #[serde(default)]
    pub is_repair: bool,
    pub prompt: PromptId,
    /// What the command has printed, or why it didn't work. Only as long as it matters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printed: Option<Result<Vec<String>, String>>,
    /// In billionths of a credit.
    #[serde(default)]
    pub cost: u64,
    /// When to try again what didn't work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<Ended>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ended {
    pub at: Timestamp,
    pub how: End,
    /// How the last answer of the agent starts.
    #[serde(default)]
    pub said: String,
    /// The agent had nothing to report.
    #[serde(default)]
    pub is_quiet: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    Completed,
    /// The user has stopped it.
    Cancelled,
    Failed {
        why: Why,
        message: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// The model couldn't be reached. That says nothing about the automation.
    Outage,
    /// It has reached its limit for the day.
    Limit,
    // Also stands for anything a newer version may add, so it has to come last.
    #[serde(other)]
    Other,
}

#[derive(Clone)]
pub enum Event {
    /// The host has just started with this state.
    Started,
    /// Time goes on.
    Tick,
    Add(Box<New>),
    /// The same for one that's there already. The definition is the whole new one.
    Change(Box<New>),
    Remove(String),
    /// Somebody wants a run now. If this wish was there before, nothing happens.
    Run {
        id: String,
        wish: String,
        by: Option<GrantId>,
    },
    /// What came of [`Action::Look`]: all that the command has printed, or why it didn't work.
    Looked {
        look: Uuid,
        printed: Result<String, String>,
    },
    /// From the session of a run.
    Heard {
        run: Uuid,
        news: News,
    },
    /// It can't go on, for this reason.
    Stop {
        id: String,
        problem: String,
    },
    /// Nobody has this right any more.
    TakeBack(GrantId),
}

impl Event {
    /// The right that somebody needs for it.
    pub fn by(&self) -> Option<GrantId> {
        match self {
            Self::Add(new) | Self::Change(new) => new.by,
            Self::Run { by, .. } => *by,
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct New {
    pub id: String,
    pub definition: AutomationDefinition,
    pub plan: Plan,
    pub by: Option<GrantId>,
    pub from: Option<String>,
    pub links: u32,
    pub needs_trust: bool,
    /// What its command has printed just now. `None` if it didn't have to look.
    pub printed: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// The session has the prompt. The agent may still have to finish something else.
    Given,
    /// The session can't take it before the user has done something there.
    Busy,
    /// What the run has cost until now.
    Cost(u64),
    Ended {
        how: End,
        said: String,
        is_quiet: bool,
    },
    /// It can't run, and it never has.
    Refused(String),
    /// Its session can't take any prompt any more, neither this one nor the next.
    Gone(String),
}

/// What the host has to do. Each can come again after a crash. The first text is the ID of the
/// automation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Run the command, and tell what it has printed.
    Look(String, Uuid),
    /// Give the prompt to the session of this run, which may have to be created before.
    Start(String, Uuid),
    /// Ask the session how it's going.
    Ask(String, Uuid),
    /// Go on after a failure.
    Resume(String, Uuid),
    /// The run has reached the limit, so the agent has to stop after its current step.
    Halt(String, Uuid),
    /// The outage lasts too long. Until now, the run was going to go on by itself, so nobody was told
    /// that it has failed.
    GiveUp(String, Uuid),
    /// The next run has begun. If the user has seen this session, they don't need it any more.
    TidyUp { session: String },
    /// There was nothing to report in this session, and by now nobody can want to know that any more.
    Forget { session: String },
}

impl Machine {
    /// With everything that was saved.
    pub fn new(mut all: Vec<Automation>, gone: VecDeque<String>) -> Self {
        for it in &mut all {
            match Plan::read(&it.definition) {
                Ok(plan) => it.plan = Some(plan),
                Err(problem) => it.stop(problem),
            }
            it.settle(it.settled);
        }
        Self {
            all,
            gone,
            back_since: None,
        }
    }

    /// Also finds one that was removed, as long as its last run goes on.
    pub fn find(&self, id: &str) -> Option<&Automation> {
        self.all.iter().find(|it| it.id == id)
    }

    /// The error is for the user. After one, the state isn't good any more, so take the one from
    /// before.
    pub fn step(&mut self, now: Timestamp, event: Event) -> Result<Vec<Action>, String> {
        let mut actions = Vec::new();
        match event {
            Event::Started => self.all.iter().for_each(|it| it.go_on(&mut actions)),
            Event::Tick => {
                let over = self.all.extract_if(.., |it| it.is_over);
                let over: Vec<String> = over.map(|it| it.id).collect();
                over.into_iter().for_each(|id| self.forget(id));
                self.look_at_clock(now);
                for it in &mut self.all {
                    it.tick(now, &mut actions);
                }
            }
            Event::Add(new) => self.add(now, *new, &mut actions)?,
            Event::Change(new) => {
                let id = new.id.clone();
                self.find_mut(&id)?.change(now, *new, &mut actions);
            }
            Event::Remove(id) => {
                self.all.retain_mut(|it| it.id != id || it.remove());
                self.forget(id);
            }
            Event::Run { id, wish, by } => {
                let it = self.find_mut(&id)?;
                it.run_by_hand(now, wish, by, &mut actions)?;
            }
            Event::Looked { look, printed } => {
                let is_it = |it: &&mut Automation| it.look.as_ref().is_some_and(|it| it.id == look);
                if let Some(it) = self.all.iter_mut().find(is_it) {
                    it.has_looked(now, printed, &mut actions);
                }
            }
            Event::Heard { run, news } => {
                let is_it = |it: &&mut Automation| it.active().is_some_and(|it| it.id == run);
                if let Some(it) = self.all.iter_mut().find(is_it) {
                    it.hear(now, news, &mut actions);
                }
            }
            Event::Stop { id, problem } => {
                if let Ok(it) = self.find_mut(&id) {
                    it.end_run_that_looks(now, &problem);
                    it.stop(problem);
                }
            }
            Event::TakeBack(grant) => {
                let is_lost = |it: &&mut Automation| it.by == Some(grant) && it.is_on();
                let lost = self.all.iter_mut().filter(is_lost);
                lost.for_each(|it| it.stop(NOT_ANY_MORE.into()));
            }
        }
        // The agent of an old run may have set up something that goes on there.
        let is_needed = |session: &str| self.all.iter().any(|it| it.goes_on_in(session));
        actions.retain(|it| !matches!(it, Action::Forget { session } if is_needed(session)));
        Ok(actions)
    }

    /// When the next [`Event::Tick`] has something to do, unless the clock jumps. It can be over.
    pub fn next(&self, now: Timestamp) -> Option<Timestamp> {
        let next = |it: &Automation| {
            let look = it.look.as_ref().and_then(|look| look.again);
            let run = it.active().and_then(|run| run.again);
            let due = it.due.filter(|_| it.definition.enabled);
            let over = it.is_over.then_some(now);
            [over, look, run, due].into_iter().flatten().min()
        };
        self.all.iter().filter_map(next).min()
    }

    fn find_mut(&mut self, id: &str) -> Result<&mut Automation, String> {
        let is_it = |it: &&mut Automation| it.id == id && !it.is_over && !it.is_removed;
        let found = self.all.iter_mut().find(is_it);
        found.ok_or_else(|| "This automation isn't there any more.".into())
    }

    fn forget(&mut self, id: String) {
        self.gone.retain(|it| *it != id);
        self.gone.push_back(id);
        while self.gone.len() > MOST_GONE {
            self.gone.pop_front();
        }
    }

    /// A client that has lost its connection asks once more, and by then the automation may have run
    /// already and be gone.
    fn add(&mut self, now: Timestamp, new: New, actions: &mut Vec<Action>) -> Result<(), String> {
        if self.gone.contains(&new.id) {
            return Err("An automation with this ID was there already, and it's gone.".into());
        }
        if let Some(known) = self.find(&new.id) {
            let is_same = known.definition.message == new.definition.message;
            return match is_same {
                true => Ok(()),
                false => Err("There's already another automation with this ID.".into()),
            };
        }
        if self.all.len() >= MOST {
            return Err(format!(
                "There are {MOST} automations already, and that's the limit. Remove some first."
            ));
        }
        let mut automation = Automation {
            id: new.id,
            definition: new.definition,
            plan: Some(new.plan),
            by: new.by,
            from: new.from,
            created: now,
            modified: now,
            settled: now,
            due: None,
            admitted: 0,
            failures: 0,
            problem: None,
            left_out: None,
            known: Vec::new(),
            looked: None,
            look: None,
            runs: VecDeque::new(),
            costs: BTreeMap::new(),
            links: new.links,
            needs_trust: new.needs_trust,
            is_over: false,
            is_removed: false,
        };
        automation.settle(now);
        automation.take_first_look(now, new.printed.as_deref(), actions);
        self.all.push(automation);
        Ok(())
    }

    /// See the [module documentation](self).
    fn look_at_clock(&mut self, now: Timestamp) {
        let is_far_back = |it: &Automation| it.settled.duration_since(now) > FAR_BACK;
        if !self.all.iter().any(is_far_back) {
            self.back_since = None;
            return;
        }
        let since = *self.back_since.get_or_insert(now);
        if now < since {
            self.back_since = Some(now);
        } else if now.duration_since(since) >= UNTIL_BELIEVED {
            self.back_since = None;
            let wrong = self.all.iter_mut().filter(|it| is_far_back(it));
            wrong.for_each(|it| it.settle(now));
        }
    }
}

const NOT_ANY_MORE: &str = "The device that had set it up may not do that any more.";

impl Automation {
    pub fn active(&self) -> Option<&Run> {
        self.runs.front().filter(|run| run.ended.is_none())
    }

    fn active_mut(&mut self) -> Option<&mut Run> {
        self.runs.front_mut().filter(|run| run.ended.is_none())
    }

    pub fn run(&self, id: Uuid) -> Option<&Run> {
        self.runs.iter().find(|run| run.id == id)
    }

    /// The one that somebody has wanted with this ID.
    pub fn run_for(&self, wish: &str) -> Option<&Run> {
        let mut runs = self.runs.iter();
        runs.find(|run| matches!(&run.cause, Cause::Hand(it) if it == wish))
    }

    fn goes_on_in(&self, session: &str) -> bool {
        let place = self.plan.as_ref().map(|plan| &plan.place);
        matches!(place, Some(Place::Session(name)) if name == session)
    }

    /// From now on, every time up to this one is over.
    fn settle(&mut self, at: Timestamp) {
        self.settled = at;
        self.due = self.plan.as_ref().and_then(|plan| plan.next(at));
    }

    /// Whether something may start by itself.
    pub fn is_on(&self) -> bool {
        let is_looking = |look: &Look| matches!(look.cause, Cause::Time { .. });
        self.definition.enabled || self.look.as_ref().is_some_and(is_looking)
    }

    fn is_busy(&self) -> bool {
        self.look.is_some() || self.active().is_some()
    }

    pub fn cost_of_day(&self, now: Timestamp) -> u64 {
        let plan = self.plan.as_ref();
        let day = plan.and_then(|plan| self.costs.get(&plan.day(now)));
        day.copied().unwrap_or_default()
    }

    pub fn is_at_limit(&self, now: Timestamp) -> bool {
        let limit = self.plan.as_ref().and_then(|plan| plan.limit);
        limit.is_some_and(|limit| self.cost_of_day(now) >= limit)
    }

    /// From now on, nothing starts by itself any more. What's running goes on.
    fn stop(&mut self, problem: String) {
        self.definition.enabled = false;
        self.problem = Some(problem);
        self.stop_looking();
    }

    /// Returns whether it's still needed: an agent that works goes on, and its limit still counts.
    fn remove(&mut self) -> bool {
        self.definition.enabled = false;
        self.look = None;
        self.is_removed = self.active().is_some_and(|run| run.started.is_some());
        self.is_removed
    }

    /// What somebody wants to see now goes on.
    fn stop_looking(&mut self) {
        let is_timed = |look: &mut Look| matches!(look.cause, Cause::Time { .. });
        self.look.take_if(is_timed);
    }

    /// Somebody wanted a run now, and its command can't even look.
    fn end_run_that_looks(&mut self, now: Timestamp, problem: &str) {
        if self.look.take().is_some() && self.active().is_some() {
            self.end_run(never_ran(now, problem.to_owned()));
        }
    }

    /// After a start of the host, nobody knows how far the last one has come.
    fn go_on(&self, actions: &mut Vec<Action>) {
        let id = self.id.clone();
        if let Some(look) = &self.look {
            if look.again.is_none() {
                actions.push(Action::Look(id, look.id));
            }
        } else if let Some(run) = self.active() {
            match (run.again, run.started) {
                (Some(_), _) => {}
                (None, None) => actions.push(Action::Start(id, run.id)),
                (None, Some(_)) => actions.push(Action::Ask(id, run.id)),
            }
        } else if let Some(run) = self.runs.front()
            && let Some(Ended { how, .. }) = &run.ended
            && how.why() == Some(Why::Outage)
        {
            // Maybe the last host didn't get to it.
            actions.push(Action::GiveUp(id, run.id));
        }
    }

    fn tick(&mut self, now: Timestamp, actions: &mut Vec<Action>) {
        let Some(plan) = self.plan.clone() else {
            return;
        };
        let id = self.id.clone();
        if let Some(look) = &mut self.look
            && look.again.take_if(|at| is_time(now, *at)).is_some()
        {
            actions.push(Action::Look(id.clone(), look.id));
        }
        if let Some(run) = self.active_mut()
            && run.again.take_if(|at| is_time(now, *at)).is_some()
        {
            actions.push(match run.started {
                None => Action::Start(id, run.id),
                Some(_) => Action::Resume(id, run.id),
            });
        }
        if plan.end.is_some_and(|end| now >= end) {
            self.definition.enabled = false;
        }
        if !self.definition.enabled || self.due.is_none_or(|due| due > now) {
            return;
        }
        let Some((times, at, count)) = plan.last(self.settled, now) else {
            return;
        };
        let is_late = now.duration_since(at) > LATE;
        let why = match is_late && times.only_in_time {
            true => Some(LeaveReason::Late),
            false if self.is_busy() => Some(LeaveReason::Running),
            false if self.is_at_limit(now) => Some(LeaveReason::Limit),
            false => None,
        };
        // There's no other time for this one, so it waits.
        if plan.is_single() && matches!(why, Some(LeaveReason::Running | LeaveReason::Limit)) {
            return;
        }
        self.settle(at);
        if let Some(why) = why {
            let before = self.left_out.as_ref().map_or(0, |it| it.count);
            self.left_out = Some(LeftOut {
                count: before.saturating_add(count),
                last: at,
                why,
            });
            return;
        }
        let cause = Cause::Time {
            trigger: times.trigger.clone(),
            at,
            is_late,
        };
        match plan.look {
            Some(_) => self.look_first(Uuid::now_v7(), cause, self.by, actions),
            None => self.start(now, cause, None, actions),
        }
    }

    fn look_first(
        &mut self,
        id: Uuid,
        cause: Cause,
        by: Option<GrantId>,
        actions: &mut Vec<Action>,
    ) {
        self.look = Some(Look {
            id,
            cause,
            by,
            failures: 0,
            again: None,
        });
        actions.push(Action::Look(self.id.clone(), id));
    }

    fn start(
        &mut self,
        now: Timestamp,
        cause: Cause,
        printed: Option<Result<Vec<String>, String>>,
        actions: &mut Vec<Action>,
    ) {
        if let Some(run) = self.add_run(now, cause, self.by, printed, actions) {
            actions.push(Action::Start(self.id.clone(), run));
        }
    }

    fn add_run(
        &mut self,
        now: Timestamp,
        cause: Cause,
        by: Option<GrantId>,
        printed: Option<Result<Vec<String>, String>>,
        actions: &mut Vec<Action>,
    ) -> Option<Uuid> {
        let plan = self.plan.as_ref()?;
        let (session, is_own) = match &plan.place {
            Place::Session(name) => (name.clone(), false),
            Place::New(_) => (Uuid::now_v7().to_string(), true),
        };
        let is_repair = matches!(printed, Some(Err(_)));
        let run = Run {
            id: Uuid::now_v7(),
            cause,
            by,
            created: now,
            started: None,
            session,
            is_own,
            is_repair,
            prompt: PromptId::new(),
            printed,
            cost: 0,
            again: None,
            ended: None,
        };
        if run.is_due() {
            self.admitted += 1;
            if plan.once || plan.most_runs.is_some_and(|most| self.admitted >= most) {
                self.definition.enabled = false;
            }
        }
        self.left_out = None;
        if let Some(last) = self.runs.front_mut() {
            last.printed = None;
            if last.is_own {
                let session = last.session.clone();
                actions.push(Action::TidyUp { session });
            }
        }
        let id = run.id;
        self.runs.push_front(run);
        for old in self.runs.drain(MOST_RUNS.min(self.runs.len())..) {
            if old.is_own && old.ended.is_some_and(|it| it.is_quiet) {
                let session = old.session;
                actions.push(Action::Forget { session });
            }
        }
        Some(id)
    }

    fn run_by_hand(
        &mut self,
        now: Timestamp,
        wish: String,
        by: Option<GrantId>,
        actions: &mut Vec<Action>,
    ) -> Result<(), String> {
        if self.run_for(&wish).is_some() {
            return Ok(());
        }
        let cause = Cause::Hand(wish);
        if self.is_busy() {
            return Err("It's at work already.".into());
        }
        let Some(plan) = self.plan.clone() else {
            return Err(self.problem.clone().unwrap_or_default());
        };
        if self.is_at_limit(now) {
            return Err(format!("{} Raise that first.", at_limit(&plan)));
        }
        let Some(run) = self.add_run(now, cause.clone(), by, None, actions) else {
            return Ok(());
        };
        match plan.look {
            Some(_) => self.look_first(Uuid::now_v7(), cause, by, actions),
            None => actions.push(Action::Start(self.id.clone(), run)),
        }
        Ok(())
    }

    fn has_looked(
        &mut self,
        now: Timestamp,
        printed: Result<String, String>,
        actions: &mut Vec<Action>,
    ) {
        let Some(mut look) = self.look.take() else {
            return;
        };
        let is_by_hand = matches!(look.cause, Cause::Hand(_));
        let once = self.plan.as_ref().is_some_and(|plan| plan.once);
        let is_in_vain = once && now.duration_since(self.modified) >= LONGEST_WAIT;
        let printed = match printed {
            Ok(text) => {
                let lines = lines(&text);
                self.looked = Some(now);
                if !is_by_hand && !is_in_vain && !has_news(&lines, &self.known) {
                    self.known = lines;
                    self.failures = 0;
                    self.left_out = None;
                    return;
                }
                Ok(lines)
            }
            Err(problem) => {
                let pause = PAUSES_OF_LOOK.get(look.failures as usize);
                if let Some(pause) = pause.filter(|_| !is_by_hand) {
                    look.failures += 1;
                    look.again = Some(now + *pause);
                    self.look = Some(look);
                    return;
                }
                // The agent finds out what's wrong with it.
                Err(problem)
            }
        };
        if !is_by_hand {
            return self.start(now, look.cause, Some(printed), actions);
        }
        let id = self.id.clone();
        if let Some(run) = self.active_mut() {
            run.printed = Some(printed);
            actions.push(Action::Start(id, run.id));
        }
    }

    fn hear(&mut self, now: Timestamp, news: News, actions: &mut Vec<Action>) {
        let id = self.id.clone();
        let day = self.plan.as_ref().map(|plan| plan.day(now));
        let is_at_limit = self.is_at_limit(now);
        let Some(run) = self.active_mut() else { return };
        // The longer it lasts, the longer it takes.
        let pause = now.duration_since(run.created) / 2;
        let pause = pause.clamp(SHORTEST_PAUSE, LONGEST_PAUSE);
        if matches!(news, News::Given | News::Cost(_) | News::Ended { .. }) {
            run.started.get_or_insert(now);
        }
        match news {
            News::Given => {}
            News::Busy => run.again = Some(now + pause),
            News::Cost(cost) => {
                let more = cost.saturating_sub(run.cost);
                run.cost = run.cost.max(cost);
                let run = run.id;
                if let Some(day) = day.filter(|_| more > 0) {
                    *self.costs.entry(day).or_default() += more;
                    while self.costs.len() > MOST_DAYS {
                        self.costs.pop_first();
                    }
                }
                if self.is_at_limit(now) {
                    actions.push(Action::Halt(id, run));
                }
            }
            News::Ended { how, .. }
                if how.why() == Some(Why::Outage) && now.duration_since(run.created) < PATIENCE =>
            {
                run.again = Some(now + pause);
            }
            // It has a higher one since then, and the last host may not have got to say so.
            News::Ended { how, .. } if how.why() == Some(Why::Limit) && !is_at_limit => {
                actions.push(Action::Resume(id, run.id));
            }
            News::Ended {
                how,
                said,
                is_quiet,
            } => {
                if how.why() == Some(Why::Outage) {
                    actions.push(Action::GiveUp(id, run.id));
                }
                self.end_run(Ended {
                    at: now,
                    how,
                    said,
                    is_quiet,
                });
            }
            News::Refused(problem) => self.end_run(never_ran(now, problem)),
            News::Gone(problem) => {
                let is_own = run.is_own;
                self.end_run(never_ran(now, problem.clone()));
                // Otherwise, the next run gets a new one.
                if !is_own {
                    self.stop(problem);
                }
            }
        }
    }

    fn end_run(&mut self, ended: Ended) {
        let once = self.plan.as_ref().is_some_and(|plan| plan.once);
        let Some(run) = self.active_mut() else { return };
        let (was_due, has_started) = (run.is_due(), run.started.is_some());
        // At its limit, it isn't through with that yet.
        let printed = run.printed.take_if(|_| !ended.is_at_limit());
        let how = ended.how.clone();
        run.again = None;
        run.ended = Some(ended);

        let is_look_broken = matches!(printed, Some(Err(_)));
        let (why, problem) = match how {
            End::Failed { why, message } => (Some(why), message),
            End::Completed | End::Cancelled => {
                // What the user has stopped shouldn't come again either.
                if let Some(Ok(lines)) = printed {
                    self.known = lines;
                }
                if how == End::Completed && !is_look_broken {
                    self.failures = 0;
                }
                (None, String::new())
            }
        };
        if is_look_broken || why == Some(Why::Other) {
            self.failures += 1;
        }
        // If it's switched on, somebody has given it another time while this one ran.
        let was_only_one = once && was_due && !self.definition.enabled;
        if self.is_removed {
            self.is_over = true;
        } else if was_only_one {
            // Its session shows how it has ended. Without one, or if it can still go on, it stays.
            match has_started && why != Some(Why::Limit) {
                true => self.is_over = true,
                false => self.problem = Some(problem),
            }
        } else if self.failures >= MOST_FAILURES {
            let last = match is_look_broken {
                true => "Its command doesn't work.".into(),
                false => format!("The last time: {problem}"),
            };
            self.stop(format!(
                "It has failed {MOST_FAILURES} times in a row. {last}"
            ));
        }
    }

    fn change(&mut self, now: Timestamp, new: New, actions: &mut Vec<Action>) {
        let was_enabled = self.definition.enabled;
        let before = self.plan.replace(new.plan.clone());
        let plan = new.plan;
        self.definition = new.definition;
        self.modified = now;
        self.by = new.by;
        self.links = new.links;
        self.needs_trust = new.needs_trust;
        let has_changed = |what: fn(&Plan, &Plan) -> bool| {
            let before = before.as_ref();
            before.is_none_or(|before| what(before, &plan))
        };
        let looks_elsewhere =
            has_changed(|before, now| before.look != now.look || before.place != now.place);
        let has_new_times = has_changed(|before, now| before.times != now.times);
        // The run that's under way has switched it off. Whoever changes when it's due wants one more.
        if plan.once
            && !was_enabled
            && (has_new_times || looks_elsewhere)
            && self.active().is_some_and(Run::is_due)
        {
            self.definition.enabled = true;
        }
        let enabled = self.definition.enabled;
        let starts = enabled && !was_enabled;
        if starts || has_new_times {
            self.settle(now);
        }
        let is_new_limit =
            |before: &Plan, now: &Plan| before.most_runs.is_none() && now.most_runs.is_some();
        if starts || has_changed(is_new_limit) {
            self.admitted = 0;
        }
        if starts {
            self.failures = 0;
            self.problem = None;
        }
        if !enabled {
            self.stop_looking();
        }
        if looks_elsewhere {
            self.failures = 0;
            self.known.clear();
            self.look_again(actions);
            // The session of a run knows it by now, and the new command prints something else.
            if let Some(run) = self.active_mut().filter(|run| run.started.is_some()) {
                run.printed = None;
            }
        }
        // Whoever raises the limit wants the run to go on that has reached it. A single one has no
        // other run, so that's also what "go on" means there.
        let is_higher = has_changed(|before, now| match (before.limit, now.limit) {
            (Some(before), Some(now)) => now > before,
            (before, now) => before.is_some() && now.is_none(),
        });
        let is_at_limit = self.is_at_limit(now);
        let id = self.id.clone();
        if let Some(run) = self.runs.front_mut()
            && (is_higher || starts && plan.once)
            && !is_at_limit
            && run.ended.take_if(|it| it.is_at_limit()).is_some()
        {
            actions.push(Action::Resume(id, run.id));
            let was_due = run.is_due();
            self.problem = None;
            if plan.once && was_due {
                self.definition.enabled = false;
            }
            // Otherwise, there would soon be a second one.
            self.stop_looking();
        }
        self.take_first_look(now, new.printed.as_deref(), actions);
    }

    /// Whatever the old command says doesn't matter any more.
    fn look_again(&mut self, actions: &mut Vec<Action>) {
        let Some(look) = self.look.take() else { return };
        let has_look = self.plan.as_ref().is_some_and(|plan| plan.look.is_some());
        match look.cause {
            // It has looked just now.
            Cause::Time { .. } => {}
            Cause::Hand(_) if has_look => {
                self.look_first(Uuid::now_v7(), look.cause, look.by, actions);
            }
            Cause::Hand(_) => {
                if let Some(run) = self.active() {
                    actions.push(Action::Start(self.id.clone(), run.id));
                }
            }
        }
    }

    /// The command has looked before this was saved. What it prints then is there already. So nobody
    /// has to do anything about that, unless somebody only waits for it.
    fn take_first_look(
        &mut self,
        now: Timestamp,
        printed: Option<&str>,
        actions: &mut Vec<Action>,
    ) {
        let (Some(plan), Some(printed)) = (&self.plan, printed) else {
            return;
        };
        self.looked = Some(now);
        let lines = lines(printed);
        if !plan.once {
            self.known = lines;
            return;
        }
        let is_wanted = self.definition.enabled && !self.is_busy();
        if let Some(times) = plan.times.first()
            && is_wanted
            && !lines.is_empty()
        {
            let cause = Cause::Time {
                trigger: times.trigger.clone(),
                at: now,
                is_late: false,
            };
            self.start(now, cause, Some(Ok(lines)), actions);
        }
    }
}

impl Run {
    /// Whether this is what the automation is for, and nothing that somebody wanted in between.
    fn is_due(&self) -> bool {
        matches!(self.cause, Cause::Time { .. }) && !self.is_repair
    }
}

impl End {
    /// Why it has failed, if it has.
    fn why(&self) -> Option<Why> {
        match self {
            Self::Failed { why, .. } => Some(*why),
            Self::Completed | Self::Cancelled => None,
        }
    }
}

impl Ended {
    fn is_at_limit(&self) -> bool {
        self.how.why() == Some(Why::Limit)
    }
}

fn never_ran(at: Timestamp, message: String) -> Ended {
    Ended {
        at,
        how: End::Failed {
            why: Why::Other,
            message,
        },
        said: String::new(),
        is_quiet: false,
    }
}

/// Why it doesn't go on today.
pub fn at_limit(plan: &Plan) -> String {
    let credits = match plan.limit.unwrap_or_default() / 1_000_000_000 {
        1 => "1 credit".into(),
        credits => format!("{credits} credits"),
    };
    let name = &plan.name;
    format!("The automation \"{name}\" has reached its limit of {credits} a day.")
}

/// If it's much too far away, the clock was set back since then.
fn is_time(now: Timestamp, at: Timestamp) -> bool {
    now >= at || at.duration_since(now) > LONGEST_PAUSE
}

/// Also splits where only some programs begin a new line. Otherwise, the agent could take what follows
/// for something that nobody has quoted.
pub fn lines(text: &str) -> Vec<String> {
    let ends = |it| matches!(it, '\n'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}');
    let lines = text.split(ends).map(str::trim_end);
    let lines = lines.filter(|line| !line.is_empty());
    lines.map(str::to_owned).collect()
}

/// Whether there's a line that wasn't there before.
fn has_news(lines: &[String], known: &[String]) -> bool {
    let known: HashSet<&String> = known.iter().collect();
    lines.iter().any(|line| !known.contains(line))
}

#[cfg(test)]
mod tests;
