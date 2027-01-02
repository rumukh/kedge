//! Automations: prompts that start by themselves.
//!
//! AHP has nearly everything for them: what an automation is, when it's due, what came of its runs, and
//! the actions that add and change one. What's here is the rest, in the same way as in
//! [`extension`](crate::extension):
//!
//! | Addition | Why AHP isn't enough |
//! |---|---|
//! | [`DefinitionExtra`] in definitions | A run can also wake a session that's there already. A command can look first, so that no model is asked if there's nothing to do. And there's a limit for what it may cost |
//! | [`EntryExtra`] in entries | Why it has stopped, which times were left out, and what it costs |
//! | [`RunExtra`] in runs | What came of it, in one line, and what it has cost |
//! | [`RunResult`] in sessions | The same, for as long as the session is there. What runs a single time is gone when it's over |
//! | [`CHANGE_AUTOMATION`] | Whoever adds or changes one gets to know what its command has printed. And agents have to say who they are |

use ahp_types::{
    actions::StateAction,
    common::{JsonObject, Uri},
    state::{
        AutomationAfterRunsCondition, AutomationDefinition, AutomationDefinitionPatch,
        AutomationDisableCondition, AutomationEntry, AutomationRunLifecycle, AutomationRunSummary,
        AutomationSchedule, AutomationScheduleTrigger, AutomationSessionTemplate,
        AutomationTrigger, Message, MessageKind, MessageOrigin,
    },
};
use jiff::{Timestamp, Zoned};
use serde::{Deserialize, Serialize};
use serde_json::Map;
use uuid::Uuid;

use crate::{
    extension::{Cost, SessionExtra, from_meta, to_meta},
    when::{self, Cron, When},
};

mod arguments;
pub use arguments::{Arguments, Details, Wish};

/// AHP's channel for the list of all automations.
pub const AUTOMATIONS: &str = "ahp-automations://";

/// What the URI of an automation starts with. The rest is a name that whoever adds it makes up.
pub const AUTOMATION: &str = "ahp-automation:/";

/// The same for a run. The host makes up the rest.
pub const RUN: &str = "ahp-automation-run:/";

/// How many credits an automation may use in a day if nobody has said anything else.
pub const LIMIT: u32 = 200;

/// If this is all that the agent has to say at the end of a run, nobody has to look at it.
pub const NOTHING: &str = "Nothing to report.";

/// Under [`META`](crate::extension::META) in the definition of an automation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionExtra {
    /// Each run is a prompt for this session. Without it, each gets a session of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Uri>,
    /// A command that looks first, in the folder of the session. The agent only starts if it prints a
    /// line that it didn't print the last time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<String>,
    /// So many credits may it use in a day. `null` means as many as it wants.
    #[serde(default = "usual_limit")]
    pub limit: Option<u32>,
    /// It's gone once it has run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub once: bool,
    /// The time zone of whoever has set it up. A day of the limit goes by this one, and the agent hears
    /// in it when a run was due. Without it, it's the one of the first schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
}

fn usual_limit() -> Option<u32> {
    Some(LIMIT)
}

impl Default for DefinitionExtra {
    fn default() -> Self {
        Self {
            session: None,
            look: None,
            limit: usual_limit(),
            once: false,
            zone: None,
        }
    }
}

impl DefinitionExtra {
    pub fn of(definition: &AutomationDefinition) -> Self {
        from_meta(definition.meta.as_ref()).unwrap_or_default()
    }

    /// What others have in there stays.
    pub fn put_into(&self, definition: &mut AutomationDefinition) {
        let own = to_meta(self).unwrap_or_default();
        let meta: &mut JsonObject = definition.meta.get_or_insert_default();
        meta.extend(own);
    }
}

/// Under [`META`](crate::extension::META) in the entry of an automation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryExtra {
    /// The session whose agent has set it up. Missing if it was the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_up_in: Option<Uri>,
    /// Why it has stopped by itself, in words for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// When its command has looked last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looked_at: Option<String>,
    /// The times that were left out since it has begun with its last run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_out: Option<LeftOut>,
    /// What it has cost today, and in the last 30 days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_of_day: Option<Cost>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_of_month: Option<Cost>,
    /// It has used up what it may use in a day, or it shares a limit that's used up. So it doesn't run any
    /// more today.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_at_limit: bool,
    /// The name of the automation whose agent has set it up by itself. That one pays for it, and they share
    /// its limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_by: Option<String>,
    /// When it's due, if that's a single time. AHP's `nextRunAt` doesn't say so while it's paused, and
    /// not after that either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_time: Option<String>,
    /// Whether nothing asks the user in its next run: what they've said about
    /// [`ALLOW_ALL`](crate::extension::ALLOW_ALL) in all of these, or else what counts in the session whose agent has
    /// set it up. Missing if that's nothing, so what counts for all sessions counts there. Also missing if it goes on
    /// in a session of theirs, because then it's in that one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allows_all: Option<bool>,
    /// The session of the run that it was for, if that's only one and if it has begun. What counts there is in that
    /// one, because there's no next one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_session: Option<Uri>,
    /// The session where it went on was deleted. So it can't run before somebody gives it another place, for
    /// example [new sessions](set_folder) in the folder of that one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost_session: Option<LostSession>,
    /// Without a model in its definition, its new sessions get the one that the user has last chosen from this
    /// [source](crate::extension::ModelSource). Missing if that's Copilot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// Why it has stopped then, if it repeats.
pub const DELETED: &str = "Its session was deleted.";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LostSession {
    /// It was a chat, so it had no folder but its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_chat: bool,
    /// Where its agent has worked. Missing if nobody knows it any more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<Uri>,
}

impl EntryExtra {
    pub fn of(entry: &AutomationEntry) -> Self {
        let mut extra: Self = from_meta(entry.meta.as_ref()).unwrap_or_default();
        // Before 0.7.1, a host has only said it in words.
        if extra.lost_session.is_none() && extra.problem.as_deref() == Some(DELETED) {
            extra.lost_session = Some(LostSession::default());
        }
        extra
    }

    /// Whether it has used up its own `limit`, and not only one that it shares.
    pub fn has_used_up(&self, limit: Option<u32>) -> bool {
        let used = self.cost_of_day.as_ref().map_or(0, |cost| cost.nanos);
        limit.is_some_and(|limit| used >= u64::from(limit) * 1_000_000_000)
    }
}

impl RunExtra {
    pub fn of(run: &AutomationRunSummary) -> Self {
        from_meta(run.meta.as_ref()).unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftOut {
    pub count: u32,
    /// When the last one was due.
    pub last: String,
    /// Why that one was left out.
    pub why: LeaveReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LeaveReason {
    /// The last run wasn't over yet.
    Running,
    /// It had reached its limit for the day.
    Limit,
    /// It was late, and it only runs in time.
    // Also stands for anything a newer version may add, so it has to come last.
    #[serde(other)]
    Late,
}

/// Under [`META`](crate::extension::META) in the summary and in the state of a run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunExtra {
    /// Its turn in the session.
    #[serde(default)]
    pub turn: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
    /// How the last answer of the agent starts. Empty as long as there's none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub said: String,
    /// The agent had [nothing](NOTHING) to report.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_quiet: bool,
    /// Why nobody is at work on it, although it isn't over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits: Option<Waits>,
}

/// What has come of a run, in one line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    pub how: RunEnd,
    /// How the last answer of the agent starts, or why it has failed. Otherwise, it's empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub said: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunEnd {
    Completed,
    /// Somebody has stopped it.
    Cancelled,
    /// It has used up what it may cost.
    AtLimit,
    // Also stands for anything a newer version may add, so it has to come last.
    #[serde(other)]
    Failed,
}

impl RunResult {
    /// The same from what an automation says about its run. `None` as long as that isn't over.
    pub fn of(run: &AutomationRunSummary) -> Option<Self> {
        use AutomationRunLifecycle::{Cancelled, Completed, Failed, Pending, Running};
        let (how, said) = match &run.lifecycle {
            Pending(_) | Running(_) => return None,
            Completed(_) => (RunEnd::Completed, RunExtra::of(run).said),
            Cancelled(_) => (RunEnd::Cancelled, String::new()),
            Failed(it) if it.error.error_type == "limit" => (RunEnd::AtLimit, String::new()),
            Failed(it) => (RunEnd::Failed, it.error.message.clone()),
        };
        Some(Self { how, said })
    }
}

/// What a run waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Waits {
    /// The agent of its session is still busy with something else. The run comes after that.
    Turn,
    /// Its agent has left something in the background, and goes on when that has ended.
    Command,
    /// Something is out of order, such as the connection to the model. It tries again by itself.
    // Also stands for anything a newer version may add, so it has to come last.
    #[serde(other)]
    Trouble,
}

impl Waits {
    /// The same for the user.
    pub fn words(self) -> &'static str {
        match self {
            Self::Turn => "It comes next in its session, after what the agent is doing there now.",
            Self::Command => {
                "Its agent waits for a command in the background, and goes on by itself when that has \
                 ended."
            }
            Self::Trouble => {
                "Something is out of order, such as the connection to the model. It tries again by \
                 itself."
            }
        }
    }
}

/// A request to [`AUTOMATIONS`] with [`ChangeAutomation`], answered with [`ChangedAutomation`] once
/// it's saved. If the automation has a new command, that one looks first, and if it doesn't work,
/// nothing has changed.
///
/// It can be repeated like [`DISPATCH`](crate::extension::DISPATCH).
pub const CHANGE_AUTOMATION: &str = "x-sepulkit/changeAutomation";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeAutomation {
    pub channel: Uri,
    /// One of AHP's `automation/createRequested`, `automation/updateRequested` and
    /// `automation/removed`.
    pub action: StateAction,
    /// The session of the agent that wants this. Missing if it's the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Uri>,
    /// If that agent works for an automation, see
    /// [`MessageExtra::work`](crate::extension::MessageExtra::work). What it sets up without a question counts for
    /// that one, too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<Uuid>,
    /// See [`GiveWork::call`](crate::extension::GiveWork::call).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<Uuid>,
}

/// What Sepulkit adds to AHP's `runAutomation`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunWish {
    /// The session of the agent that wants this. Missing if it's the user.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<Uri>,
    /// See [`ChangeAutomation::work`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work: Option<Uuid>,
    /// See [`ChangeAutomation::call`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call: Option<Uuid>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangedAutomation {
    /// Missing if it's gone now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation: Option<AutomationEntry>,
    /// What its command has printed just now. Missing if it didn't look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printed: Option<String>,
}

/// An automation that starts a new session in some folder. Everything else can be changed after this.
pub fn define(name: &str, prompt: &str) -> AutomationDefinition {
    let mut definition = AutomationDefinition {
        title: name.to_owned(),
        message: message(prompt),
        session: AutomationSessionTemplate::default(),
        enabled: true,
        triggers: Vec::new(),
        disable_conditions: None,
        meta: None,
    };
    DefinitionExtra::default().put_into(&mut definition);
    definition
}

/// The prompt of an automation.
pub fn message(prompt: &str) -> Message {
    Message {
        text: prompt.to_owned(),
        origin: MessageOrigin {
            kind: MessageKind::Automation,
            extra: Map::new(),
        },
        attachments: None,
        model: None,
        agent: None,
        meta: None,
        extra: Map::new(),
    }
}

/// From now on, each run gets a new session in this folder. Without one, each of them is a chat.
pub fn set_folder(definition: &mut AutomationDefinition, folder: Option<Uri>) {
    let extra = DefinitionExtra {
        session: None,
        ..DefinitionExtra::of(definition)
    };
    extra.put_into(definition);
    definition.session.working_directories = folder.map(|folder| vec![folder]);
}

/// Those that go on in this session, so they'd lose their place with it.
pub fn going_on_in<'a>(
    entries: &'a [AutomationEntry],
    session: &str,
    now: Timestamp,
) -> impl Iterator<Item = &'a AutomationEntry> {
    let is_there = move |it: &&AutomationEntry| {
        let place = DefinitionExtra::of(&it.definition).session;
        // It may be past its time, but its prompt still waits there for the agent.
        let is_left = !is_over(it, now) || matches!(standing(it), Standing::Works(_));
        place.as_deref() == Some(session) && is_left
    };
    entries.iter().filter(is_there)
}

/// From now on, it's due at these times. With `once`, only until it has run.
pub fn set_when(definition: &mut AutomationDefinition, when: &When, once: bool) {
    let triggers = when.expressions.iter().enumerate();
    let triggers = triggers.map(|(index, expression)| {
        AutomationTrigger::Schedule(AutomationScheduleTrigger {
            id: format!("time-{}", index + 1),
            schedule: AutomationSchedule {
                expression: expression.clone(),
                time_zone: when.zone.clone(),
                extra: Map::new(),
            },
            misfire_policy: None,
            extra: Map::new(),
        })
    });
    definition.triggers = triggers.collect();
    set_once(definition, once || when.once);
}

/// Whether it's gone once it has run. If another client has set an end of its own, that one stays.
pub fn set_once(definition: &mut AutomationDefinition, once: bool) {
    let mut conditions = definition.disable_conditions.take().unwrap_or_default();
    // There can only be one of this kind.
    conditions.retain(|it| match it {
        AutomationDisableCondition::AfterRuns(it) => !once && it.max > 1,
        _ => true,
    });
    if once {
        // Other clients understand this one.
        let only_once = AutomationAfterRunsCondition {
            max: 1,
            extra: Map::new(),
        };
        conditions.push(AutomationDisableCondition::AfterRuns(only_once));
    }
    definition.disable_conditions = Some(conditions).filter(|it| !it.is_empty());
    let extra = DefinitionExtra {
        once,
        ..DefinitionExtra::of(definition)
    };
    extra.put_into(definition);
}

/// What has to change so that the old one becomes the new one. Somebody else may have changed the rest
/// in the meantime.
pub fn difference(
    old: &AutomationDefinition,
    new: AutomationDefinition,
) -> AutomationDefinitionPatch {
    let conditions = new.disable_conditions.clone().unwrap_or_default();
    let has_other_conditions = new.disable_conditions != old.disable_conditions;
    AutomationDefinitionPatch {
        title: (new.title != old.title).then_some(new.title),
        message: (new.message != old.message).then_some(new.message),
        session: (new.session != old.session).then_some(new.session),
        enabled: (new.enabled != old.enabled).then_some(new.enabled),
        triggers: (new.triggers != old.triggers).then_some(new.triggers),
        disable_conditions: has_other_conditions.then_some(conditions),
        meta: (new.meta != old.meta).then_some(new.meta).flatten(),
    }
}

/// The shortest part of an ID that counts.
const SHORTEST_PART: usize = 4;

fn id(entry: &AutomationEntry) -> String {
    let id = entry.resource.strip_prefix(AUTOMATION);
    id.unwrap_or(&entry.resource).to_lowercase()
}

/// All that have exactly this title, or this ID.
pub fn called<'a>(
    entries: &'a [AutomationEntry],
    name: &str,
) -> impl Iterator<Item = &'a AutomationEntry> {
    let wanted = name.trim().to_lowercase();
    let title = |it: &AutomationEntry| it.definition.title.trim().to_lowercase();
    let is_it = move |it: &&AutomationEntry| id(it) == wanted || title(it) == wanted;
    entries.iter().filter(is_it)
}

/// The automation that somebody means: with its title, its ID, or a part of these that no other one has.
/// The error is for them.
pub fn find<'a>(entries: &'a [AutomationEntry], name: &str) -> Result<&'a AutomationEntry, String> {
    let wanted = name.trim().to_lowercase();
    let title = |it: &AutomationEntry| it.definition.title.trim().to_lowercase();
    let is_part = |it: &&AutomationEntry| {
        let is_id = wanted.len() >= SHORTEST_PART && id(it).contains(&wanted);
        is_id || !wanted.is_empty() && title(it).contains(&wanted)
    };
    let mut found: Vec<_> = called(entries, name).collect();
    if found.is_empty() {
        found = entries.iter().filter(is_part).collect();
    }
    match found[..] {
        [it] => Ok(it),
        [] => Err(format!("There's no automation \"{}\".", name.trim())),
        _ => {
            let names = found.iter().take(5);
            let names = names.map(|it| format!("\"{}\" ({})", it.definition.title, id(it)));
            let names = names.collect::<Vec<_>>().join(", ");
            Err(format!(
                "\"{}\" fits several automations: {names}.",
                name.trim()
            ))
        }
    }
}

/// How an automation is doing, in the order in which people want to know.
#[derive(Clone, Debug, PartialEq)]
pub enum Standing<'a> {
    /// It has stopped by itself, for this reason.
    Stopped(String),
    /// A run isn't over yet.
    Works(&'a AutomationRunSummary),
    /// It doesn't run any more today, because it has used up what it may use in a day. If it shares the limit
    /// of another one and still has something left of its own, this is the name of that one.
    AtLimit(Option<String>),
    /// It waits for its time.
    Waits,
    /// Somebody has paused it, or its last time is over.
    Paused,
}

pub fn standing(entry: &AutomationEntry) -> Standing<'_> {
    let extra = EntryExtra::of(entry);
    let is_running = |run: &&AutomationRunSummary| {
        use AutomationRunLifecycle::{Pending, Running};
        matches!(run.lifecycle, Pending(_) | Running(_))
    };
    if let Some(problem) = extra.problem {
        return Standing::Stopped(problem);
    }
    match entry.runs.iter().find(is_running) {
        Some(run) => Standing::Works(run),
        None if !entry.definition.enabled => Standing::Paused,
        None if extra.is_at_limit => {
            let limit = DefinitionExtra::of(&entry.definition).limit;
            let is_own = extra.has_used_up(limit);
            Standing::AtLimit(extra.paid_by.filter(|_| !is_own))
        }
        None => Standing::Waits,
    }
}

/// The automations in the order in which people want to see them.
pub fn in_order(entries: &[AutomationEntry]) -> Vec<&AutomationEntry> {
    let mut entries: Vec<_> = entries.iter().collect();
    entries.sort_by_cached_key(|entry| rank(entry));
    entries
}

/// The smaller, the sooner people want to see it: first those that have stopped, then those that come
/// next.
pub fn rank(entry: &AutomationEntry) -> (u8, Option<String>, String) {
    let place = match standing(entry) {
        Standing::Stopped(_) => 0,
        Standing::Works(_) => 1,
        Standing::AtLimit(_) | Standing::Waits => 2,
        Standing::Paused => 3,
    };
    let title = entry.definition.title.to_lowercase();
    (place, entry.next_run_at.clone(), title)
}

/// Whether it can run more than once by itself. The user has to know about these.
pub fn repeats(definition: &AutomationDefinition) -> bool {
    let is_single = |it: &AutomationDisableCondition| match it {
        AutomationDisableCondition::AfterRuns(it) => it.max <= 1,
        _ => false,
    };
    let mut conditions = definition.disable_conditions.iter().flatten();
    !definition.triggers.is_empty() && !conditions.any(is_single)
}

/// Where nothing asks the user in what an automation does, because they've allowed everything there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Allowed {
    /// In all runs with a session of their own, or in the only one.
    InRuns,
    /// The same, but the one that's at work has begun before that. So it still asks.
    FromNextRun,
    /// Only in the one that's at work, which has this session.
    InThisRun(Uri),
    /// In this session, where it goes on.
    InSession(Uri),
}

/// `said` is what the host says about this session, if it's in the list. What's only so because it counts for all sessions
/// isn't about this one.
pub fn allowed(
    entry: &AutomationEntry,
    said: impl Fn(&str) -> Option<SessionExtra>,
) -> Option<Allowed> {
    let is_on = |session: &Uri| said(session).is_some_and(|it| it.allows_all == Some(true));
    if let Some(session) = DefinitionExtra::of(&entry.definition).session {
        return is_on(&session).then_some(Allowed::InSession(session));
    }
    let extra = EntryExtra::of(entry);
    if let Some(session) = &extra.only_session {
        return is_on(session).then_some(Allowed::InRuns);
    }
    let is_on_next = extra.allows_all == Some(true);
    let is_at_work =
        |run: &&AutomationRunSummary| matches!(run.lifecycle, AutomationRunLifecycle::Running(_));
    let at_work = entry.runs.first().filter(is_at_work);
    let at_work = at_work.and_then(|run| run.primary_session.clone());
    let apart = at_work.filter(|session| said(session).is_some_and(|it| !it.for_all_runs));
    match apart {
        Some(session) if is_on_next && !is_on(&session) => Some(Allowed::FromNextRun),
        Some(session) if !is_on_next && is_on(&session) => Some(Allowed::InThisRun(session)),
        _ => is_on_next.then_some(Allowed::InRuns),
    }
}

/// Whether each run gets a session of its own. Then what the user says about
/// [`ALLOW_ALL`](crate::extension::ALLOW_ALL) is about its runs. Otherwise, it's about the session where it goes on.
pub fn has_new_sessions(definition: &AutomationDefinition) -> bool {
    DefinitionExtra::of(definition).session.is_none()
}

/// When it's due, if that's a single time. It can be over, for example because it was paused then.
pub fn only_time(entry: &AutomationEntry) -> Option<Timestamp> {
    let time = EntryExtra::of(entry).only_time;
    time?.parse().ok()
}

/// What it says about one that's paused and doesn't go on by itself because its only time is over.
pub const IS_OVER: &str = "Its time is over. Give it another one, or run it now.";

pub fn is_over(entry: &AutomationEntry, now: Timestamp) -> bool {
    only_time(entry).is_some_and(|only| only <= now)
}

/// When it's due, in words: `every weekday at 9:00`, `every 2 minutes, until it has run once` or
/// `tomorrow at 18:00`. `only` is its [only time](only_time). `now` is for whoever reads this. If
/// that's another time zone, it says which one it means.
pub fn describe_when(
    definition: &AutomationDefinition,
    only: Option<Timestamp>,
    now: &Zoned,
) -> String {
    if is_single(definition) {
        // It's saved in UTC, but nobody has said it like that.
        return only.map_or_else(|| "once".into(), |only| when::moment(only, now));
    }
    describe_times(definition, Some(when::name_of(now.time_zone())))
}

/// The same for somebody who may want to change it, so [`When::read`] understands it.
pub fn describe_to_change(
    definition: &AutomationDefinition,
    only: Option<Timestamp>,
    now: &Zoned,
) -> String {
    match is_single(definition) {
        true => only.map_or(String::new(), |only| when::date(only, now)),
        false if definition.triggers.is_empty() => String::new(),
        false => describe_when(definition, only, now),
    }
}

/// Whether it's for one moment, such as tomorrow at 18:00. `Every 2 minutes, until it has run once`
/// is something else.
pub fn is_single(definition: &AutomationDefinition) -> bool {
    let [only] = schedules(definition)[..] else {
        return false;
    };
    let cron = only.expression.parse::<Cron>();
    cron.is_ok_and(|cron| cron.is_on_one_day()) && !repeats(definition)
}

/// The same for whoever may be anywhere. It always says which time zone it means, if that matters.
pub fn describe_fully(definition: &AutomationDefinition) -> String {
    describe_times(definition, None)
}

fn schedules(definition: &AutomationDefinition) -> Vec<&AutomationSchedule> {
    let schedules = definition.triggers.iter().filter_map(|it| match it {
        AutomationTrigger::Schedule(it) => Some(&it.schedule),
        _ => None,
    });
    schedules.collect()
}

/// `here` is the time zone that nobody has to name.
fn describe_times(definition: &AutomationDefinition, here: Option<&str>) -> String {
    let (schedules, once) = (schedules(definition), !repeats(definition));
    let mut words: Vec<String> = Vec::new();
    let mut rest = &schedules[..];
    while let Some(first) = rest.first() {
        let is_same = |it: &&&AutomationSchedule| it.time_zone == first.time_zone;
        let (same, others) = rest.split_at(rest.iter().take_while(is_same).count());
        let expressions: Vec<&str> = same.iter().map(|it| it.expression.as_str()).collect();
        let is_here = here == Some(&first.time_zone);
        let zone = match is_here || !when::has_times(&expressions) {
            true => String::new(),
            false => format!(" ({})", first.time_zone),
        };
        words.push(format!("{}{zone}", when::words(&expressions)));
        rest = others;
    }
    match words.is_empty() {
        true => "only when somebody runs it".into(),
        false if once => format!("{}, {}", words.join(" and "), when::ONCE),
        false => words.join(" and "),
    }
}

/// Whether somebody who has said this has nothing to report. Agents don't always write it exactly like
/// this.
pub fn is_nothing(answer: &str) -> bool {
    let plain = |text: &str| {
        let letters = text.chars().filter(|it| it.is_alphanumeric());
        letters.flat_map(char::to_lowercase).collect::<String>()
    };
    plain(answer) == plain(NOTHING)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::extension::META;

    fn now() -> Zoned {
        "2026-12-29T18:53:36+01:00[Europe/Berlin]".parse().unwrap()
    }

    #[test]
    fn an_automation_says_when_it_is_due() {
        for (text, once, expected) in [
            ("every weekday at 9", false, "every weekday at 9:00"),
            (
                "every 2 minutes",
                true,
                "every 2 minutes, until it has run once",
            ),
            ("tomorrow at 18:00", false, "tomorrow at 18:00"),
            ("in 20 minutes", false, "today at 19:14"),
        ] {
            let when = When::read(text, &now()).unwrap();
            let mut definition = define("CI", "Look at it");
            set_when(&mut definition, &when, once);
            let next = when.next(now().timestamp());
            assert_eq!(describe_when(&definition, next, &now()), expected);
            assert_eq!(repeats(&definition), !once && !when.once, "{text}");
            let to_change = describe_to_change(&definition, next, &now());
            let again = When::read(&to_change, &now()).unwrap();
            assert_eq!(again.next(now().timestamp()), next, "{to_change}");
            assert_eq!(again.once, once || when.once, "{to_change}");
            // Whatever is in it travels as JSON.
            let sent = serde_json::to_string(&definition).unwrap();
            let received: AutomationDefinition = serde_json::from_str(&sent).unwrap();
            assert_eq!(received, definition);
        }
        let by_hand = define("CI", "Look at it");
        let expected = "only when somebody runs it";
        assert_eq!(describe_when(&by_hand, None, &now()), expected);
        assert!(!repeats(&by_hand));
    }

    /// Another client may have set an end that Sepulkit doesn't show. It isn't gone just because the user
    /// changes the time.
    #[test]
    fn an_end_from_somebody_else_stays() {
        let mut definition = define("CI", "Look at it");
        let date = json!({ "kind": "afterDate", "date": "2027-03-01T00:00:00Z" });
        let runs = |max: i64| json!({ "kind": "afterRuns", "max": max });
        let mut change = |before: serde_json::Value, once: bool| {
            definition.disable_conditions = serde_json::from_value(before).unwrap();
            let when = When::read("every hour", &now()).unwrap();
            set_when(&mut definition, &when, once);
            serde_json::to_value(&definition.disable_conditions).unwrap()
        };
        assert_eq!(
            change(json!([date, runs(5)]), false),
            json!([date, runs(5)])
        );
        assert_eq!(change(json!([date, runs(5)]), true), json!([date, runs(1)]));
        assert_eq!(change(json!([date, runs(1)]), false), json!([date]));
        assert_eq!(change(json!([runs(1)]), false), json!(null));
    }

    /// Somebody else may have paused it in the meantime, or its only run may have begun.
    #[test]
    fn a_change_only_has_what_is_different() {
        let old = define("CI", "Look at it");
        let mut new = old.clone();
        new.title = "Build".into();
        let changes = difference(&old, new.clone());
        let expected = AutomationDefinitionPatch {
            title: Some("Build".into()),
            ..AutomationDefinitionPatch::default()
        };
        assert_eq!(changes, expected);
        new.enabled = false;
        assert_eq!(difference(&old, new).enabled, Some(false));
    }

    #[test]
    fn whoever_is_elsewhere_sees_whose_time_it_is() {
        let mut definition = define("Issues", "Look at the new ones");
        let there: Zoned = "2026-12-29T09:00:00-08:00[America/Los_Angeles]"
            .parse()
            .unwrap();
        for (text, expected) in [
            (
                "every weekday at 9:00",
                "every weekday at 9:00 (Europe/Berlin)",
            ),
            // That's the same everywhere.
            ("every 10 minutes", "every 10 minutes"),
            // It's a single moment, so it's shown in the time of whoever looks.
            ("tomorrow at 18:00", "tomorrow at 9:00"),
        ] {
            let when = When::read(text, &now()).unwrap();
            set_when(&mut definition, &when, false);
            let next = when.next(now().timestamp());
            assert_eq!(describe_when(&definition, next, &there), expected);
        }
        // Another client can mix several.
        let mut definition = define("Issues", "Look at the new ones");
        let schedule = |expression: &str, zone: &str| {
            json!({
                "kind": "schedule",
                "id": expression,
                "schedule": { "expression": expression, "timeZone": zone },
            })
        };
        let triggers = json!([
            schedule("0 9 * * *", "Europe/Berlin"),
            schedule("0 17 * * *", "Europe/Berlin"),
            schedule("0 9 * * *", "Asia/Tokyo"),
        ]);
        definition.triggers = serde_json::from_value(triggers).unwrap();
        assert_eq!(
            describe_when(&definition, None, &now()),
            "every day at 9:00 and 17:00 and every day at 9:00 (Asia/Tokyo)"
        );
    }

    #[test]
    fn without_a_word_about_it_there_is_a_limit() {
        let read = |own: serde_json::Value| {
            let mut definition = define("CI", "Look at it");
            definition.meta = Some(Map::from_iter([
                (META.into(), own),
                ("other".into(), 1.into()),
            ]));
            definition
        };
        let limit = |own| DefinitionExtra::of(&read(own)).limit;
        assert_eq!(limit(json!({})), Some(LIMIT));
        assert_eq!(limit(json!({ "limit": 5 })), Some(5));
        assert_eq!(limit(json!({ "limit": null })), None);

        // What it says stays the same on its way, and so does what others have in there.
        let mut definition = read(json!({}));
        let without = DefinitionExtra {
            limit: None,
            ..DefinitionExtra::default()
        };
        without.put_into(&mut definition);
        assert_eq!(DefinitionExtra::of(&definition), without);
        assert_eq!(definition.meta.unwrap()["other"], 1);
    }

    #[test]
    fn nothing_can_be_said_in_several_ways() {
        for answer in [NOTHING, "nothing to report", "**Nothing to report.**\n"] {
            assert!(is_nothing(answer), "{answer}");
        }
        for answer in ["", "Nothing to report, except for the build."] {
            assert!(!is_nothing(answer), "{answer}");
        }
    }
}
