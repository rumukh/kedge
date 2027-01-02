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
//!   were missed, there's a single run for all of them. But an old one can go on in its session while a
//!   new one is at work: if the user takes it up after a failure, or if something wakes its agent that
//!   nobody has waited for any more.
//! - **A clock that jumps** ahead makes automations due, once. If it goes back, nothing runs again that
//!   has run already. If it's behind for more than a day, it was wrong before, so everything goes by
//!   the new time. But not at once, because small computers wake up in 1970 and only then ask what
//!   time it is.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    ops::RangeBounds,
    path::PathBuf,
    sync::Arc,
};

use ahp_types::state::AutomationDefinition;
use jiff::{SignedDuration, Timestamp, civil::Date};
use sepulkit_core::{
    id::{GrantId, PromptId, SessionId},
    message::Cost as Price,
};
use sepulkit_link::{
    automations::{LeaveReason, Waits},
    extension::Chain,
    when,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    ARCHIVED, BROUGHT_BACK, DELETED, NOWHERE,
    plan::{NANOS, Place, Plan},
};
use crate::{
    names,
    session::{
        allow_all::{AllowAll, InRuns, Kind, Runs},
        sent::SentFrom,
    },
    show,
};

/// Nobody has so many. If there are more, an agent has gone wild.
pub const MOST: usize = 100;

/// So many runs are kept of each. What's older is only in the list of sessions.
pub const MOST_RUNS: usize = 20;

/// So many failures in a row, and it stops.
const MOST_FAILURES: u32 = 3;

/// So many of those that are gone are kept, see [`Gone`].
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

const NOT_THERE: &str = "This automation isn't there any more.";

/// See the [module documentation](self).
const FAR_BACK: SignedDuration = SignedDuration::from_hours(24);
const UNTIL_BELIEVED: SignedDuration = SignedDuration::from_mins(10);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Machine {
    pub all: Vec<Automation>,
    pub gone: Gone,
    /// Since when the clock has been far behind.
    back_since: Option<Timestamp>,
}

/// What matters about the last ones that aren't there any more.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gone {
    /// See [`Machine::add`].
    #[serde(rename = "gone")]
    pub ids: VecDeque<String>,
    /// What the user has said about "Allow all" in their runs, with their IDs. The sessions of these are still there.
    #[serde(rename = "said_of_gone", skip_serializing_if = "VecDeque::is_empty")]
    pub said: VecDeque<(String, InRuns)>,
}

impl Gone {
    fn add(&mut self, id: String) {
        self.ids.retain(|it| *it != id);
        self.ids.push_back(id);
        while self.ids.len() > MOST_GONE {
            self.ids.pop_front();
        }
    }

    fn keep_said(&mut self, it: &Automation) {
        // Also if they've taken it back: what they've said before that in one of its sessions still doesn't count.
        if it.allow_all.at.is_none() && it.allow_all.again.is_none() {
            return;
        }
        self.said.push_back((it.id.clone(), it.allow_all));
        if self.said.len() > MOST_GONE {
            // Without a yes, a session only asks once more. But nothing may ever make a yes of a no.
            let is_no = |(_, all): &(String, InRuns)| {
                all.said.is_some_and(|said| !said.on) || all.again.is_some()
            };
            let oldest = self.said.iter().position(|it| !is_no(it));
            self.said.remove(oldest.unwrap_or_default());
        }
    }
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
    /// If that session goes by the runs of another automation in what's allowed there, the ID of that one. It's only
    /// to know when to look there once more, see [`InRuns::of_agent`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_runs_of: Option<String>,
    pub created: Timestamp,
    pub modified: Timestamp,
    /// Every time up to this one is over.
    pub settled: Timestamp,
    /// The clock was far behind, so [`settled`](Self::settled) went back with it. If it comes to this
    /// time again, everything up to it was over before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_before: Option<Timestamp>,
    /// When it's due, if that's a single time. Cron knows no years, so otherwise it would come back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_time: Option<Timestamp>,
    /// The first one after that. It follows from the rest, but it takes a moment to find out.
    #[serde(skip)]
    due: Option<Timestamp>,
    /// How many runs have started by themselves since it was switched on.
    #[serde(default)]
    pub admitted: i64,
    /// The run that it was for, if that's only one, and if that one has begun. Whoever gives it another
    /// time wants another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_run: Option<Uuid>,
    /// In a row.
    #[serde(default)]
    pub failures: u32,
    /// Why it has stopped by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// That was because it only failed. So it goes on as soon as a run is good, for example one that the user
    /// has wanted after they've repaired something.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gave_up: bool,
    /// The session where it goes on is in the archive. It may have stopped before that, for another reason.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_away: bool,
    /// The same if it was deleted. Until somebody gives it another place, it can only fail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost: Option<Lost>,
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
    /// The newest comes first.
    #[serde(default)]
    pub runs: VecDeque<Run>,
    /// In billionths of a credit.
    #[serde(default)]
    pub costs: BTreeMap<Date, u64>,
    /// So much of that was paid in dollars.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub in_dollars: BTreeMap<Date, u64>,
    /// On these days, a part of that was an estimate.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub estimated: BTreeSet<Date>,
    /// Where its runs come from, if an agent has set it up without a question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain: Option<Chain>,
    /// If that agent was at work for another automation, that one pays for this, and they share its limit. That
    /// ends when the user decides something about this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payer: Option<Payer>,
    /// What that one may still use today. It follows from the rest, see [`Machine::share_limits`].
    #[serde(skip)]
    rest: Option<(u64, Reached)>,
    #[serde(default, skip_serializing_if = "InRuns::is_empty")]
    pub allow_all: InRuns,
    /// If an agent has chosen the folder for its runs, and it isn't in the user's project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_from: Option<SentFrom>,
    /// Where the models of its new sessions are from, unless its definition has one: the same source as the one of the
    /// agent that has set it up, or as the one that new sessions had by then. So it doesn't go to another company
    /// only because the user has tried a model from there. `None` if that's Copilot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Maybe nobody was asked about its command, because the user trusted the folder.
    #[serde(default)]
    pub needs_trust: bool,
    /// It has done what it was for. So the next [`Event::Tick`] forgets it, or hides it, if one of its runs
    /// has left something and may go on.
    #[serde(default)]
    pub is_over: bool,
    #[serde(default)]
    pub is_hidden: bool,
    /// The user has removed it, so nobody sees it any more. It's only here because of what one of its runs
    /// still does or may do, so that the limit counts for that, too.
    #[serde(default)]
    pub is_removed: bool,
}

/// The session where it went on isn't there any more.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lost {
    /// It was a chat, so it had no folder but its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_chat: bool,
    /// Where its agent has worked. `None` if nobody knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
    /// The same as for a session, see [`Marks`](crate::session::summary::Marks::sent_from).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_from: Option<SentFrom>,
}

/// A run whose agent has set up something for later by itself. Its automation has no payer and never gets one:
/// if the agent of what it has set up does the same, that's still for this one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Payer {
    /// The ID of its automation.
    pub automation: String,
    pub run: Uuid,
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
    /// The one before that, if it has only said why the run couldn't begin. What the user has said about "Allow all" in
    /// there is about this run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was_in: Option<String>,
    pub prompt: PromptId,
    /// What the command has printed, or why it didn't work. Only as long as it matters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printed: Option<Result<Vec<String>, String>>,
    /// Why it can't begin, for example because its folder is gone. It gets a session all the same, and all that
    /// this one does is to say so, see [`Prompt::missing`](sepulkit_core::agent::Prompt::missing). So the user hears
    /// of it like of any other failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing: Option<String>,
    /// In billionths of a credit, all of them together.
    #[serde(default)]
    pub cost: u64,
    /// So much of that was paid in dollars.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub in_dollars: u64,
    /// A part of that is an estimate.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_estimate: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub costs: Vec<Cost>,
    /// When to try again what didn't work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<Timestamp>,
    /// Since when the model can't be reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trouble_since: Option<Timestamp>,
    /// Since when its session can't be read or saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stuck_since: Option<Timestamp>,
    /// Why nobody is at work on it, as long as it isn't over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits: Option<Waits>,
    /// What it had cost when this host let it go on with a higher limit. If it comes to its end again
    /// without having cost any more, there's no use in that.
    #[serde(skip)]
    tried_with: Option<u64>,
    /// The same for this run, or where the agent comes from that has started it by hand. If the run has a
    /// session of its own, that one goes on with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain: Option<Chain>,
    /// Something that it has started still goes on in the background of its session. Its agent doesn't
    /// wait for that, but when it ends, the run goes on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub leaves: bool,
    /// Other sessions where something goes on for it, because its agent has given some of its work to
    /// theirs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub helpers: Vec<SessionId>,
    /// In these sessions, whoever works for it had to stop because of the limit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub halted: Vec<SessionId>,
    /// They may go on, but maybe the host hasn't got to say so yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_lifted: bool,
    /// It had stopped at the limit when the automation was paused. So it takes more than a higher one to let
    /// it go on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_paused: bool,
    /// After its failure, the user has written something else in its session. So it can't go on any more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_taken_over: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<Ended>,
}

/// What a turn has cost that was for a run. Most of them are in its session. But it may have begun again in
/// a new one, or its agent has given some work to another one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cost {
    pub session: SessionId,
    pub turn: PromptId,
    /// The same three as for the whole [`Run`].
    pub cost: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub in_dollars: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_estimate: bool,
}

fn is_zero(nanos: &u64) -> bool {
    *nanos == 0
}

impl Cost {
    pub fn new(session: SessionId, turn: PromptId, cost: Price) -> Self {
        Self {
            session,
            turn,
            cost: cost.nanos,
            in_dollars: cost.in_dollars,
            is_estimate: cost.is_estimate,
        }
    }

    pub fn price(&self) -> Price {
        Price {
            in_dollars: self.in_dollars,
            is_estimate: self.is_estimate,
            ..Price::credits(self.cost)
        }
    }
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

/// An automation has reached its limit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reached {
    /// It's only for a day.
    pub until: Timestamp,
    /// For the user.
    pub message: Arc<str>,
    /// What whoever wants it to go on now can do about it.
    way_out: &'static str,
}

impl Reached {
    /// After it has cost so much today.
    fn new(plan: &Plan, cost: Price, now: Timestamp) -> Self {
        let (name, limit) = (&plan.name, limit(plan, cost));
        let message = format!("The automation \"{name}\" has reached its limit of {limit} a day.");
        Self {
            until: plan.end_of_day(now),
            message: message.into(),
            way_out: "Raise that first, or wait until tomorrow.",
        }
    }

    /// The same for one that shares the limit of this payer.
    fn shared(name: &str, payer: &Plan, cost: Price, now: Timestamp) -> Self {
        let (whose, limit) = (&payer.name, limit(payer, cost));
        let message = format!(
            "The automation \"{name}\" shares the limit of \"{whose}\" of {limit} a day, and that's used up."
        );
        Self {
            message: message.into(),
            way_out: "Give it one of its own, or wait until tomorrow.",
            ..Self::new(payer, cost, now)
        }
    }

    /// Why whoever wants it to go on now can't have that, and what to do about it.
    pub fn refusal(&self) -> String {
        format!("{} {}", self.message, self.way_out)
    }
}

fn limit(plan: &Plan, cost: Price) -> String {
    let credits = plan.limit.unwrap_or_default() / NANOS;
    show::cost(cost).as_limit(credits.try_into().unwrap_or(u32::MAX))
}

#[derive(Clone)]
pub enum Event {
    /// The host has just started with this state. This is what the sessions know about the costs of
    /// [some of its runs](Automation::to_catch_up). It's counted before anything goes on.
    Started(Vec<(Uuid, Cost)>),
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
        /// See [`Run::chain`].
        chain: Option<Chain>,
        /// The prompt of the run that the agent works for who wants this.
        work: Option<PromptId>,
    },
    /// What came of [`Action::Look`]: all that the command has printed, or why it didn't work.
    Looked {
        look: Uuid,
        printed: Result<String, String>,
    },
    /// The command didn't even get to look.
    NotLooked {
        look: Uuid,
        why: NotLooked,
    },
    /// Something about a run, from this session. `None` stands for its own.
    Heard {
        run: Uuid,
        from: Option<SessionId>,
        news: News,
    },
    /// Something else counts from now on for the session with this name.
    Moved {
        session: String,
        to: Whereabouts,
    },
    /// The user says it for all runs of this automation. `None` takes back what they've said before.
    AllowAll {
        id: String,
        said: Option<AllowAll>,
        by: Option<GrantId>,
    },
    /// That's what counts in this session now. The next run of whatever its agent has set up goes by it.
    SaidByAgent {
        session: String,
        said: Option<AllowAll>,
        /// See [`Automation::from_runs_of`].
        runs_of: Option<String>,
    },
    /// Nobody has this right any more.
    TakeBack(GrantId),
}

/// Where a session is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Whereabouts {
    /// The user wants it there, or has never wanted anything else.
    InList,
    /// They have put it there.
    InArchive,
    /// They had, and a reminder has brought it back.
    BroughtBack,
    /// They have deleted it.
    Nowhere(Lost),
}

impl Event {
    /// The right that somebody needs for it.
    pub fn by(&self) -> Option<GrantId> {
        match self {
            Self::Add(new) | Self::Change(new) => new.by,
            Self::Run { by, .. } | Self::AllowAll { by, .. } => *by,
            _ => None,
        }
    }
}

/// Both have the reason for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotLooked {
    /// Whoever wanted this look may not do that any more. That doesn't have to be about whoever has set
    /// up the automation.
    NoRight(String),
    /// The automation can't go on at all.
    Never(String),
}

#[derive(Clone)]
pub struct New {
    pub id: String,
    pub definition: AutomationDefinition,
    pub plan: Plan,
    pub by: Option<GrantId>,
    pub from: Option<String>,
    /// See [`Automation::from_runs_of`].
    pub from_runs_of: Option<String>,
    /// What counts there about "Allow all". Only for a new one.
    pub allow_all: Option<AllowAll>,
    /// If an agent wants this that works for a run, and nobody was asked about it: the prompt of that run.
    /// Without one, it's as if the user had said it.
    pub work: Option<PromptId>,
    pub chain: Option<Chain>,
    /// See [`Automation::sent_from`].
    pub sent_from: Option<SentFrom>,
    /// See [`Automation::source`]. Only for a new one.
    pub source: Option<String>,
    pub needs_trust: bool,
    /// What its command has printed just now. `None` if it didn't have to look.
    pub printed: Option<String>,
    /// Somebody has paused it, also if it had stopped by itself before that.
    pub pauses: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// With which right the agent is at work on it now. Whoever takes a run up after a failure answers for it.
    By(Option<GrantId>),
    /// The session has the prompt, and either the agent is at work on it, or this is what it waits for.
    Given(Option<Waits>),
    /// The session can't take it yet: what's in there waits for the model as well.
    Busy,
    /// Something is out of order, for example the disk is full, and that's no fault of the run. So
    /// somebody asks again in a while. The text is for the user, if that lasts too long.
    Trouble(String),
    /// What this turn has cost until now, all in all.
    Cost {
        turn: PromptId,
        cost: Price,
        /// Some of it has only come after the end of the turn. So it doesn't say anything about how the run is.
        is_late: bool,
    },
    /// Whether something still goes on there without the run. It comes right before the end, and once more
    /// if it isn't so any more. From another session than its own, this is all that counts, apart from the
    /// costs. See [`Run::leaves`] and [`Run::helpers`].
    Leaves(bool),
    /// See [`Run::is_taken_over`].
    TakenOver,
    Ended {
        how: End,
        said: String,
        is_quiet: bool,
    },
    /// It can't run, and it never has. This may come twice, because somebody asks again.
    Refused(String),
    /// Not even a session that says so is possible, see [`Run::missing`]. This is why.
    Unsaid(String),
    /// Whoever has wanted it may not do that any more. So its prompt is gone if it was still waiting, or its
    /// turn was stopped. It can't go on there.
    TakenBack,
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
    /// Ask its session how it's going, and all others where something goes on for it.
    Ask(String, Uuid),
    /// Go on after a failure.
    Resume(String, Uuid),
    /// The run has reached the limit, so its agent has to stop after its current step, and every other one
    /// that works for it.
    Halt(String, Uuid),
    /// It may cost more now, so that doesn't count any more. What the others were doing for it goes on.
    Lift(String, Uuid),
    /// The outage lasts too long, or others have used up its limit by now. Until then, the run was going to go
    /// on by itself, so nobody was told that it has failed.
    GiveUp(String, Uuid),
    /// The next run has begun. If the user has seen this session, they don't need it any more. Or it only says
    /// why its run couldn't begin, and that has done so somewhere else by now.
    TidyUp { session: String, is_outdated: bool },
    /// There was nothing to report in this session, and by now nobody can want to know that any more.
    Forget { session: String },
}

impl Machine {
    /// With everything that was saved.
    pub fn new(mut all: Vec<Automation>, gone: Gone) -> Self {
        for it in &mut all {
            match Plan::read(&it.definition) {
                Ok(plan) => it.plan = Some(plan),
                Err(problem) => it.stop(problem),
            }
            it.settle(it.settled);
            // An earlier version hasn't noted that.
            if it.problem.as_deref() == Some(DELETED) && it.has_session() {
                it.lost.get_or_insert_default();
            }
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
        self.share_limits(now);
        let at_limit = self.all.iter().filter(|it| it.is_at_limit(now));
        let at_limit: HashSet<String> = at_limit.map(|it| it.id.clone()).collect();
        match event {
            Event::Started(costs) => {
                for (run, cost) in costs {
                    let news = News::Cost {
                        turn: cost.turn,
                        cost: cost.price(),
                        is_late: false,
                    };
                    self.hear(now, run, Some(cost.session), news, &mut actions);
                }
                self.all.iter().for_each(|it| it.go_on(&mut actions));
            }
            Event::Tick => {
                let needed = self.needed();
                let is_done = |it: &mut Automation| it.is_done() && !needed.contains(&it.id);
                for it in self.all.extract_if(.., is_done) {
                    self.gone.keep_said(&it);
                    self.gone.add(it.id);
                }
                self.look_at_clock(now);
                for it in &mut self.all {
                    it.is_hidden = it.is_past();
                    it.tick(now, &mut actions);
                }
            }
            Event::Add(new) => self.add(now, *new, &mut actions)?,
            Event::Change(new) => self.change(now, *new, &mut actions)?,
            Event::Remove(id) => {
                let found = self.all.iter_mut().find(|it| it.id == id);
                found.into_iter().for_each(|it| it.remove(now));
                let is_needed = self.needed().contains(&id);
                let is_done = |it: &mut Automation| it.id == id && !is_needed && it.is_done();
                for it in self.all.extract_if(.., is_done) {
                    self.gone.keep_said(&it);
                }
                self.gone.add(id);
            }
            Event::Run {
                id,
                wish,
                by,
                chain,
                work,
            } => {
                let it = self.find_mut(&id)?;
                let cause = Cause::Hand(wish);
                it.run_by_hand(now, cause, (by, chain, work), &mut actions)?;
            }
            Event::Looked { look, printed } => {
                if let Some(it) = self.find_by_look(look) {
                    it.has_looked(now, printed, &mut actions);
                }
            }
            Event::NotLooked { look, why } => {
                if let Some(it) = self.find_by_look(look) {
                    it.has_not_looked(now, why, &mut actions);
                }
            }
            Event::Heard { run, from, news } => self.hear(now, run, from, news, &mut actions),
            Event::Moved { session, to } => {
                let all = self.all.iter_mut();
                let theirs = all.filter(|it| it.goes_on_in(&session));
                theirs.for_each(|it| it.follow_session(now, &to));
            }
            Event::AllowAll { id, said, .. } => {
                // Also about one that's over, as long as something of it still goes on.
                let is_it = |it: &&mut Automation| it.id == id && it.is_visible();
                let it = self.all.iter_mut().find(is_it).ok_or(NOT_THERE)?;
                if it.as_runs().kind == Kind::Over {
                    return Err("It goes on in a session of yours. Say it there.".into());
                }
                it.allow_all.say(said, now);
            }
            Event::SaidByAgent {
                session,
                said,
                runs_of,
            } => {
                let all = self.all.iter_mut();
                for it in all.filter(|it| it.from.as_ref() == Some(&session)) {
                    it.hear_agent(now, said);
                    it.from_runs_of = runs_of.clone();
                }
            }
            Event::TakeBack(grant) => {
                let all = self.all.iter_mut();
                all.for_each(|it| it.take_back(now, grant));
            }
        }
        self.share_limits(now);
        let has_reached = |it: &&mut Automation| it.is_at_limit(now) && !at_limit.contains(&it.id);
        for it in self.all.iter_mut().filter(has_reached) {
            it.halt_all(&mut actions);
        }
        // The agent of an old run may have set up something that goes on there.
        let is_needed = |session: &str| self.all.iter().any(|it| it.goes_on_in(session));
        actions.retain(|it| !matches!(it, Action::Forget { session } if is_needed(session)));
        Ok(actions)
    }

    fn hear(
        &mut self,
        now: Timestamp,
        run: Uuid,
        from: Option<SessionId>,
        news: News,
        actions: &mut Vec<Action>,
    ) {
        let found = self.all.iter_mut().find(|it| it.run(run).is_some());
        let Some(it) = found else { return };
        let is_estimate = matches!(&news, News::Cost { cost, .. } if cost.is_estimate);
        let cost = |it: &Automation| it.run(run).map_or(Price::credits(0), Run::price);
        let before = cost(it);
        it.hear(now, run, from, news, actions);
        let more = Price {
            is_estimate,
            ..cost(it).saturating_sub(before)
        };
        if let Some(payer) = it.payer.clone().filter(|_| more.nanos > 0) {
            self.charge(now, &payer, more);
        }
    }

    /// When the next [`Event::Tick`] has something to do, unless the clock jumps. It can be over.
    pub fn next(&self, now: Timestamp) -> Option<Timestamp> {
        let needed = self.needed();
        let next = |it: &Automation| {
            let look = it.look.as_ref().and_then(|look| look.again);
            let run = it.under_way().filter_map(|run| run.again).min();
            let due = it.due.filter(|_| it.definition.enabled);
            let is_done = it.is_done() && !needed.contains(&it.id);
            let past = (is_done || it.is_past() != it.is_hidden).then_some(now);
            [past, look, run, due].into_iter().flatten().min()
        };
        self.all.iter().filter_map(next).min()
    }

    fn find_mut(&mut self, id: &str) -> Result<&mut Automation, String> {
        let is_it = |it: &&mut Automation| it.id == id && !it.is_over && !it.is_removed;
        let found = self.all.iter_mut().find(is_it);
        found.ok_or_else(|| NOT_THERE.into())
    }

    fn find_by_look(&mut self, look: Uuid) -> Option<&mut Automation> {
        let is_it = |it: &&mut Automation| it.look.as_ref().is_some_and(|it| it.id == look);
        self.all.iter_mut().find(is_it)
    }

    /// What the user has said about all runs of this one, also if it isn't there any more.
    fn said_about(&self, id: &str) -> InRuns {
        let gone = || self.gone.said.iter().find(|(gone, _)| gone == id);
        let all = self.find(id).map(|it| it.allow_all);
        let all = all.or_else(|| gone().map(|(_, all)| *all));
        all.unwrap_or_default()
    }

    /// The sessions of agents where something else may count since this state, because it's about all runs of the
    /// automation that they work for.
    pub fn agents_to_ask(&self, before: &Self) -> BTreeSet<String> {
        let has_changed = |id: &String| self.said_about(id) != before.said_about(id);
        let all = self.all.iter();
        let others = all.filter(|it| it.from_runs_of.as_ref().is_some_and(has_changed));
        others.filter_map(|it| it.from.clone()).collect()
    }

    /// Who pays for what the agent of this run sets up.
    fn find_payer(&self, work: PromptId) -> Option<Payer> {
        self.all.iter().find_map(|it| {
            let run = it.runs.iter().find(|run| run.prompt == work)?;
            let own = || Payer {
                automation: it.id.clone(),
                run: run.id,
            };
            Some(it.payer.clone().unwrap_or_else(own))
        })
    }

    /// The IDs of those that have to stay as long as others need them: they pay for what comes of their runs, or an agent
    /// that has set something up works in one of these. What's allowed there goes by what the user says about them.
    fn needed(&self) -> HashSet<String> {
        let payers = self.all.iter().filter_map(|it| it.payer.as_ref());
        let payers = payers.map(|payer| payer.automation.clone());
        let of_agents = self.all.iter().filter_map(|it| it.from_runs_of.clone());
        payers.chain(of_agents).collect()
    }

    /// Whatever comes of an automation has the same limit, however many agents and automations are in
    /// between. Otherwise, each of them could set up the next one, and so get around it.
    pub fn share_limits(&mut self, now: Timestamp) {
        let rests = self.all.iter().map(|it| {
            let payer = self.find(&it.payer.as_ref()?.automation)?;
            let (left, _) = payer.left(now)?;
            let name = it.definition.title.trim();
            let (plan, cost) = (payer.plan.as_ref()?, payer.cost_today(now));
            Some((left, Reached::shared(name, plan, cost, now)))
        });
        let rests: Vec<_> = rests.collect();
        for (it, rest) in self.all.iter_mut().zip(rests) {
            it.rest = rest;
        }
    }

    /// Something that this run has set up has cost so much more.
    fn charge(&mut self, now: Timestamp, payer: &Payer, more: Price) {
        if let Some(it) = self.all.iter_mut().find(|it| it.id == payer.automation) {
            it.pay(now, more);
            let mut runs = it.runs.iter_mut();
            if let Some(run) = runs.find(|run| run.id == payer.run) {
                run.pay(more);
            }
        }
    }

    fn change(
        &mut self,
        now: Timestamp,
        new: New,
        actions: &mut Vec<Action>,
    ) -> Result<(), String> {
        let id = new.id.clone();
        let it = self.find_mut(&id)?;
        let before = it.plan.clone();
        it.change(now, new, actions)?;
        let is_higher = before.zip(it.plan.as_ref());
        if is_higher.is_none_or(|(before, now)| !now.has_higher_limit(&before)) {
            return Ok(());
        }
        // That's also for whatever shares it.
        self.share_limits(now);
        let shares = |it: &Automation| it.payer.as_ref().is_some_and(|it| it.automation == id);
        let all = self.all.iter_mut();
        for it in all.filter(|it| shares(it) && !it.is_at_limit(now)) {
            it.lift(actions);
            let stopped = it.stopped_at_limit();
            stopped.into_iter().for_each(|run| it.take_up(run, actions));
        }
        Ok(())
    }

    /// A client that has lost its connection asks once more, and by then the automation may have run
    /// already and be gone.
    fn add(&mut self, now: Timestamp, new: New, actions: &mut Vec<Action>) -> Result<(), String> {
        if self.gone.ids.contains(&new.id) {
            return Err("An automation with this ID was there already, and it's gone.".into());
        }
        if let Some(known) = self.find(&new.id) {
            let is_same = known.definition.message == new.definition.message;
            return match is_same {
                true => Ok(()),
                false => Err("There's already another automation with this ID.".into()),
            };
        }
        // Nobody sees those that only others still need.
        if self.all.iter().filter(|it| !it.is_done()).count() >= MOST {
            return Err(format!(
                "There are {MOST} automations already, and that's the limit. Remove some first."
            ));
        }
        let mut automation = Automation {
            payer: new.work.and_then(|work| self.find_payer(work)),
            rest: None,
            id: new.id,
            definition: new.definition,
            only_time: new.plan.only_time(now),
            plan: Some(new.plan),
            by: new.by,
            from: new.from,
            from_runs_of: new.from_runs_of,
            created: now,
            modified: now,
            settled: now,
            settled_before: None,
            due: None,
            admitted: 0,
            only_run: None,
            failures: 0,
            problem: None,
            gave_up: false,
            is_away: false,
            lost: None,
            left_out: None,
            known: Vec::new(),
            looked: None,
            look: None,
            runs: VecDeque::new(),
            costs: BTreeMap::new(),
            in_dollars: BTreeMap::new(),
            estimated: BTreeSet::new(),
            chain: new.chain,
            allow_all: InRuns::default(),
            sent_from: new.sent_from,
            source: new.source,
            needs_trust: new.needs_trust,
            is_over: false,
            is_hidden: false,
            is_removed: false,
        };
        automation.hear_agent(now, new.allow_all);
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
            for it in self.all.iter_mut().filter(|it| is_far_back(it)) {
                it.settled_before = Some(it.settled);
                it.settle(now);
            }
        }
    }
}

/// Why it has stopped if nobody has this right any more: its own, or only the one of its run.
fn not_any_more(is_own: bool) -> String {
    let device = match is_own {
        true => "had set it up",
        false => "it was running for",
    };
    format!("The device that {device} may not do that any more.")
}

impl Automation {
    pub fn run(&self, id: Uuid) -> Option<&Run> {
        self.runs.iter().find(|run| run.id == id)
    }

    /// The one that somebody has wanted with this ID.
    pub fn run_for(&self, wish: &str) -> Option<&Run> {
        let mut runs = self.runs.iter();
        runs.find(|run| matches!(&run.cause, Cause::Hand(it) if it == wish))
    }

    /// The runs that aren't over. There's more than one only if an old one goes on.
    pub fn under_way(&self) -> impl Iterator<Item = &Run> {
        self.runs.iter().filter(|run| run.ended.is_none())
    }

    /// The runs that may have gone on without this. So after a start of the host, their sessions know more.
    pub fn to_catch_up(&self) -> impl Iterator<Item = &Run> {
        let failed = self.last_failure().map(|run| run.id);
        let may_go_on = move |run: &&Run| {
            run.ended.is_none() || run.goes_on_without() || failed == Some(run.id)
        };
        self.runs.iter().filter(may_go_on)
    }

    /// The last run, if that has failed. Maybe somebody has taken it up again, and the last host didn't get to
    /// hear that.
    fn last_failure(&self) -> Option<&Run> {
        self.runs.front().filter(|run| run.has_failed())
    }

    fn is_under_way(&self) -> bool {
        self.under_way().next().is_some()
    }

    /// While a command looks for it, that's the one that somebody has wanted now.
    fn newest_mut(&mut self) -> Option<&mut Run> {
        self.runs.front_mut().filter(|run| run.ended.is_none())
    }

    /// Whether it goes on in a session of the user, and not in a new one for each run.
    fn has_session(&self) -> bool {
        let place = self.plan.as_ref().map(|plan| &plan.place);
        matches!(place, Some(Place::Session(_)))
    }

    fn goes_on_in(&self, session: &str) -> bool {
        let place = self.plan.as_ref().map(|plan| &plan.place);
        matches!(place, Some(Place::Session(name)) if name == session)
    }

    /// From now on, every time up to this one is over.
    fn settle(&mut self, at: Timestamp) {
        self.settled = at;
        let plan = self.plan.as_ref();
        self.due = match plan.is_some_and(Plan::is_single) {
            true => self.only_time.filter(|only| *only > at),
            false => plan.and_then(|plan| plan.next(at)),
        };
    }

    /// Whether something may start by itself.
    pub fn is_on(&self) -> bool {
        let is_looking = |look: &Look| matches!(look.cause, Cause::Time { .. });
        let mut runs = self.under_way();
        self.definition.enabled
            || self.look.as_ref().is_some_and(is_looking)
            || runs.any(|run| run.again.is_some())
    }

    /// Whether nothing of it is left to do.
    fn is_done(&self) -> bool {
        let is_left = self.is_under_way() || self.runs.iter().any(Run::goes_on_without);
        (self.is_over || self.is_removed) && !is_left
    }

    /// Whether nobody needs to see it at the moment, although it isn't [done](Self::is_done).
    fn is_past(&self) -> bool {
        self.is_over && !self.is_under_way()
    }

    /// Whether the user sees it.
    pub fn is_visible(&self) -> bool {
        !self.is_removed && !self.is_hidden
    }

    fn is_busy(&self) -> bool {
        self.look.is_some() || self.is_under_way()
    }

    pub fn cost_today(&self, now: Timestamp) -> Price {
        let today = self.plan.as_ref().map(|plan| plan.day(now));
        today.map_or(Price::credits(0), |today| self.cost_of(today..=today))
    }

    /// What it has cost on these days.
    pub fn cost_of(&self, days: impl RangeBounds<Date> + Clone) -> Price {
        let sum = |all: &BTreeMap<Date, u64>| all.range(days.clone()).map(|(_, it)| it).sum();
        Price {
            in_dollars: sum(&self.in_dollars),
            is_estimate: self.estimated.range(days.clone()).next().is_some(),
            ..Price::credits(sum(&self.costs))
        }
    }

    pub fn is_at_limit(&self, now: Timestamp) -> bool {
        self.reached_limit(now).is_some()
    }

    /// Whether that keeps it from running. A single time that only comes after this day has nothing to do with
    /// it.
    pub fn is_held_up(&self, now: Timestamp) -> bool {
        let limit = self.reached_limit(now);
        limit.is_some_and(|limit| self.only_time.is_none_or(|only| only < limit.until))
    }

    /// Why it may not cost anything more today, if that's so.
    pub fn reached_limit(&self, now: Timestamp) -> Option<Reached> {
        let (left, limit) = self.left(now)?;
        (left == 0).then_some(limit)
    }

    /// How much it may still use today, and what happens then. `None` if there's no limit.
    pub fn left(&self, now: Timestamp) -> Option<(u64, Reached)> {
        let own = self.plan.as_ref().and_then(|plan| {
            let cost = self.cost_today(now);
            let left = plan.limit?.saturating_sub(cost.nanos);
            Some((left, Reached::new(plan, cost, now)))
        });
        let rest = self.rest.clone().filter(|(_, limit)| now < limit.until);
        [own, rest]
            .into_iter()
            .flatten()
            .min_by_key(|(left, _)| *left)
    }

    /// From now on, nothing starts by itself any more. What's running goes on.
    fn stop(&mut self, problem: String) {
        self.definition.enabled = false;
        self.problem = Some(problem);
        self.gave_up = false;
        self.stop_looking();
    }

    /// What it has stopped for is over. Whatever was due in the meantime isn't made up for.
    fn start_again(&mut self, now: Timestamp) {
        self.definition.enabled = true;
        self.problem = None;
        self.gave_up = false;
        self.settle(now);
    }

    /// A run was good. If it had stopped before that, somebody has wanted this one, so now they have what a
    /// single one was for, and one that has only failed goes on.
    fn recover(&mut self, now: Timestamp) {
        let is_late = self.only_time.is_some_and(|only| only <= now);
        if self.definition.enabled {
            // It only comes earlier than its time, or its time has come while it was at work.
        } else if self.only_run.is_some() || is_late {
            self.problem = None;
            self.is_over = true;
        } else if self.gave_up && self.is_away {
            // The user has archived its session in the meantime.
            self.stop(ARCHIVED.into());
        } else if self.gave_up {
            self.start_again(now);
        }
    }

    /// Whoever archives a session is done with it. So what repeats there stops at once, and not only when it's
    /// due, because nobody would see why. What only comes once brings its session back.
    fn follow_session(&mut self, now: Timestamp, to: &Whereabouts) {
        let once = self.plan.as_ref().is_some_and(|plan| plan.once);
        let repeats = self.definition.enabled && !once;
        let was_away = self.is_in_archive() || self.is_brought_back();
        self.is_away = *to == Whereabouts::InArchive && !once;
        if let Whereabouts::Nowhere(now) = to {
            let lost = self.lost.get_or_insert_default();
            if now.folder.is_some() {
                lost.clone_from(now);
            }
        }
        match to {
            Whereabouts::InArchive if repeats || was_away => self.stop(ARCHIVED.into()),
            Whereabouts::InList if self.is_in_archive() => self.start_again(now),
            // Nobody has said that they want this again.
            Whereabouts::BroughtBack if self.is_in_archive() => self.stop(BROUGHT_BACK.into()),
            Whereabouts::Nowhere(_) if repeats || was_away => self.stop(DELETED.into()),
            _ => {}
        }
    }

    /// Whether it has stopped because its session is archived.
    fn is_in_archive(&self) -> bool {
        self.problem.as_deref() == Some(ARCHIVED)
    }

    /// Whether that's why, but a reminder has brought its session back since then.
    fn is_brought_back(&self) -> bool {
        self.problem.as_deref() == Some(BROUGHT_BACK)
    }

    /// The name of its session, if it has stopped because that's in the archive.
    pub fn archived_session(&self) -> Option<&str> {
        match &self.plan.as_ref()?.place {
            Place::Session(name) if self.is_in_archive() => Some(name),
            _ => None,
        }
    }

    /// An agent that works goes on, and its limit still counts. That's also so if its session may just
    /// be getting the prompt.
    fn remove(&mut self, now: Timestamp) {
        self.definition.enabled = false;
        self.is_removed = true;
        // Whatever it had stopped for, it's no reason to start again.
        (self.problem, self.gave_up) = (None, false);
        let look = self.look.take().map(|look| look.cause);
        if let Some(Cause::Hand(_)) = look
            && let Some(run) = self.newest_mut()
        {
            run.end(stopped(now));
        }
        for run in &mut self.runs {
            if run.ended.is_none() && run.started.is_none() && run.again.is_some() {
                run.end(stopped(now));
            }
        }
    }

    /// What somebody wants to see now goes on.
    fn stop_looking(&mut self) {
        let is_timed = |look: &mut Look| matches!(look.cause, Cause::Time { .. });
        self.look.take_if(is_timed);
    }

    /// What the user has said about "Allow all" in its runs, for the sessions of these. Without a session of their
    /// own, there's nothing to say: then theirs counts.
    pub fn as_runs(&self) -> Runs {
        let plan = self.plan.as_ref().filter(|_| self.is_visible());
        let kind = match plan.filter(|plan| matches!(plan.place, Place::New(_))) {
            None => Kind::Over,
            Some(plan) if plan.once => Kind::Single,
            Some(_) => Kind::Repeating,
        };
        Runs {
            allow_all: self.allow_all,
            kind,
        }
    }

    /// That's what counts where the agent works that has set it up.
    fn hear_agent(&mut self, now: Timestamp, said: Option<AllowAll>) {
        let said = said.map(|said| said.with(self.by));
        self.allow_all.hear_agent(said, now);
    }

    /// The session of the run that it was for, if that's only one and if it has begun there.
    pub fn only_session(&self) -> Option<&str> {
        let run = self.run(self.only_run?)?;
        run.has_session().then_some(&*run.session)
    }

    /// Whether something stops for good if nobody has this right any more.
    pub fn needs(&self, grant: GrantId) -> bool {
        let is_only = |run: &Run| {
            let is_under_way = run.ended.is_none();
            self.only_run == Some(run.id) && is_under_way && run.by == Some(grant)
        };
        self.by == Some(grant) && self.is_on() || self.runs.iter().any(is_only)
    }

    /// Nobody has this right any more. If an agent is at work, its session knows whether that's still with
    /// this one, and [says so](News::TakenBack) if it has to stop.
    fn take_back(&mut self, now: Timestamp, grant: GrantId) {
        self.allow_all.take_back(grant);
        let is_lost = self.needs(grant);
        let runs = self.runs.iter_mut();
        let waits = |run: &&mut Run| run.ended.is_none() && run.again.is_some();
        for run in runs.filter(|run| run.by == Some(grant)).filter(waits) {
            // After a failure, somebody else can still let it go on.
            run.end(stopped(now));
        }
        let is_own = self.by == Some(grant);
        // Otherwise, it would start again one day, and each of its runs would be over at once.
        let could_go_on = self.gave_up || self.is_in_archive() || self.is_brought_back();
        if is_lost || is_own && could_go_on {
            self.stop(not_any_more(is_own));
        }
    }

    /// After a start of the host, nobody knows how far the last one has come.
    fn go_on(&self, actions: &mut Vec<Action>) {
        let id = &self.id;
        if let Some(look) = &self.look
            && look.again.is_none()
        {
            actions.push(Action::Look(id.clone(), look.id));
        }
        let lifted = self.runs.iter().filter(|run| run.is_lifted);
        actions.extend(lifted.map(|run| Action::Lift(id.clone(), run.id)));
        self.ask(actions);
        if let Some(run) = self.last_failure() {
            // Maybe the last host didn't get to say this.
            actions.push(Action::GiveUp(id.clone(), run.id));
            actions.push(Action::Ask(id.clone(), run.id));
        }
    }

    /// Finds out how its runs are going. If a session doesn't have the prompt yet, it gets it, unless
    /// nobody wants that any more.
    pub fn ask(&self, actions: &mut Vec<Action>) {
        let is_looking = |run: &Run| match &self.look {
            Some(look) => look.cause == run.cause,
            None => false,
        };
        for run in &self.runs {
            let id = self.id.clone();
            let is_at_work = run.ended.is_none() && run.again.is_none() && !is_looking(run);
            if is_at_work && run.started.is_none() && !self.is_removed {
                actions.push(Action::Start(id, run.id));
            } else if is_at_work || run.goes_on_without() {
                actions.push(Action::Ask(id, run.id));
            }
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
        for run in &mut self.runs {
            if std::mem::take(&mut run.is_lifted) {
                run.halted.clear();
            }
            if run.ended.is_none() && run.again.take_if(|at| is_time(now, *at)).is_some() {
                actions.push(match run.started {
                    None => Action::Start(id.clone(), run.id),
                    Some(_) => Action::Resume(id.clone(), run.id),
                });
            }
        }
        if let Some(before) = self.settled_before.take_if(|before| now >= *before) {
            self.settle(before.max(self.settled));
        }
        let waits = self.definition.enabled && self.start_if_due(now, &plan, actions);
        if !waits && plan.end.is_some_and(|end| now >= end) {
            self.definition.enabled = false;
        }
    }

    /// Returns whether it still has to wait, although its only time has come.
    fn start_if_due(&mut self, now: Timestamp, plan: &Plan, actions: &mut Vec<Action>) -> bool {
        if self.due.is_none_or(|due| due > now) {
            return false;
        }
        let only = self
            .only_time
            .and_then(|at| Some((plan.times.first()?, at, 1)));
        let Some((times, at, count)) = only.or_else(|| plan.last(self.settled, now)) else {
            return false;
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
            return true;
        }
        self.settle(at);
        if let Some(why) = why {
            let before = self.left_out.as_ref().map_or(0, |it| it.count);
            self.left_out = Some(LeftOut {
                count: before.saturating_add(count),
                last: at,
                why,
            });
            self.definition.enabled = !plan.is_single();
            return false;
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
        false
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
        let run = self.add_run(now, cause, self.by, self.chain, printed, actions);
        if let Some(run) = run {
            actions.push(Action::Start(self.id.clone(), run));
        }
    }

    fn add_run(
        &mut self,
        now: Timestamp,
        cause: Cause,
        by: Option<GrantId>,
        chain: Option<Chain>,
        printed: Option<Result<Vec<String>, String>>,
        actions: &mut Vec<Action>,
    ) -> Option<Uuid> {
        let plan = self.plan.as_ref()?;
        let (session, is_own) = plan.place.session();
        // Its command doesn't work, so it only finds out why. Or the command couldn't even look.
        let is_repair = plan.look.is_some() && !matches!(printed, Some(Ok(_)));
        // Whether this is what the automation is for, and nothing that somebody wanted in between.
        let is_due = matches!(cause, Cause::Time { .. }) && !is_repair;
        let id = Uuid::now_v7();
        let run = Run {
            id,
            cause,
            by,
            created: now,
            started: None,
            session,
            is_own,
            was_in: None,
            prompt: PromptId::new(),
            printed,
            missing: None,
            cost: 0,
            in_dollars: 0,
            is_estimate: false,
            costs: Vec::new(),
            again: None,
            trouble_since: None,
            stuck_since: None,
            waits: None,
            tried_with: None,
            chain,
            leaves: false,
            helpers: Vec::new(),
            halted: Vec::new(),
            is_lifted: false,
            is_paused: false,
            is_taken_over: false,
            ended: None,
        };
        if is_due {
            self.admitted += 1;
            self.only_run = plan.once.then_some(id);
            if plan.once || plan.most_runs.is_some_and(|most| self.admitted >= most) {
                self.definition.enabled = false;
            }
        }
        self.left_out = None;
        if let Some(last) = self.runs.front_mut() {
            last.printed = None;
            if last.is_own {
                actions.push(Action::TidyUp {
                    session: last.session.clone(),
                    is_outdated: false,
                });
            }
        }
        self.runs.push_front(run);
        // Its session is still new for the user, however many had nothing to report since then, and clients say what
        // came of it.
        let news = self.runs.iter().find(|run| run.has_news());
        let news = news.map(|run| run.id);
        while self.runs.len() > MOST_RUNS {
            let may_go = |run: &Run| {
                let is_over = run.ended.is_some() && !run.goes_on_without();
                is_over && ![self.only_run, news].contains(&Some(run.id))
            };
            let oldest = self.runs.iter().rposition(may_go);
            let Some(old) = oldest.and_then(|at| self.runs.remove(at)) else {
                break;
            };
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
        cause: Cause,
        (by, chain, work): (Option<GrantId>, Option<Chain>, Option<PromptId>),
        actions: &mut Vec<Action>,
    ) -> Result<(), String> {
        if self.runs.iter().any(|run| run.cause == cause) {
            return Ok(());
        }
        if self.is_busy() {
            return Err("It's at work already.".into());
        }
        let Some(plan) = self.plan.clone() else {
            return Err(self.problem.clone().unwrap_or_default());
        };
        let was_at_limit = self.is_at_limit(now);
        if work.is_none() {
            self.pay_for_itself();
        }
        if let Some(limit) = self.reached_limit(now) {
            return Err(limit.refusal());
        }
        if was_at_limit {
            self.lift(actions);
        }
        let Some(run) = self.add_run(now, cause.clone(), by, chain, None, actions) else {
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
        if let Some(run) = self.newest_mut() {
            run.printed = Some(printed);
            actions.push(Action::Start(id, run.id));
        }
    }

    fn has_not_looked(&mut self, now: Timestamp, why: NotLooked, actions: &mut Vec<Action>) {
        let Some(look) = self.look.take() else { return };
        let once = self.plan.as_ref().is_some_and(|plan| plan.once);
        // Whoever puts away or deletes a session is done with what repeats there.
        let is_known = |problem: &str| !once && [ARCHIVED, DELETED].contains(&problem);
        let (problem, stops, is_news) = match why {
            // For the next time, it's the right of whoever has the automation that counts.
            NotLooked::NoRight(problem) => (problem, look.by == self.by, false),
            NotLooked::Never(problem) => {
                let is_news = !is_known(&problem);
                (problem, true, is_news)
            }
        };
        if problem == DELETED {
            self.lost.get_or_insert_default();
        }
        let run = match look.cause {
            Cause::Hand(_) => self.newest_mut().map(|run| run.id),
            due if is_news => self.add_run(now, due, self.by, self.chain, None, actions),
            Cause::Time { .. } => None,
        };
        if let Some(run) = run
            && !(is_news && self.say_why(run, &problem, actions))
        {
            self.end_run(run, never_ran(now, problem.clone()));
        }
        if stops && self.definition.enabled {
            self.stop(problem);
        }
    }

    /// This run can't begin, and its session says that, see [`Run::missing`]. If it's one of the user's and they
    /// have deleted it, or it can't even say this, the run gets one of its own. Returns whether there's still a
    /// way to say it.
    fn say_why(&mut self, id: Uuid, problem: &str, actions: &mut Vec<Action>) -> bool {
        let is_deleted = problem == DELETED;
        let runs = self.runs.iter_mut();
        let mut runs = runs.filter(|run| run.id == id && run.started.is_none());
        let Some(run) = runs.next().filter(|_| !self.is_removed) else {
            return false;
        };
        let has_said_it = run.missing.is_some();
        if has_said_it && run.is_own {
            return false;
        }
        run.missing = Some(match (is_deleted, has_said_it) {
            (true, _) => NOWHERE.into(),
            (false, false) => problem.to_owned(),
            (false, true) => {
                format!("The session where this should have gone on can't take it. {problem}")
            }
        });
        if has_said_it || is_deleted && !run.is_own {
            (run.session, run.is_own) = Place::New(None).session();
        }
        (run.again, run.waits, run.trouble_since) = (None, None, None);
        actions.push(Action::Start(self.id.clone(), id));
        true
    }

    fn hear(
        &mut self,
        now: Timestamp,
        id: Uuid,
        from: Option<SessionId>,
        news: News,
        actions: &mut Vec<Action>,
    ) {
        let automation = self.id.clone();
        let is_at_limit = self.is_at_limit(now);
        let Some(run) = self.runs.iter_mut().find(|run| run.id == id) else {
            return;
        };
        let home = run.home();
        let from = from.unwrap_or(home);
        match news {
            News::Cost {
                turn,
                cost,
                is_late,
            } => {
                let cost = Cost::new(from, turn, cost);
                let is_alive = from == home && !is_late;
                return self.count(now, id, cost, is_alive, actions);
            }
            News::Leaves(leaves) => {
                if from == home {
                    run.leaves = leaves;
                } else {
                    run.helpers.retain(|helper| *helper != from);
                    run.helpers.extend(leaves.then_some(from));
                }
                if leaves && is_at_limit {
                    // This host or that session hasn't heard that yet.
                    self.halt(id, actions);
                }
                return;
            }
            // How the run is, its own session says.
            News::Gone(_) | News::Refused(_) | News::TakenBack if from != home => {
                run.helpers.retain(|helper| *helper != from);
                return;
            }
            _ if from != home => return,
            News::By(by) => {
                run.by = by;
                return;
            }
            News::TakenOver => {
                run.is_taken_over = true;
                if run.ended.is_none() {
                    self.end_run(id, stopped(now));
                } else if self.only_run == Some(id) {
                    self.problem = None;
                    self.is_over = true;
                }
                return;
            }
            News::Gone(_) | News::Refused(_) => run.leaves = false,
            _ => {}
        }
        if run.ended.is_some() && !(news == News::Given(None) && self.reopen(id)) {
            return;
        }
        let Some(run) = self.runs.iter_mut().find(|run| run.id == id) else {
            return;
        };
        // The longer it lasts, the longer it takes.
        let pause = |since| (now.duration_since(since) / 2).clamp(SHORTEST_PAUSE, LONGEST_PAUSE);
        if matches!(news, News::Given(_) | News::Ended { .. }) {
            run.started.get_or_insert(now);
        }
        if !matches!(news, News::Trouble(_)) {
            run.stuck_since = None;
        }
        match news {
            // These were for all runs, also for those that are over.
            News::Cost { .. } | News::Leaves(_) | News::By(_) | News::TakenOver => {}
            News::Given(waits) => {
                run.waits = waits;
                run.again = None;
            }
            News::Busy if self.is_removed => run.end(stopped(now)),
            News::Busy => {
                run.waits = Some(Waits::Trouble);
                run.again = Some(now + pause(run.created));
            }
            News::Trouble(problem) => {
                run.waits = Some(Waits::Trouble);
                let since = *run.stuck_since.get_or_insert(now);
                if now.duration_since(since) >= PATIENCE {
                    self.lose_run(now, id, problem);
                }
            }
            News::Ended {
                how,
                said,
                is_quiet,
            } => {
                let why = how.why();
                if why == Some(Why::Outage) {
                    let since = *run.trouble_since.get_or_insert(now);
                    if now.duration_since(since) < PATIENCE {
                        run.waits = Some(Waits::Trouble);
                        // Its session may say this more than once.
                        run.again.get_or_insert(now + pause(since));
                        return;
                    }
                } else if why == Some(Why::Limit)
                    && !is_at_limit
                    && run.tried_with != Some(run.cost)
                {
                    // It has a higher one since then, and the last host may not have got to say so.
                    run.tried_with = Some(run.cost);
                    self.lift(actions);
                    actions.push(Action::Resume(automation, id));
                    return;
                }
                if why.is_some() && run.trouble_since.is_some() {
                    actions.push(Action::GiveUp(automation, id));
                }
                let ended = Ended {
                    at: now,
                    how,
                    said,
                    is_quiet,
                };
                self.end_run(id, ended);
            }
            // That was about an earlier start. By now, there's one that says so.
            News::Refused(_) if run.missing.is_some() && run.started.is_none() => {}
            News::Refused(problem) | News::Unsaid(problem) => {
                if !self.say_why(id, &problem, actions) {
                    self.lose_run(now, id, problem);
                }
            }
            News::TakenBack => {
                run.begin_anew();
                run.end(stopped(now));
                // Whoever has said something to its agent answers for this run, but not for the next one.
                let is_own = self.by.is_some() && run.by == self.by;
                if self.only_run == Some(id) {
                    self.problem.get_or_insert_with(|| not_any_more(is_own));
                } else if is_own && self.definition.enabled {
                    // The last host has died before it could save that.
                    self.stop(not_any_more(is_own));
                }
            }
            News::Gone(problem) => {
                let is_own = run.is_own;
                let session = run.session.clone();
                let is_its_place = self.goes_on_in(&session);
                let (was_on, failures) = (self.definition.enabled, self.failures);
                if is_its_place && problem == DELETED {
                    self.lost.get_or_insert_default();
                }
                let Some(run) = self.runs.iter_mut().find(|run| run.id == id) else {
                    return;
                };
                // Whoever deletes a session while the agent works there knows of that. But maybe they
                // don't know that a prompt was waiting there.
                let was_at_work = matches!(run.waits, None | Some(Waits::Command));
                if was_at_work && run.started.is_some() {
                    self.end_run(id, never_ran(now, problem.clone()));
                    self.is_over |= self.only_run == Some(id);
                } else {
                    // Nothing of it is left, so it can still begin anew.
                    run.started = None;
                    if let Some(plan) = &self.plan {
                        (run.session, run.is_own) = plan.place.session();
                    }
                    let is_missed = problem == DELETED && self.only_run == Some(id);
                    let is_said = match is_own || self.is_removed || !is_missed {
                        true => false,
                        false if is_its_place => self.say_why(id, &problem, actions),
                        false => {
                            // The user has chosen another place by now.
                            (run.again, run.waits) = (None, None);
                            actions.push(Action::Start(automation, id));
                            true
                        }
                    };
                    if !is_said {
                        self.lose_run(now, id, problem.clone());
                    }
                }
                if !is_own {
                    // Nothing is wrong with the automation.
                    self.failures = failures;
                }
                // Otherwise, the next run gets a new one. What's paused stays like that. And what comes only once
                // still does so at its time, wherever that is then.
                let once = self.plan.as_ref().is_some_and(|plan| plan.once);
                if is_its_place && was_on && !once {
                    self.stop(problem);
                }
            }
        }
    }

    /// Each turn says what it has cost all in all, so it doesn't matter if this comes twice. `is_alive` if the
    /// session of the run says it while it's at work.
    fn count(
        &mut self,
        now: Timestamp,
        id: Uuid,
        new: Cost,
        is_alive: bool,
        actions: &mut Vec<Action>,
    ) {
        let Some(run) = self.runs.iter_mut().find(|run| run.id == id) else {
            return;
        };
        let mut known = run.costs.iter_mut();
        let known = known.find(|it| (it.session, it.turn) == (new.session, new.turn));
        let before = known.as_ref().map_or(Price::credits(0), |it| it.price());
        let more = new.price().saturating_sub(before);
        match known {
            Some(known) => *known = Cost::new(new.session, new.turn, before + more),
            None => run.costs.push(new),
        }
        run.pay(more);
        if is_alive {
            run.stuck_since = None;
            if more.nanos > 0 {
                run.started.get_or_insert(now);
                // The model has answered.
                (run.waits, run.trouble_since, run.missing) = (None, None, None);
                if run.ended.is_some() {
                    // The last host didn't get to hear that it goes on.
                    self.reopen(id);
                }
            }
        }
        self.pay(now, more);
        let is_under_way = self.run(id).is_some_and(|run| run.ended.is_none());
        if self.is_at_limit(now) && (more.nanos > 0 || is_under_way) {
            self.halt(id, actions);
        }
    }

    /// The user has decided something about it. So it's theirs, and it doesn't share the limit of the automation
    /// any more whose agent has set it up.
    fn pay_for_itself(&mut self) {
        (self.payer, self.rest) = (None, None);
    }

    fn pay(&mut self, now: Timestamp, more: Price) {
        if more.nanos > 0
            && let Some(plan) = &self.plan
        {
            let day = plan.day(now);
            *self.costs.entry(day).or_default() += more.nanos;
            if more.in_dollars > 0 {
                *self.in_dollars.entry(day).or_default() += more.in_dollars;
            }
            if more.is_estimate {
                self.estimated.insert(day);
            }
            while self.costs.len() > MOST_DAYS {
                self.costs.pop_first();
            }
            self.estimated.retain(|day| self.costs.contains_key(day));
            self.in_dollars
                .retain(|day, _| self.costs.contains_key(day));
        }
    }

    fn halt(&mut self, id: Uuid, actions: &mut Vec<Action>) {
        let halt = Action::Halt(self.id.clone(), id);
        if let Some(run) = self.runs.iter_mut().find(|run| run.id == id)
            && !actions.contains(&halt)
        {
            let all = run.sessions().into_iter();
            let new = all.filter(|session| !run.halted.contains(session));
            let new: Vec<SessionId> = new.collect();
            run.halted.extend(new);
            run.is_lifted = false;
            actions.push(halt);
        }
    }

    /// It has reached its limit just now, and that's for all of its runs that can still go on.
    fn halt_all(&mut self, actions: &mut Vec<Action>) {
        let runs = self.runs.iter();
        let runs = runs.filter(|run| run.ended.is_none() || run.goes_on_without());
        for run in runs.map(|run| run.id).collect::<Vec<_>>() {
            self.halt(run, actions);
        }
    }

    /// It doesn't get on, and its session doesn't say so.
    fn lose_run(&mut self, now: Timestamp, id: Uuid, problem: String) {
        self.end_run(id, never_ran(now, problem.clone()));
        if self.only_run == Some(id) {
            self.is_over = false;
            self.problem = Some(problem);
        }
    }

    /// It goes on in its session. Returns whether that's possible.
    fn reopen(&mut self, id: Uuid) -> bool {
        let is_newest = self.runs.front().is_some_and(|run| run.id == id);
        let found = self.runs.iter_mut().find(|run| run.id == id);
        let Some(run) = found.filter(|run| run.may_go_on()) else {
            return false;
        };
        let ended = run.ended.take();
        (run.is_paused, run.missing) = (false, None);
        if is_newest && ended.is_some_and(|ended| run.is_failure(&ended)) {
            // It's still the same one, however often somebody takes it up.
            self.failures = self.failures.saturating_sub(1);
        }
        if self.only_run == Some(id) {
            self.problem = None;
            self.is_over = false;
        }
        // Otherwise, there would soon be a second one.
        self.stop_looking();
        true
    }

    fn end_run(&mut self, id: Uuid, ended: Ended) {
        let is_newest = self.runs.front().is_some_and(|run| run.id == id);
        let mut runs = self.runs.iter_mut();
        let Some(run) = runs.find(|run| run.id == id && run.ended.is_none()) else {
            return;
        };
        let has_started = run.started.is_some() && run.missing.is_none();
        let is_look_broken = matches!(run.printed, Some(Err(_))) && run.missing.is_none();
        let is_failure = run.is_failure(&ended);
        // If it can still go on or start, it isn't through with that yet.
        let is_through = has_started && !ended.is_at_limit();
        let printed = run.printed.take_if(|it| is_through && it.is_ok());
        let (now, how) = (ended.at, ended.how.clone());
        run.end(ended);

        let (why, problem) = match &how {
            End::Failed { why, message } => (Some(*why), message.clone()),
            End::Completed | End::Cancelled => {
                // What the user has stopped shouldn't come again either.
                if let Some(Ok(lines)) = printed {
                    self.known = lines;
                }
                (None, String::new())
            }
        };
        // What becomes of an old one that the user has taken up says nothing about the next.
        if is_newest {
            if is_failure {
                self.failures += 1;
            } else if how == End::Completed {
                self.failures = 0;
                self.recover(now);
            }
        }
        if self.only_run == Some(id) {
            // After a failure, it can still go on. So it stays until the user has decided about that.
            match has_started && why.is_none() {
                true => self.is_over = true,
                false => self.problem = Some(problem),
            }
        } else if is_newest && self.failures >= MOST_FAILURES && self.definition.enabled {
            let last = match is_look_broken {
                true => "Its command doesn't work.".into(),
                false => format!("The last time: {problem}"),
            };
            self.stop(format!(
                "It has failed {MOST_FAILURES} times in a row. {last}"
            ));
            self.gave_up = true;
        }
    }

    /// The error is for whoever wants this. Then nothing has changed.
    fn change(
        &mut self,
        now: Timestamp,
        new: New,
        actions: &mut Vec<Action>,
    ) -> Result<(), String> {
        let was_enabled = self.definition.enabled;
        let was_at_limit = self.is_at_limit(now);
        let plan = new.plan;
        let before = self.plan.replace(plan.clone());
        self.definition = new.definition;
        self.modified = now;
        self.by = new.by;
        self.chain = new.chain;
        self.sent_from = new.sent_from;
        self.needs_trust = new.needs_trust;
        let has_changed = |what: fn(&Plan, &Plan) -> bool| {
            let before = before.as_ref();
            before.is_none_or(|before| what(before, &plan))
        };
        let is_elsewhere = has_changed(|before, now| before.place != now.place);
        let looks_elsewhere = is_elsewhere || has_changed(|before, now| before.look != now.look);
        let has_new_times =
            has_changed(|before, now| before.times != now.times || before.once != now.once);
        let has_new_limit = has_changed(|before, now| before.limit != now.limit);
        let is_higher = has_changed(|before, now| now.has_higher_limit(before));
        if new.work.is_some() {
            if is_higher {
                return Err("Only the user can raise this limit.".into());
            }
            // Where it's still yesterday, nothing would be used up yet.
            if has_changed(|before, now| before.zone != now.zone) {
                let problem =
                    "Only the user can change its time zone, because its limit goes by that.";
                return Err(problem.into());
            }
        }
        if new.pauses {
            (self.problem, self.gave_up) = (None, false);
        }
        if is_elsewhere {
            self.lost = None;
        }
        for run in &mut self.runs {
            // What's still at work goes on.
            run.is_paused = match self.definition.enabled {
                true => false,
                false => run.is_paused || new.pauses && run.ended.is_some(),
            };
        }
        // Whoever only pauses it doesn't want it.
        if new.work.is_none() && (self.definition.enabled || has_new_limit) {
            self.pay_for_itself();
        }
        let limit = self.reached_limit(now);
        // If it has shared one that was used up, any limit of its own is a higher one.
        let is_higher = is_higher || was_at_limit && limit.is_none() && has_new_limit;

        // Somebody says "go on".
        let is_wanted = self.definition.enabled && !was_enabled;
        let mut goes_on = None;
        if let Some(only) = self.only_run {
            // That one has switched it off.
            let run = self.run(only).filter(|run| run.ended.is_none());
            let is_under_way = run.is_some();
            // It only finds out why nothing has come, and that can be worth another week.
            let is_in_vain = run.is_some_and(|run| run.printed == Some(Ok(Vec::new())));
            if has_new_times || looks_elsewhere && !plan.is_single() || is_wanted && is_in_vain {
                // It's for another one from now on.
                self.only_run = None;
                self.definition.enabled |= is_under_way;
            } else if self.is_under_way() {
                self.definition.enabled = false;
            } else if is_wanted || is_higher && self.run(only).is_some_and(Run::needs_only_credits)
            {
                self.definition.enabled = false;
                goes_on = Some(only);
            }
        } else if is_higher {
            // Whoever raises the limit wants the run to go on that has reached it.
            goes_on = self.stopped_at_limit();
        }

        let enabled = self.definition.enabled;
        let starts = enabled && !was_enabled;
        if has_new_times {
            self.only_time = plan.only_time(now);
        }
        if starts || has_new_times {
            self.settle(now);
        }
        if starts && self.due.is_none() && !plan.times.is_empty() {
            let now = now.to_zoned(plan.zone.clone());
            let was_due = self.only_time.map(|at| when::moment(at, &now));
            let was_due = was_due.map(|at| format!(": it was due {at}"));
            return Err(format!(
                "Its time is over{}. Give it another one, or run it now.",
                was_due.unwrap_or_default()
            ));
        }
        let is_new_limit =
            |before: &Plan, now: &Plan| before.most_runs.is_none() && now.most_runs.is_some();
        if starts || has_changed(is_new_limit) {
            self.admitted = 0;
        }
        if starts {
            self.failures = 0;
            self.problem = None;
            self.gave_up = false;
        }
        if !enabled {
            self.stop_looking();
        }
        if starts || is_elsewhere {
            // Whatever has failed because of that isn't news any more.
            self.runs
                .iter()
                .for_each(|run| run.put_away_reason(actions));
        }
        if is_elsewhere {
            self.is_away = false;
            for run in &mut self.runs {
                // Whatever hasn't begun does so there, if somebody wants it to go on.
                if run.started.is_none() && (run.ended.is_some() || run.again.is_some()) {
                    (run.session, run.is_own) = plan.place.session();
                    run.again = run.again.and(Some(now));
                }
            }
        }
        if looks_elsewhere {
            self.failures = 0;
            self.known.clear();
            self.looked = None;
            self.look_again(is_elsewhere, actions);
            // The session of a run knows it by now, and the new command prints something else.
            for run in &mut self.runs {
                if run.ended.is_none() && run.started.is_some() {
                    run.printed = None;
                }
            }
        }
        if let Some(limit) = limit {
            if goes_on.is_some() && is_wanted {
                return Err(limit.refusal());
            }
        } else {
            if is_higher || was_at_limit || goes_on.is_some() {
                self.lift(actions);
            }
            if let Some(run) = goes_on {
                self.take_up(run, actions);
            }
        }
        self.take_first_look(now, new.printed.as_deref(), actions);
        Ok(())
    }

    /// It may cost more now, so the limit from before doesn't count any more, wherever it had stopped somebody.
    fn lift(&mut self, actions: &mut Vec<Action>) {
        for run in &mut self.runs {
            if !run.halted.is_empty() && !std::mem::replace(&mut run.is_lifted, true) {
                actions.push(Action::Lift(self.id.clone(), run.id));
            }
        }
    }

    /// Whether the other agents that had to stop because of the limit go on by themselves with a higher one.
    /// If the user has stopped this run, paused it or taken it over, or there was another one since then, nobody
    /// needs them any more. And as long as it's stopped at the limit itself, they'd work for nobody.
    pub fn goes_on_with(&self, run: &Run) -> bool {
        let Some(ended) = &run.ended else {
            return true;
        };
        let is_last = self.runs.front().is_some_and(|last| last.id == run.id);
        let is_wanted = !self.is_removed && run.may_go_on() && !run.is_paused;
        is_wanted && !ended.is_at_limit() && (is_last || run.goes_on_without())
    }

    /// The last run, if the limit has stopped it and it can still go on.
    fn stopped_at_limit(&self) -> Option<Uuid> {
        let last = self.runs.front();
        let last = last.filter(|run| !self.is_removed && !run.is_paused)?;
        let is_at_limit = last.ended.as_ref().is_some_and(Ended::is_at_limit);
        (is_at_limit && last.may_go_on()).then_some(last.id)
    }

    /// Lets a run go on that has ended too early. If it had never begun, it does so now. Its session may
    /// have got the prompt after all, so it's still the same one.
    fn take_up(&mut self, id: Uuid, actions: &mut Vec<Action>) {
        let automation = self.id.clone();
        let Some(run) = self.runs.iter_mut().find(|run| run.id == id) else {
            return;
        };
        run.ended = None;
        // Whoever wants this answers for it.
        run.by = self.by;
        // Its session has only said why it can't begin. What it needs may be somewhere else by now.
        if run.missing.is_some()
            && let Some(plan) = &self.plan
        {
            run.put_away_reason(actions);
            let (session, is_own) = plan.place.session();
            match run.session == session {
                true => run.begin_anew(),
                // Others may still work for it, and they know it by this prompt.
                false => {
                    run.started = None;
                    run.was_in = run.is_own.then(|| run.session.clone());
                }
            }
            (run.session, run.is_own, run.missing) = (session, is_own, None);
        }
        actions.push(match run.started {
            Some(_) => {
                // Nobody is at work on it yet, and maybe its session isn't there any more.
                run.waits = Some(Waits::Trouble);
                Action::Resume(automation, id)
            }
            None => Action::Start(automation, id),
        });
        run.is_paused = false;
        if self.only_run == Some(id) {
            self.problem = None;
        }
        // Otherwise, there would soon be a second one.
        self.stop_looking();
    }

    /// Whatever the old command says doesn't matter any more.
    fn look_again(&mut self, is_elsewhere: bool, actions: &mut Vec<Action>) {
        let (Some(look), Some(plan)) = (self.look.take(), self.plan.clone()) else {
            return;
        };
        if let Cause::Time { .. } = look.cause {
            // It has looked just now.
            return;
        }
        let id = self.id.clone();
        if let Some(run) = self.newest_mut() {
            if is_elsewhere {
                (run.session, run.is_own) = plan.place.session();
            }
            if plan.look.is_none() {
                actions.push(Action::Start(id, run.id));
            }
        }
        if plan.look.is_some() {
            self.look_first(Uuid::now_v7(), look.cause, look.by, actions);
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
    /// What all of it has cost.
    pub fn price(&self) -> Price {
        Price {
            in_dollars: self.in_dollars,
            is_estimate: self.is_estimate,
            ..Price::credits(self.cost)
        }
    }

    fn pay(&mut self, more: Price) {
        let all = self.price() + more;
        (self.cost, self.in_dollars, self.is_estimate) =
            (all.nanos, all.in_dollars, all.is_estimate);
    }

    /// Its session has only said why it can't begin, and by now, the user has done something about that.
    fn put_away_reason(&self, actions: &mut Vec<Action>) {
        if self.is_own && self.missing.is_some() {
            actions.push(Action::TidyUp {
                session: self.session.clone(),
                is_outdated: true,
            });
        }
    }

    /// Its prompt can't come back. So if somebody wants it to go on after this, its agent gets a new one.
    fn begin_anew(&mut self) {
        (self.started, self.prompt, self.leaves) = (None, PromptId::new(), false);
    }

    fn end(&mut self, ended: Ended) {
        (self.again, self.waits) = (None, None);
        (self.trouble_since, self.stuck_since) = (None, None);
        self.ended = Some(ended);
    }

    /// Whether this end says that something is wrong with the automation. If its command doesn't work,
    /// even an agent that has found out why doesn't change that.
    fn is_failure(&self, ended: &Ended) -> bool {
        let is_look_broken = matches!(self.printed, Some(Err(_)));
        is_look_broken || ended.how.why() == Some(Why::Other)
    }

    /// Whether its session shows a failure that the user can do something about.
    pub fn has_failed(&self) -> bool {
        let ended = self.ended.as_ref();
        self.started.is_some() && ended.is_some_and(|ended| ended.how.why().is_some())
    }

    /// Whether it can go on in its session, although it's over. If the user has stopped it, that's
    /// something else then. A session that couldn't be saved for a day can also begin with it so late.
    pub fn may_go_on(&self) -> bool {
        let ended = self.ended.as_ref();
        !self.is_taken_over && ended.is_some_and(|ended| ended.how != End::Cancelled)
    }

    /// Whether a higher limit is all that it could still need.
    fn needs_only_credits(&self) -> bool {
        !self.is_paused && self.missing.is_none()
    }

    /// Whether the user wants to know what has come of it.
    fn has_news(&self) -> bool {
        let ended = self.ended.as_ref();
        ended.is_some_and(|ended| !ended.is_quiet && ended.how != End::Cancelled)
    }

    /// Whether something still goes on that it has started, also if its agent is through.
    fn goes_on_without(&self) -> bool {
        self.leaves || !self.helpers.is_empty()
    }

    /// Its own session.
    pub fn home(&self) -> SessionId {
        names::session_id(&self.session)
    }

    /// Before it has begun, there's no such session, or that one doesn't know of this run. If somebody else has to
    /// begin with it once more, what was done until then is still there.
    pub fn has_session(&self) -> bool {
        self.started.is_some() || self.costs.iter().any(|it| it.session == self.home())
    }

    /// Who may know how it's going. If it's over and would have to begin anew, its own session has never heard of it.
    /// And if somebody lets it begin at that moment, what that one says would look like the end of it.
    pub fn to_ask(&self) -> impl Iterator<Item = SessionId> {
        let is_known = self.ended.is_none() || self.started.is_some();
        let home = is_known.then(|| self.home());
        self.helpers.iter().copied().chain(home)
    }

    /// All sessions in which somebody works or has worked for it.
    pub fn sessions(&self) -> Vec<SessionId> {
        let others = self.costs.iter().map(|it| it.session);
        let mut all: Vec<SessionId> = others.chain(self.helpers.iter().copied()).collect();
        all.push(self.home());
        all.sort();
        all.dedup();
        all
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
    let why = Why::Other;
    Ended {
        how: End::Failed { why, message },
        ..stopped(at)
    }
}

fn stopped(at: Timestamp) -> Ended {
    Ended {
        at,
        how: End::Cancelled,
        said: String::new(),
        is_quiet: false,
    }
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
