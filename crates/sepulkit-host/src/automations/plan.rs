//! What the definition of an automation means here. Whatever this doesn't understand is refused, so
//! that nobody believes in something that never happens.

use std::path::PathBuf;

use ahp_types::state::{AutomationDefinition, AutomationMisfirePolicy, AutomationTrigger};
use ahp_types::state::{AutomationDisableCondition as Condition, ModelSelection};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use sepulkit_link::{
    automations::DefinitionExtra,
    files,
    when::{self, Cron},
};

use uuid::Uuid;

use crate::{models::PROVIDER, names::Channel};

/// In characters.
const LONGEST_NAME: usize = 200;

/// In bytes. It's saved with every change of any automation.
const LONGEST_PROMPT: usize = 100_000;

/// The same for all of a definition, with what other clients keep in it.
const LARGEST: usize = 200_000;

/// Words such as `every 45 minutes` need several.
const MOST_TRIGGERS: usize = 50;

/// So many times that were missed are counted. After that, nobody cares.
const MOST_COUNTED: u32 = 1000;

/// So much of one credit is what's counted.
pub const NANOS: u64 = 1_000_000_000;

/// An agent that waits for a build easily says "in 5 minutes" and means "from then on".
const ONE_LOOK: &str = "At a single time, the command could only look once. If it finds nothing then, \
                        the agent never starts. So say how often it should look, such as `every 2 \
                        minutes, until it has run once`.";

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub name: String,
    pub prompt: String,
    pub times: Vec<Times>,
    /// Which day it is goes by this one.
    pub zone: TimeZone,
    /// It stops after so many runs that have started by themselves.
    pub most_runs: Option<i64>,
    /// It stops after this.
    pub end: Option<Timestamp>,
    pub place: Place,
    pub model: Option<ModelSelection>,
    pub look: Option<String>,
    /// How much it may cost in a day, in billionths of a credit.
    pub limit: Option<u64>,
    /// It's gone once it has run.
    pub once: bool,
}

/// When it's due again and again.
#[derive(Clone, Debug, PartialEq)]
pub struct Times {
    /// What its client calls it.
    pub trigger: String,
    cron: Cron,
    zone: TimeZone,
    /// If it's late, it doesn't run at all.
    pub only_in_time: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// A new session in this folder for each run. Without one, each is a [chat](crate::chats), and all of them are in
    /// the folder of this automation.
    New(Option<PathBuf>),
    /// The session with this name.
    Session(String),
}

impl Place {
    /// The name of the session for a run, and whether it's only for that one.
    pub fn session(&self) -> (String, bool) {
        match self {
            Self::Session(name) => (name.clone(), false),
            Self::New(_) => (Uuid::now_v7().to_string(), true),
        }
    }
}

impl Plan {
    /// The error is for the user.
    pub fn read(definition: &AutomationDefinition) -> Result<Self, String> {
        let AutomationDefinition {
            title,
            message,
            session,
            triggers,
            disable_conditions,
            ..
        } = definition;
        let extra = DefinitionExtra::of(definition);
        let name = title.trim();
        if name.is_empty() || name.chars().count() > LONGEST_NAME {
            return Err(format!(
                "An automation needs a name with up to {LONGEST_NAME} characters."
            ));
        }
        let prompt = &message.text;
        if prompt.trim().is_empty() {
            return Err("An automation needs a prompt for the agent.".into());
        }
        if prompt.len() > LONGEST_PROMPT {
            let limit = LONGEST_PROMPT / 1000;
            return Err(format!("This prompt is too long. The limit is {limit} KB."));
        }
        let size = serde_json::to_vec(definition).map_or(0, |text| text.len());
        if size > LARGEST || triggers.len() > MOST_TRIGGERS {
            return Err("This automation is too large.".into());
        }
        let has_attachments = message.attachments.iter().any(|it| !it.is_empty());
        if has_attachments || message.agent.is_some() || message.model.is_some() {
            let problem =
                "The prompt of an automation is only text. Its model belongs to its session.";
            return Err(problem.into());
        }
        if session.provider.as_ref().is_some_and(|it| it != PROVIDER) {
            return Err(format!("The only provider here is \"{PROVIDER}\"."));
        }
        let has_more = session.agent.is_some()
            || session.config.iter().any(|it| !it.is_empty())
            || session.customizations.iter().any(|it| !it.is_empty());
        if has_more {
            return Err("Sepulkit can only choose the folder and the model of a session.".into());
        }

        let times: Result<Vec<Times>, String> = triggers.iter().map(Times::read).collect();
        let times = times?;
        let mut names: Vec<&str> = times.iter().map(|it| it.trigger.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        if names.len() < times.len() || names.contains(&"") {
            return Err("Each trigger needs an ID of its own.".into());
        }
        let zone = match (&extra.zone, times.first()) {
            (Some(zone), _) => when::zone(zone)?,
            (None, Some(first)) => first.zone.clone(),
            (None, None) => TimeZone::UTC,
        };

        let (mut most_runs, mut end) = (None, None);
        for condition in disable_conditions.iter().flatten() {
            let is_second = match condition {
                Condition::AfterRuns(it) if it.max < 1 => {
                    return Err("An automation has to run once at least.".into());
                }
                Condition::AfterRuns(it) => most_runs.replace(it.max).is_some(),
                Condition::AfterDate(it) => {
                    let date = it.date.parse::<Timestamp>();
                    let date = date.map_err(|_| format!("`{}` isn't a point in time.", it.date))?;
                    end.replace(date).is_some()
                }
            };
            if is_second {
                return Err("There can only be one condition of each kind.".into());
            }
        }

        let mut folders = session.working_directories.iter().flatten();
        let folder = folders.next();
        if folders.next().is_some() {
            return Err("A session works in one folder.".into());
        }
        let place = match (&extra.session, folder) {
            (Some(session), None) => match Channel::parse(session) {
                Some(Channel::Session(name)) => Place::Session(name.to_owned()),
                _ => return Err(format!("This isn't the URI of a session: {session}")),
            },
            (Some(_), Some(_)) => {
                let problem =
                    "A session that's there already has its folder. So choose one of both.";
                return Err(problem.into());
            }
            (None, Some(uri)) => {
                let path = files::path(uri).filter(|path| path.is_absolute());
                let no_folder = || format!("This isn't a folder on this computer: {uri}");
                Place::New(Some(path.ok_or_else(no_folder)?))
            }
            (None, None) => Place::New(None),
        };
        if session.model.is_some() && matches!(place, Place::Session(_)) {
            let problem = "A session that's there already has its model. So the automation can't \
                           have another one.";
            return Err(problem.into());
        }
        if extra.limit == Some(0) {
            return Err("With a limit of 0 credits, it would never run. Pause it instead.".into());
        }
        let look = extra.look.filter(|look| !look.trim().is_empty());
        let plan = Self {
            name: name.to_owned(),
            prompt: prompt.clone(),
            times,
            zone,
            most_runs,
            end,
            place,
            model: session.model.clone(),
            look,
            limit: extra.limit.map(|credits| u64::from(credits) * NANOS),
            once: extra.once,
        };
        match plan.look.is_some() && plan.is_single() {
            true => Err(ONE_LOOK.into()),
            false => Ok(plan),
        }
    }

    /// The last time that it was due after `since` and up to now, and how many there were.
    pub fn last(&self, since: Timestamp, now: Timestamp) -> Option<(&Times, Timestamp, u32)> {
        let now = self.end.map_or(now, |end| now.min(end));
        let last = |times: &Times| times.cron.last(since, now, &times.zone);
        let all = self.times.iter();
        let (times, at) = all
            .filter_map(|times| Some((times, last(times)?)))
            .max_by_key(|(_, at)| *at)?;
        let mut count = 0;
        let mut next = self.next(since);
        while let Some(at) = next.filter(|it| *it <= now && count < MOST_COUNTED) {
            count += 1;
            next = self.next(at);
        }
        Some((times, at, count))
    }

    pub fn next(&self, after: Timestamp) -> Option<Timestamp> {
        let times = self.times.iter();
        let next = times.filter_map(|it| it.cron.next(after, &it.zone)).min();
        next.filter(|next| self.end.is_none_or(|end| *next <= end))
    }

    /// When it's due from now on, if that's a [single](Self::is_single) time.
    pub fn only_time(&self, now: Timestamp) -> Option<Timestamp> {
        self.next(now).filter(|_| self.is_single())
    }

    pub fn has_higher_limit(&self, than: &Self) -> bool {
        match (than.limit, self.limit) {
            (Some(than), Some(limit)) => limit > than,
            (than, limit) => than.is_some() && limit.is_none(),
        }
    }

    /// Whether there's only a single time, such as `tomorrow at 18:00`.
    pub fn is_single(&self) -> bool {
        self.once && !self.times.is_empty() && self.times.iter().all(|it| it.cron.is_on_one_day())
    }

    /// Which day that is there.
    pub fn day(&self, at: Timestamp) -> Date {
        at.to_zoned(self.zone.clone()).date()
    }

    /// When the next day begins.
    pub fn end_of_day(&self, at: Timestamp) -> Timestamp {
        let tomorrow = self.day(at).tomorrow();
        let start = tomorrow.and_then(|day| day.to_zoned(self.zone.clone()));
        start.map_or(Timestamp::MAX, |start| start.timestamp())
    }
}

impl Times {
    fn read(trigger: &AutomationTrigger) -> Result<Self, String> {
        let trigger = match trigger {
            AutomationTrigger::Schedule(trigger) => trigger,
            AutomationTrigger::Event(_) => {
                let problem = "Sepulkit only has triggers with times. Whether something has happened \
                               can be found out by a command that looks first.";
                return Err(problem.into());
            }
        };
        let cron: Cron = trigger.schedule.expression.parse()?;
        let zone = when::zone(&trigger.schedule.time_zone)?;
        if cron.next(Timestamp::UNIX_EPOCH, &zone).is_none() {
            let expression = &trigger.schedule.expression;
            return Err(format!("`{expression}` never comes."));
        }
        Ok(Self {
            trigger: trigger.id.clone(),
            cron,
            zone,
            only_in_time: trigger.misfire_policy == Some(AutomationMisfirePolicy::Skip),
        })
    }
}
