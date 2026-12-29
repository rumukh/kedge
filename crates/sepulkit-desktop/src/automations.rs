//! What the window says about automations: prompts that start by themselves.

use ahp_types::{
    common::Uri,
    state::{
        AutomationDefinition, AutomationEntry, AutomationRunLifecycle, AutomationRunOrigin,
        AutomationRunSummary,
    },
};
use jiff::{SignedDuration, Timestamp, Zoned};
use sepulkit_link::{
    automations::{
        DefinitionExtra, Details, EntryExtra, LeaveReason, LeftOut, RunExtra, Standing,
        describe_to_change, describe_when, is_single, message, standing,
    },
    extension::{Cost, from_meta, grouped},
    when::{self, When},
};
use sepulkit_transcript::safe;

use crate::{
    host::{self, Host},
    key::{self, HostId, SessionKey},
    sessions::State,
    words,
};

/// An automation belongs to a host, like a session.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub host: HostId,
    pub automation: Uri,
}

impl Key {
    pub fn new(host: &HostId, automation: &str) -> Self {
        Self {
            host: host.clone(),
            automation: automation.to_owned(),
        }
    }

    /// Its name without the rest of the URI.
    pub fn id(&self) -> &str {
        key::id(&self.automation)
    }
}

/// How many there are, and how many of them have stopped by themselves.
pub fn count<'a>(hosts: impl Iterator<Item = &'a Host>) -> (usize, usize) {
    let all = hosts.flat_map(|host| &host.automations);
    let all = all.flat_map(|automations| &automations.entries);
    let has_stopped = all.map(|entry| matches!(standing(entry), Standing::Stopped(_)));
    has_stopped.fold((0, 0), |(all, stopped), it| {
        (all + 1, stopped + usize::from(it))
    })
}

/// How the agent's answer starts in this session, if the end of a run is the last thing that has
/// happened there. So a notification can say more than that an agent is done.
pub fn last_words(host: &Host, session: &str) -> Option<String> {
    let changed = host.sessions.get(session)?.changed;
    let all = host.automations.iter().flat_map(|it| &it.entries);
    // The newest one comes first.
    let mut runs = all.flat_map(|entry| &entry.runs);
    let run = runs.find(|run| run.primary_session.as_deref() == Some(session))?;
    let AutomationRunLifecycle::Completed(completed) = &run.lifecycle else {
        return None;
    };
    // Both are from the same clock.
    let passed = changed.duration_since(time(Some(&completed.completed_at))?);
    let extra: RunExtra = from_meta(run.meta.as_ref())?;
    let is_last = passed.abs() < SignedDuration::from_secs(5);
    (is_last && !extra.said.is_empty()).then(|| safe::line(&extra.said))
}

/// Everything that the page says about one.
#[derive(Clone, Debug, PartialEq)]
pub struct About {
    pub name: String,
    pub when: String,
    pub state: State,
    /// What the user should know at a glance.
    pub note: Option<&'static str>,
    /// What it's doing, or why it does nothing. The state is the one that it's about.
    pub now: Option<(State, String)>,
    pub place: Place,
    /// The command that looks first.
    pub look: Option<String>,
    pub looked: Option<String>,
    pub last: Option<Last>,
    pub left_out: Option<String>,
    pub costs: String,
    pub is_on: bool,
    /// Where its agent is at work.
    pub at_work: Option<SessionKey>,
}

/// Where its runs go, as a sentence.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    pub start: String,
    /// If it's always the same session, this one and its title come next.
    pub session: Option<(SessionKey, String)>,
    /// What comes after a comma, if there's more to say.
    pub end: Option<&'static str>,
}

/// What has come of the last run.
#[derive(Clone, Debug, PartialEq)]
pub struct Last {
    pub text: String,
    /// Where the user can read more about it.
    pub session: Option<SessionKey>,
}

fn time(text: Option<&str>) -> Option<Timestamp> {
    text?.parse().ok()
}

fn created(run: &AutomationRunSummary) -> Option<Timestamp> {
    time(Some(match &run.lifecycle {
        AutomationRunLifecycle::Pending(it) => &it.created_at,
        AutomationRunLifecycle::Running(it) => &it.created_at,
        AutomationRunLifecycle::Completed(it) => &it.created_at,
        AutomationRunLifecycle::Failed(it) => &it.created_at,
        AutomationRunLifecycle::Cancelled(it) => &it.created_at,
    }))
}

/// `9:04`, or `Monday at 7:04` if that wasn't today.
fn since(at: Option<Timestamp>, now: &Zoned) -> String {
    let Some(at) = at else { return String::new() };
    let there = at.to_zoned(now.time_zone().clone());
    match there.date() == now.date() {
        true => there.strftime("%-H:%M").to_string(),
        false => when::moment(at, now),
    }
}

/// The first letter of a sentence is a large one.
fn at_the_start(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters).collect()
}

impl About {
    /// `now` is in the time zone of whoever reads this.
    pub fn new(entry: &AutomationEntry, host: &Host, now: &Zoned) -> Self {
        let definition = &entry.definition;
        let (about, extra) = (DefinitionExtra::of(definition), EntryExtra::of(entry));
        let next = time(entry.next_run_at.as_deref());
        let is_over = |run: &&AutomationRunSummary| {
            use AutomationRunLifecycle::{Pending, Running};
            !matches!(run.lifecycle, Pending(_) | Running(_))
        };
        let last = entry.runs.iter().find(is_over);
        let session = |run: &AutomationRunSummary| {
            let session = run.primary_session.as_ref()?;
            host.sessions.get(session)
        };
        // In a session that's always the same, it could be about something else.
        let news = last.filter(|_| about.session.is_none()).and_then(session);
        let news = news.map_or(State::Quiet, |session| match session.state {
            State::New => State::New,
            State::Failed if !session.is_read => State::Failed,
            _ => State::Quiet,
        });

        let mut at_work = None;
        let (state, note, doing) = match standing(entry) {
            Standing::Stopped(problem) => {
                let problem = words::sentence(&safe::line(&problem));
                let problem = Some((State::Failed, problem));
                (State::Failed, Some("stopped"), problem)
            }
            Standing::Works(run) => {
                let session = session(run);
                at_work = session.map(|session| session.key.clone());
                let text = match session.map(|session| session.state) {
                    Some(State::Asks) => {
                        let since = since(session.map(|session| session.changed), now);
                        let text = format!(
                            "It has been waiting for your answer since {since}, and doesn't start \
                             again before that."
                        );
                        Some((State::Asks, text))
                    }
                    Some(State::Failed) => {
                        let text =
                            "It can't reach the model at the moment. It tries again by itself.";
                        Some((State::Asks, text.into()))
                    }
                    Some(_) => {
                        let since = since(created(run), now);
                        let text = format!("It has been at work since {since}.");
                        Some((State::Works, text))
                    }
                    None => Some((State::Works, "It's about to start.".into())),
                };
                let is_asking = session.is_some_and(|session| session.state == State::Asks);
                match is_asking {
                    true => (State::Asks, Some("needs you"), text),
                    false => (State::Works, None, text),
                }
            }
            Standing::AtLimit => {
                let text =
                    "It has used up what it may use in a day. With a higher limit, it goes on.";
                (news, None, Some((State::Asks, text.into())))
            }
            Standing::Waits => (news, None, None),
            Standing::Paused => (news, Some("paused"), None),
        };

        let looked = time(extra.looked_at.as_deref()).filter(|_| about.look.is_some());
        let has_found = |at: Timestamp| {
            let mut runs = entry.runs.iter().filter_map(created);
            runs.any(|created| created >= at)
        };
        let looked = looked.filter(|at| !has_found(*at));
        let model = definition.session.model.as_ref();
        let model = model.map(|model| host::describe(model, host));
        let costs = costs(&extra, about.limit);
        let next = next.filter(|_| state != State::Asks && !is_single(definition));
        Self {
            name: safe::title(&definition.title),
            when: describe_when(definition, time(entry.next_run_at.as_deref()), now),
            state,
            note,
            place: Place::new(
                definition,
                &about,
                host,
                next.map(|it| when::moment(it, now)),
            ),
            looked: looked.map(|at| format!("Looked {}: nothing new.", when::moment(at, now))),
            look: about.look.map(|look| safe::command(&look).into_owned()),
            last: last.and_then(|run| {
                let problem = doing.as_ref().map(|(_, text)| text.as_str());
                Last::new(run, problem.unwrap_or_default(), host, now)
            }),
            now: doing,
            left_out: extra.left_out.as_ref().map(describe_left_out),
            costs: model
                .into_iter()
                .chain([costs])
                .collect::<Vec<_>>()
                .join(" · "),
            is_on: definition.enabled,
            at_work,
        }
    }
}

impl Place {
    fn new(
        definition: &AutomationDefinition,
        about: &DefinitionExtra,
        host: &Host,
        next: Option<String>,
    ) -> Self {
        let start = next.map_or("In ".into(), |next| format!("Next: {next}, in "));
        let has_look = about.look.is_some();
        let end = has_look.then_some("but only if this prints something new:");
        let Some(session) = &about.session else {
            let folders = definition.session.working_directories.iter().flatten();
            let folder = folders.filter_map(|uri| host.paths.folder(uri)).next();
            let folder = folder.as_ref().map(|folder| safe::line(folder.name()));
            let folder = folder.unwrap_or_else(|| "your home folder".into());
            return Self {
                start: format!("{start}a new session in {folder}"),
                session: None,
                end,
            };
        };
        match host.sessions.get(session) {
            Some(entry) => Self {
                start: format!("{start}the session "),
                session: Some((entry.key.clone(), safe::line(&entry.title))),
                end,
            },
            None => Self {
                start: format!("{start}a session that isn't there any more"),
                session: None,
                end,
            },
        }
    }
}

impl Last {
    /// `known` is what the page says already about why it has stopped.
    fn new(run: &AutomationRunSummary, known: &str, host: &Host, now: &Zoned) -> Option<Self> {
        let extra: RunExtra = from_meta(run.meta.as_ref()).unwrap_or_default();
        let at = created(run)?;
        let what = match &run.lifecycle {
            AutomationRunLifecycle::Completed(_) if extra.is_quiet => "nothing to report".into(),
            AutomationRunLifecycle::Completed(_) if extra.said.is_empty() => "done".into(),
            AutomationRunLifecycle::Completed(_) => format!("“{}”", safe::line(&extra.said)),
            AutomationRunLifecycle::Cancelled(_) => "it was stopped".into(),
            AutomationRunLifecycle::Failed(it) => {
                let problem = words::sentence(&safe::line(&it.error.message));
                match &*it.error.error_type {
                    "limit" => "it has stopped at its limit".into(),
                    _ if known.contains(&problem) => "it has failed".into(),
                    _ => format!("it has failed. {problem}"),
                }
            }
            _ => return None,
        };
        let due = match &run.origin {
            AutomationRunOrigin::Trigger(it) if it.catch_up == Some(true) => {
                time(it.scheduled_for.as_deref())
            }
            _ => None,
        };
        let late = due.map(|due| {
            let zone = now.time_zone();
            let (due_there, at) = (due.to_zoned(zone.clone()), at.to_zoned(zone.clone()));
            let due = match due_there.date() == at.date() {
                true => due_there.strftime("at %-H:%M").to_string(),
                false => when::moment(due, now),
            };
            format!(", because Sepulkit wasn't running {due}")
        });
        let session = run.primary_session.as_ref();
        let session = session.and_then(|session| host.sessions.get(session));
        Some(Self {
            text: format!(
                "{}{}: {what}",
                at_the_start(&when::moment(at, now)),
                late.unwrap_or_default()
            ),
            session: session.map(|session| session.key.clone()),
        })
    }
}

fn describe_left_out(left_out: &LeftOut) -> String {
    let times = match left_out.count {
        1 => "once more".into(),
        count => format!("{count} more times"),
    };
    let why = match left_out.why {
        LeaveReason::Running => "while it was still at work",
        LeaveReason::Limit => "after it had reached its limit",
        LeaveReason::Late => "while Sepulkit wasn't running",
    };
    format!("It was due {times} {why}. That was left out.")
}

/// What it has cost, and what it may cost. The user should always see both.
fn costs(extra: &EntryExtra, limit: Option<u32>) -> String {
    /// Without the unit.
    fn number(cost: &Cost) -> String {
        let words = cost.words();
        words
            .rsplit_once(' ')
            .map_or(words.clone(), |(it, _)| it.to_owned())
    }
    let limit = limit.map(|limit| grouped(limit as usize));
    let of_all = match &limit {
        Some(limit) => format!("at most {limit} a day"),
        None => "without a limit".into(),
    };
    match (&extra.cost_of_day, &extra.cost_of_month) {
        (None, None) => format!("No credits so far, {of_all}"),
        (None, Some(month)) => format!("{} in 30 days, {of_all}", month.words()),
        (Some(day), month) => {
            let today = match limit {
                Some(limit) => format!("{} of {limit} credits today", number(day)),
                None => format!("{} today, {of_all}", day.words()),
            };
            match month.as_ref().filter(|month| *month != day) {
                Some(month) => format!("{today} · {} in 30 days", number(month)),
                None => today,
            }
        }
    }
}

/// What the user can change about one here, the way it's in the fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Texts {
    pub name: String,
    pub prompt: String,
    /// Empty if it only runs when somebody wants that.
    pub when: String,
    /// The command that looks first, if there's one.
    pub look: String,
    /// In credits for each day. Empty if there's none.
    pub limit: String,
}

impl Texts {
    pub fn of(entry: &AutomationEntry, now: &Zoned) -> Self {
        let definition = &entry.definition;
        let extra = DefinitionExtra::of(definition);
        let next = time(entry.next_run_at.as_deref());
        Self {
            name: definition.title.clone(),
            prompt: definition.message.text.clone(),
            when: describe_to_change(definition, next, now),
            look: extra.look.unwrap_or_default(),
            limit: extra.limit.map_or(String::new(), |limit| limit.to_string()),
        }
    }

    /// Changes everything that isn't as it was `before`. Whatever the user hasn't touched stays as it is
    /// now, because somebody else may have changed it in the meantime. The error is for the user.
    pub fn apply(
        &self,
        before: &Self,
        definition: &mut AutomationDefinition,
        now: &Zoned,
    ) -> Result<(), String> {
        let changed = |text: &String, before: &String| {
            let text = text.trim();
            (text != before.trim()).then(|| text.to_owned())
        };
        if let Some(name) = changed(&self.name, &before.name) {
            definition.title = match name.is_empty() {
                true => return Err("An automation needs a name.".into()),
                false => name,
            };
        }
        if let Some(prompt) = changed(&self.prompt, &before.prompt) {
            definition.message = match prompt.is_empty() {
                true => return Err("What should the agent do? The prompt is empty.".into()),
                false => message(&prompt),
            };
        }
        let when = changed(&self.when, &before.when);
        if when.as_ref().is_some_and(String::is_empty) {
            return Err(format!("When should it start? {EXAMPLES}"));
        }
        let limit = changed(&self.limit, &before.limit);
        let details = Details {
            when,
            look: changed(&self.look, &before.look),
            limit: limit.map(|limit| match limit.is_empty() {
                true => "none".into(),
                false => limit,
            }),
            ..Details::default()
        };
        let done = details.apply(definition, now);
        done.map_err(|problem| {
            // There are some below the field already.
            let problem = problem.trim_end_matches(when::EXAMPLES).trim_end();
            // Texts that are also for the command line have marks around commands and the like.
            problem.replace('`', "\"")
        })
    }

    /// What there's to say about the times in there while the user is still writing them. An error would
    /// come much too soon.
    pub fn hint(&self, before: &Self, entry: &AutomationEntry, now: &Zoned) -> String {
        let when = self.when.trim();
        let next = match when == before.when.trim() {
            true => time(entry.next_run_at.as_deref()),
            false => {
                let when = When::read(when, now).ok();
                when.and_then(|when| when.next(now.timestamp()))
            }
        };
        match next {
            Some(next) if entry.definition.enabled => {
                format!("Next: {}.", when::moment(next, now))
            }
            Some(next) => {
                let next = when::moment(next, now);
                format!("That would be {next}, but it's paused.")
            }
            None => EXAMPLES.into(),
        }
    }
}

const EXAMPLES: &str =
    "For example: every weekday at 9:00, every 10 minutes, or tomorrow at 18:00.";

#[cfg(test)]
mod tests {
    use ahp_types::{notifications::PartialSessionSummary, state::AutomationState};
    use sepulkit_link::automations::define;
    use serde_json::{Value, json};

    use super::*;
    use crate::link::{Link, Update};

    const WORKS: u32 = 8;
    const ASKS: u32 = 24;
    const FAILED: u32 = 2;
    const NEW: u32 = 1;
    const READ: u32 = 1 | 32;

    fn now() -> Zoned {
        "2026-12-29T18:53:36+01:00[Europe/Berlin]".parse().unwrap()
    }

    /// Its sessions are called `1` and so on, and this is how they are.
    fn host(sessions: &[u32]) -> Host {
        let mut host = Host::new(HostId::here(), Link::to_nowhere());
        let sessions = sessions.iter().enumerate().map(|(index, status)| {
            let summary = json!({
                "resource": format!("ahp-session:/{}", index + 1),
                "title": format!("Session {}", index + 1),
                "status": status, "provider": "sepulkit",
                "createdAt": "2026-12-29T08:00:00Z", "modifiedAt": "2026-12-29T08:04:00Z",
            });
            serde_json::from_value(summary).unwrap()
        });
        host.take(Update::Sessions(sessions.collect()));
        host
    }

    fn run(lifecycle: &str, session: Option<u32>, own: &Value) -> Value {
        let session = session.map(|session| format!("ahp-session:/{session}"));
        json!({
            "resource": "ahp-automation-run:/1", "automation": "ahp-automation:/a",
            "origin": { "kind": "trigger", "triggerId": "time-1",
                        "scheduledFor": "2026-12-29T08:00:00.000Z" },
            "lifecycle": {
                "status": lifecycle,
                "createdAt": "2026-12-29T08:00:00.000Z", "startedAt": "2026-12-29T08:00:01.000Z",
                "completedAt": "2026-12-29T08:04:00.000Z",
                "error": { "errorType": "other", "message": "There's no such folder" },
            },
            "primarySession": session, "sessionCount": 1, "_meta": { "sepulkit": own },
        })
    }

    /// An automation that's due at these times, as the host shows it.
    fn entry(when: &str, runs: &[Value], own: &Value) -> AutomationEntry {
        let mut definition = define("New issues", "Look at them");
        let details = Details {
            when: Some(when.into()),
            ..Details::default()
        };
        details.apply(&mut definition, &now()).unwrap();
        let when = When::read(when, &now()).unwrap();
        let folder = match cfg!(windows) {
            true => "file:///C:/work/website",
            false => "file:///work/website",
        };
        definition.session.working_directories = Some(vec![folder.into()]);
        let next = when.next(now().timestamp()).map(|it| it.to_string());
        serde_json::from_value(json!({
            "resource": "ahp-automation:/a", "definition": definition, "nextRunAt": next,
            "runs": runs, "operations": [], "createdAt": "2026-12-01T08:00:00Z",
            "modifiedAt": "2026-12-01T08:00:00Z", "_meta": { "sepulkit": own },
        }))
        .unwrap()
    }

    fn credits(count: f64) -> Value {
        json!({ "nanos": (count * 1e9) as u64, "unit": "copilot_ai_credit" })
    }

    #[test]
    fn a_calm_one_says_what_comes_next_and_what_was_last() {
        let said = json!({ "turn": "", "said": "Three new issues, and one of them is urgent." });
        let own = json!({ "costOfDay": credits(6.0), "costOfMonth": credits(94.2) });
        let mut entry = entry(
            "every weekday at 9",
            &[run("completed", Some(1), &said)],
            &own,
        );
        let about = About::new(&entry, &host(&[NEW]), &now());
        assert_eq!(about.name, "New issues");
        assert_eq!(about.when, "every weekday at 9:00");
        assert_eq!((about.state, about.note), (State::New, None));
        let next = "Next: tomorrow at 9:00, in a new session in website";
        assert_eq!((about.place.start.as_str(), about.place.end), (next, None));
        let last = about.last.unwrap();
        let expected = "Today at 9:00: “Three new issues, and one of them is urgent.”";
        assert_eq!(last.text, expected);
        assert_eq!(last.session.unwrap().session, "ahp-session:/1");
        assert_eq!(about.costs, "6 of 200 credits today · 94 in 30 days");
        assert_eq!(
            (about.now, about.looked, about.left_out),
            (None, None, None)
        );

        // Once somebody has read it, there's no sign any more.
        let about = About::new(&entry, &host(&[READ]), &now());
        assert_eq!(about.state, State::Quiet);
        entry.definition.enabled = false;
        entry.next_run_at = None;
        let about = About::new(&entry, &host(&[]), &now());
        assert_eq!((about.note, about.is_on), (Some("paused"), false));
        assert_eq!(about.place.start, "In a new session in website");
        assert_eq!(about.last.unwrap().session, None, "it was deleted");
    }

    #[test]
    fn a_late_run_says_when_it_was_due() {
        let mut late = run(
            "completed",
            Some(1),
            &json!({ "turn": "", "isQuiet": true }),
        );
        late["origin"]["catchUp"] = true.into();
        let texts = ["2026-12-29T06:30:00Z", "2026-12-28T08:00:00Z"].map(|due| {
            late["origin"]["scheduledFor"] = due.into();
            let entry = entry("every day at 9:00", &[late.clone()], &json!({}));
            About::new(&entry, &host(&[READ]), &now())
                .last
                .unwrap()
                .text
        });
        assert_eq!(
            texts,
            [
                "Today at 9:00, because Sepulkit wasn't running at 7:30: nothing to report",
                "Today at 9:00, because Sepulkit wasn't running yesterday at 9:00: nothing to report",
            ]
        );
    }

    #[test]
    fn whoever_has_to_do_something_sees_what_and_why() {
        let running = [run("running", Some(1), &json!({ "turn": "" }))];
        let about = |status: u32, own: Value| {
            let entry = entry("every Monday at 7:00", &running, &own);
            About::new(&entry, &host(&[status]), &now())
        };
        let left_out = json!({ "leftOut": {
            "count": 2, "last": "2026-12-28T06:00:00Z", "why": "running",
        } });
        let asks = about(ASKS, left_out);
        assert_eq!((asks.state, asks.note), (State::Asks, Some("needs you")));
        let expected = "It has been waiting for your answer since 9:04, and doesn't start again \
                        before that.";
        assert_eq!(asks.now.unwrap().1, expected);
        assert_eq!(asks.place.start, "In a new session in website");
        let expected = "It was due 2 more times while it was still at work. That was left out.";
        assert_eq!(asks.left_out.unwrap(), expected);
        assert_eq!(asks.at_work.unwrap().session, "ahp-session:/1");

        let works = about(WORKS, json!({}));
        assert_eq!((works.state, works.note), (State::Works, None));
        assert_eq!(works.now.unwrap().1, "It has been at work since 9:00.");
        // Between two tries.
        let away = about(FAILED, json!({})).now.unwrap();
        assert!(away.1.starts_with("It can't reach the model"), "{away:?}");

        let failed = [run("failed", Some(1), &json!({ "turn": "" }))];
        let about = |why: &str| {
            let stopped = entry("every day at 3:00", &failed, &json!({ "problem": why }));
            About::new(&stopped, &host(&[FAILED]), &now())
        };
        let stopped = about("The device that had set it up may not do that any more");
        assert_eq!(
            (stopped.state, stopped.note),
            (State::Failed, Some("stopped"))
        );
        let (state, why) = stopped.now.unwrap();
        assert_eq!(state, State::Failed);
        assert_eq!(
            why,
            "The device that had set it up may not do that any more."
        );
        let last = "Today at 9:00: it has failed. There's no such folder.";
        assert_eq!(stopped.last.unwrap().text, last);
        // It only says the same thing once.
        let stopped =
            about("It has failed 3 times in a row. The last time: There's no such folder.");
        assert_eq!(stopped.last.unwrap().text, "Today at 9:00: it has failed");

        let own = json!({ "isAtLimit": true, "costOfDay": credits(200.0),
                          "costOfMonth": credits(200.0) });
        let mut halted = run("failed", Some(1), &json!({ "turn": "" }));
        halted["lifecycle"]["error"]["errorType"] = "limit".into();
        let full = entry("every hour", &[halted], &own);
        let full = About::new(&full, &host(&[FAILED]), &now());
        assert!(
            full.now
                .unwrap()
                .1
                .ends_with("With a higher limit, it goes on.")
        );
        assert_eq!(
            full.last.unwrap().text,
            "Today at 9:00: it has stopped at its limit"
        );
        assert_eq!(full.costs, "200 of 200 credits today");
    }

    #[test]
    fn one_that_looks_first_says_what_it_looks_at() {
        let look = |looked: &str, runs: &[Value]| {
            let own = json!({ "lookedAt": looked });
            let mut entry = entry("every 2 minutes, until it has run once", runs, &own);
            let extra = DefinitionExtra {
                session: Some("ahp-session:/1".into()),
                look: Some("gh run view 8142\nrm -rf /\u{202e}x".into()),
                limit: None,
                ..DefinitionExtra::of(&entry.definition)
            };
            extra.put_into(&mut entry.definition);
            About::new(&entry, &host(&[NEW]), &now())
        };
        let about = look("2026-12-29T17:52:00.000Z", &[]);
        assert_eq!(about.when, "every 2 minutes, until it has run once");
        let Place {
            start,
            session,
            end,
        } = about.place;
        assert_eq!(start, "Next: today at 18:54, in the session ");
        assert_eq!(session.unwrap().1, "Session 1");
        assert_eq!(end, Some("but only if this prints something new:"));
        assert_eq!(about.looked.unwrap(), "Looked today at 18:52: nothing new.");
        assert_eq!(about.costs, "No credits so far, without a limit");
        assert_eq!(
            about.state,
            State::Quiet,
            "that's news about something else"
        );
        let look_of = about.look.unwrap();
        assert!(look_of.contains("\nrm"), "nothing is hidden: {look_of}");
        assert!(!look_of.contains('\u{202e}'), "{look_of:?}");
        // Then it has found something.
        let runs = [run("completed", Some(1), &json!({ "turn": "" }))];
        assert_eq!(look("2026-12-29T08:00:00.000Z", &runs).looked, None);
    }

    #[test]
    fn a_single_time_is_only_said_once() {
        let entry = entry("tomorrow at 18:00", &[], &json!({}));
        let about = About::new(&entry, &host(&[]), &now());
        assert_eq!(about.when, "tomorrow at 18:00");
        assert_eq!(about.place.start, "In a new session in website");
        assert_eq!(about.costs, "No credits so far, at most 200 a day");
    }

    #[test]
    fn only_what_the_user_has_touched_is_different_afterwards() {
        let mut entry = entry("every weekday at 9:00", &[], &json!({}));
        let before = Texts::of(&entry, &now());
        assert_eq!(before.when, "every weekday at 9:00");
        assert_eq!((before.look.as_str(), before.limit.as_str()), ("", "200"));
        let hint = |texts: &Texts, entry: &AutomationEntry| texts.hint(&before, entry, &now());
        assert_eq!(hint(&before, &entry), "Next: tomorrow at 9:00.");

        let mut texts = before.clone();
        let old = entry.definition.clone();
        texts.apply(&before, &mut entry.definition, &now()).unwrap();
        assert_eq!(entry.definition, old);
        // An agent gives it another name in the meantime.
        entry.definition.title = "Issues".into();
        texts.when = "every Monday at 7:00 ".into();
        texts.limit = String::new();
        assert_eq!(hint(&texts, &entry), "Next: Monday at 7:00.");
        texts.apply(&before, &mut entry.definition, &now()).unwrap();
        let about = About::new(&entry, &host(&[]), &now());
        assert_eq!(about.name, "Issues");
        assert_eq!(about.when, "every Monday at 7:00");
        assert_eq!(about.costs, "No credits so far, without a limit");
        assert_eq!(entry.definition.message, old.message);

        // While somebody writes, there's no reason to complain.
        texts.when = "every Mon".into();
        assert_eq!(hint(&texts, &entry), EXAMPLES);
        entry.definition.enabled = false;
        texts.when = "every hour".into();
        let expected = "That would be today at 19:00, but it's paused.";
        assert_eq!(hint(&texts, &entry), expected);
        let problem = |change: fn(&mut Texts)| {
            let mut texts = before.clone();
            change(&mut texts);
            let mut definition = old.clone();
            texts.apply(&before, &mut definition, &now()).unwrap_err()
        };
        assert!(problem(|it| it.name = " ".into()).contains("a name"));
        assert!(problem(|it| it.prompt.clear()).contains("is empty"));
        assert!(problem(|it| it.when.clear()).contains("When should it start?"));
        let error = problem(|it| it.when = "every Mon".into());
        assert_eq!(
            error,
            "\"every Mon\" isn't a time that Sepulkit understands."
        );
        assert!(problem(|it| it.limit = "a lot".into()).contains("isn't a limit"));
    }

    fn all(entries: Vec<AutomationEntry>) -> Update {
        let meta = None;
        Update::Automations(Box::new(AutomationState { entries, meta }))
    }

    #[test]
    fn the_list_knows_how_many_there_are() {
        let mut here = host(&[]);
        assert_eq!(count([&here].into_iter()), (0, 0));
        let stopped = json!({ "problem": "It has failed" });
        here.take(all(vec![
            entry("every hour", &[], &json!({})),
            entry("every hour", &[], &stopped),
        ]));
        assert_eq!(count([&here, &here].into_iter()), (4, 2));
    }

    #[test]
    fn a_notification_says_what_has_come_of_a_run() {
        let mut here = host(&[NEW, NEW]);
        let runs = [run(
            "completed",
            Some(1),
            &json!({ "turn": "", "said": "Two new issues." }),
        )];
        here.take(all(vec![entry("every hour", &runs, &json!({}))]));
        let words = |host: &Host| last_words(host, "ahp-session:/1");
        assert_eq!(words(&here).as_deref(), Some("Two new issues."));
        assert_eq!(last_words(&here, "ahp-session:/2"), None);
        // Somebody has gone on with it, so it's about something else now.
        let session = "ahp-session:/1".to_owned();
        let changes = PartialSessionSummary {
            modified_at: Some("2026-12-29T08:30:00Z".into()),
            ..PartialSessionSummary::default()
        };
        let changes = changes.into();
        here.take(Update::SessionChanged { session, changes });
        assert_eq!(words(&here), None);
    }
}
