//! What the user can do with automations, and their agents as well.
//!
//! An agent doesn't get around the user here: the check of its commands asks before something goes on
//! for ever.

use ahp_types::{
    actions::{
        AutomationCreateRequestedAction, AutomationRemovedAction, AutomationUpdateRequestedAction,
        StateAction,
    },
    commands::{RunAutomationParams, RunAutomationResult},
    state::{AutomationDefinition, AutomationEntry, AutomationRunLifecycle, AutomationRunSummary},
};
use jiff::{Timestamp, Zoned, tz::TimeZone};
use sepulkit_link::{
    automations::{
        self, AUTOMATION, AUTOMATIONS, CHANGE_AUTOMATION, ChangeAutomation, ChangedAutomation,
        DefinitionExtra, Details, EntryExtra, LeaveReason, RunExtra, RunWish, Standing,
        describe_when, in_order, repeats, standing,
    },
    extension::{SessionExtra, from_meta, to_meta},
    mirror::Mirror,
    when,
};
use serde_json::json;
use uuid::Uuid;

use crate::{
    args::{AutomationCommand, AutomationHow},
    link::{Link, Result, Talk},
    once::{DONE, follow as follow_turn, line, print_json, read_prompt},
    screen::Script,
    transcript::Progress,
    work::{self, ago, own_session, short_id},
};

pub async fn run(link: &mut Link, what: Option<AutomationCommand>, json: bool) -> Result<u8> {
    match what.unwrap_or(AutomationCommand::List) {
        AutomationCommand::List => {
            let now = Zoned::now();
            let program = link.program();
            let all = follow(link).await?;
            match json {
                true => print_json(&in_order(all)),
                false => show(&describe_all(all, &now, &program)),
            }
        }
        AutomationCommand::Add {
            name,
            when,
            how,
            prompt,
        } => {
            let (changed, is_here) = add(link, &name, when, &how, &prompt).await?;
            say(link, &changed, Some(is_here), json);
        }
        AutomationCommand::Show { automation } => {
            let entry = find(link, &automation).await?;
            match json {
                true => print_json(&entry),
                false => show(&describe_one(link, &entry, &Zoned::now())),
            }
        }
        AutomationCommand::Change {
            automation,
            name,
            when,
            how,
            prompt,
        } => {
            let entry = find(link, &automation).await?;
            let changed = change(link, &entry, name, when, &how, &prompt).await?;
            let has_place = how.here || how.session.is_some() || how.folder.is_some();
            say(link, &changed, has_place.then_some(how.here), json);
        }
        AutomationCommand::Pause { automation } => {
            let changed = set_enabled(link, &automation, false).await?;
            say(link, &changed, None, json);
        }
        AutomationCommand::Resume { automation } => {
            let changed = set_enabled(link, &automation, true).await?;
            say(link, &changed, None, json);
        }
        AutomationCommand::Remove { automation } => {
            let entry = find(link, &automation).await?;
            let resource = entry.resource.clone();
            let removed = StateAction::AutomationRemoved(AutomationRemovedAction { resource });
            ask(link, removed).await?;
            match json {
                true => print_json(&json!({ "removed": entry.resource })),
                false => line(&format!("Removed: {}", entry.definition.title)),
            }
        }
        AutomationCommand::Run {
            automation,
            no_wait,
        } => return run_now(link, &automation, no_wait, json).await,
    }
    Ok(DONE)
}

fn show(lines: &[String]) {
    lines.iter().for_each(|it| line(it));
}

/// From now on, the mirror knows all automations.
async fn follow(link: &mut Link) -> Result<&[AutomationEntry]> {
    if link.mirror().automations.is_none() {
        if !link.follow_if_there(AUTOMATIONS).await? {
            let (on, program) = (work::on(link), link.program());
            return Err(format!(
                "Sepulkit{on} is a version without automations. `{program} update` gets the latest one."
            ));
        }
        let is_there = |mirror: &Mirror| mirror.automations.as_ref().map(drop);
        link.until(is_there).await?;
    }
    let state = link.mirror().automations.as_ref();
    let state = state.ok_or("The host doesn't show its automations.")?;
    Ok(&state.entries)
}

async fn find(link: &mut Link, name: &str) -> Result<AutomationEntry> {
    let program = link.program();
    let found = automations::find(follow(link).await?, name);
    let found = found.map_err(|problem| format!("{problem} `{program} automation` shows all."))?;
    Ok(found.clone())
}

/// Asks the host for it, and says who wants it.
async fn ask(link: &mut Link, action: StateAction) -> Result<ChangedAutomation> {
    let params = ChangeAutomation {
        channel: AUTOMATIONS.into(),
        action,
        // The host over there knows nothing of a session here.
        session: own_session().filter(|_| link.there().is_none()),
    };
    link.request(CHANGE_AUTOMATION, params).await
}

/// Also returns whether it goes on in the session of the agent that runs this.
async fn add(
    link: &mut Link,
    name: &str,
    when: String,
    how: &AutomationHow,
    prompt: &[String],
) -> Result<(ChangedAutomation, bool)> {
    let name = name.trim();
    if name.is_empty() {
        return Err("An automation needs a name.".into());
    }
    let is_it = |it: &&AutomationEntry| it.definition.title.to_lowercase() == name.to_lowercase();
    if follow(link).await?.iter().any(|it| is_it(&it)) {
        let program = link.program();
        return Err(format!(
            "There's an automation \"{name}\" already. `{program} automation change` changes it, or \
             give this one another name."
        ));
    }
    let mut definition = automations::define(name, &read_task(prompt).await?);
    let now = now_of_user(link, how.zone.as_deref()).await?;
    let details = details(how, Some(when));
    details.apply(&mut definition, &now)?;
    let is_agent = own_session().is_some() && link.there().is_none();
    let is_here = how.here || is_agent && details.is_here(&definition);
    set_place(link, how, &mut definition, is_here, true).await?;
    let new = AutomationCreateRequestedAction {
        resource: format!("{AUTOMATION}{}", Uuid::now_v7()),
        definition,
    };
    let new = StateAction::AutomationCreateRequested(Box::new(new));
    Ok((ask(link, new).await?, is_here))
}

async fn change(
    link: &mut Link,
    entry: &AutomationEntry,
    name: Option<String>,
    when: Option<String>,
    how: &AutomationHow,
    prompt: &[String],
) -> Result<ChangedAutomation> {
    let old = &entry.definition;
    let mut new = old.clone();
    if let Some(name) = name {
        new.title = name.trim().to_owned();
    }
    if !prompt.is_empty() {
        new.message = automations::message(&read_task(prompt).await?);
    }
    let now = now_of_user(link, how.zone.as_deref()).await?;
    details(how, when).apply(&mut new, &now)?;
    set_place(link, how, &mut new, how.here, false).await?;
    if new == *old {
        return Err("Say what should be different, for example with `--when`.".into());
    }
    // Whoever repairs it wants it to go on.
    new.enabled |= EntryExtra::of(entry).problem.is_some();
    update(link, entry, new).await
}

async fn set_enabled(link: &mut Link, name: &str, enabled: bool) -> Result<ChangedAutomation> {
    let entry = find(link, name).await?;
    let mut new = entry.definition.clone();
    new.enabled = enabled;
    update(link, &entry, new).await
}

async fn update(
    link: &mut Link,
    entry: &AutomationEntry,
    new: AutomationDefinition,
) -> Result<ChangedAutomation> {
    let changes = automations::difference(&entry.definition, new);
    let resource = entry.resource.clone();
    let update = AutomationUpdateRequestedAction { resource, changes };
    ask(
        link,
        StateAction::AutomationUpdateRequested(Box::new(update)),
    )
    .await
}

fn details(how: &AutomationHow, when: Option<String>) -> Details {
    Details {
        when,
        once: how.once,
        look: how.look.clone(),
        here: how.here,
        session: how.session.clone(),
        folder: how
            .folder
            .as_ref()
            .map(|it| it.to_string_lossy().into_owned()),
        model: how.model.clone(),
        zone: how.zone.clone(),
        limit: how.limit.clone(),
    }
}

async fn read_task(words: &[String]) -> Result<String> {
    // PowerShell passes on text with the line ends of Windows.
    let text = read_prompt(words).await?.replace("\r\n", "\n");
    match text.trim() {
        "" => Err("What should the agent do? The prompt is empty.".into()),
        text => Ok(text.to_owned()),
    }
}

/// What the user calls 9:00 is 9:00 where they are. An agent may be on a server far away from them, but
/// its session knows from where the last prompt came.
async fn now_of_user(link: &mut Link, zone: Option<&str>) -> Result<Zoned> {
    let zone = match (zone, own_session()) {
        (Some(zone), _) => Some(when::zone(zone)?),
        (None, Some(session)) if link.there().is_none() => {
            link.follow(&session).await?;
            // An agent only knows the ID of its session, which can have another name. But nobody has
            // asked for any other one here.
            let session = link.mirror().sessions.values().next();
            let extra = session.and_then(|it| from_meta::<SessionExtra>(it.meta.as_ref()));
            let zone = extra.and_then(|extra| extra.time_zone);
            zone.and_then(|zone| when::zone(&zone).ok())
        }
        _ => None,
    };
    Ok(Timestamp::now().to_zoned(zone.unwrap_or_else(TimeZone::system)))
}

/// Which session the runs go to, and with which model.
async fn set_place(
    link: &mut Link,
    how: &AutomationHow,
    definition: &mut AutomationDefinition,
    is_here: bool,
    is_new: bool,
) -> Result<()> {
    let mut extra = DefinitionExtra::of(definition);
    let session = match &how.session {
        Some(session) => Some(work::find_session(link, session).await?.session),
        None if is_here => Some(session_here(link)?),
        None => None,
    };
    if session.is_some() {
        extra.session = session;
        definition.session = Default::default();
    } else if is_new || how.folder.is_some() {
        let folder = work::folder(link, how.folder.as_deref()).await?;
        extra.session = None;
        definition.session.working_directories = Some(vec![folder]);
    }
    if let Some(model) = &how.model {
        if extra.session.is_some() {
            return Err("In a session that's there already, its own model counts.".into());
        }
        work::wait_for_models(link, &mut Script).await?;
        definition.session.model = Some(work::read_model(link, model)?);
    }
    extra.put_into(definition);
    Ok(())
}

fn session_here(link: &Link) -> Result<String> {
    if let Some(there) = link.there() {
        return Err(format!(
            "Your session isn't on {there}, so it can't go on there."
        ));
    }
    let missing =
        "Only an agent has a session here. Say which one you mean, for example `--session last`.";
    own_session().ok_or_else(|| missing.into())
}

async fn run_now(link: &mut Link, name: &str, no_wait: bool, json: bool) -> Result<u8> {
    let entry = find(link, name).await?;
    let session = own_session().filter(|_| link.there().is_none());
    let params = RunAutomationParams {
        channel: AUTOMATIONS.into(),
        automation: entry.resource.clone(),
        request_id: Uuid::now_v7().to_string(),
        meta: to_meta(&RunWish { session }),
    };
    let begun: RunAutomationResult = link.request("runAutomation", params).await?;
    // Before the session has the prompt, a command may look first.
    let has_begun = |mirror: &Mirror| {
        let mut entries = mirror.automations.as_ref()?.entries.iter();
        let runs = &entries.find(|it| it.resource == entry.resource)?.runs;
        let run = runs.iter().find(|run| run.resource == begun.resource)?;
        let is_over = matches!(run.lifecycle, AutomationRunLifecycle::Failed(_));
        (run.primary_session.is_some() || is_over).then(|| run.clone())
    };
    let run = link.until(has_begun).await?;
    let extra: RunExtra = from_meta(run.meta.as_ref()).unwrap_or_default();
    let Some(session) = &run.primary_session else {
        return Err(match &run.lifecycle {
            AutomationRunLifecycle::Failed(failed) => failed.error.message.clone(),
            _ => "The run is over already.".into(),
        });
    };
    let talk = Talk::new(session);
    if no_wait {
        match json {
            true => print_json(&run),
            false => line(talk.id()),
        }
        return Ok(DONE);
    }
    link.open(&talk, 1).await?;
    let turn = extra.turn;
    follow_turn(link, &talk, Some(&turn), false, Progress::of(&turn), json).await
}

/// What has come of a change. If its place is new, `is_here` says whether that's the session of the
/// agent that runs this. It doesn't know what others call that.
fn say(link: &Link, changed: &ChangedAutomation, is_here: Option<bool>, json: bool) {
    match (&changed.automation, json) {
        (_, true) => print_json(changed),
        (Some(entry), false) => {
            let printed = changed.printed.as_deref();
            let now = Zoned::now();
            show(&describe_change(entry, printed, &now, &link.program()));
            match is_here {
                Some(true) => line("  Goes on in this session"),
                Some(false) => line(&describe_place(link, &entry.definition)),
                None => {}
            }
        }
        (None, false) => {}
    }
}

fn describe_change(
    entry: &AutomationEntry,
    printed: Option<&str>,
    now: &Zoned,
    program: &str,
) -> Vec<String> {
    let once = !repeats(&entry.definition);
    let mut lines = describe_short(entry, now, program);
    if let Some(printed) = printed {
        let count = printed
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count();
        lines.push(match (count, once) {
            (0, _) => {
                "  Its command has printed nothing. As soon as it does, the agent starts.".into()
            }
            (_, true) if !entry.runs.is_empty() => {
                "  Its command has printed something already, so the agent starts now.".into()
            }
            (1, _) => {
                "  Its command has printed 1 line now. With another one, the agent starts.".into()
            }
            _ => format!(
                "  Its command has printed {count} lines now. With another one, the agent starts."
            ),
        });
    }
    lines
}

fn describe_all(entries: &[AutomationEntry], now: &Zoned, program: &str) -> Vec<String> {
    if entries.is_empty() {
        return vec![format!(
            "There are no automations yet. Tell an agent what you want, such as \"Look at the new \
             issues every weekday at 9\". `{program} automation add --help` says how to do it yourself."
        )];
    }
    let entries = in_order(entries).into_iter();
    entries
        .flat_map(|entry| describe_short(entry, now, program))
        .collect()
}

fn next_run(entry: &AutomationEntry) -> Option<Timestamp> {
    entry.next_run_at.as_ref()?.parse().ok()
}

/// The name, when it runs, and how it's doing.
fn describe_short(entry: &AutomationEntry, now: &Zoned, program: &str) -> Vec<String> {
    let next = next_run(entry);
    let when = describe_when(&entry.definition, next, now);
    let mut lines = vec![format!("{}: {when}", entry.definition.title)];
    if let Some(look) = DefinitionExtra::of(&entry.definition).look {
        lines.push(format!("  Looks first: {}", in_one_line(&look)));
    }
    let next = next.map(|next| format!("Next: {}.", when::moment(next, now)));
    lines.push(match standing(entry) {
        Standing::Stopped(problem) => format!("  ! It has stopped. {problem}"),
        Standing::Works(run) => match &run.primary_session {
            Some(session) => {
                let session = Talk::new(session);
                format!("  It's at work: {program} show {}", short_id(session.id()))
            }
            None => "  It's about to start.".into(),
        },
        Standing::AtLimit => format!(
            "  ! It has used up what it may use today. {}",
            next.unwrap_or_default()
        ),
        Standing::Paused => "  Paused.".into(),
        Standing::Waits => format!("  {}", next.unwrap_or_default()),
    });
    if let Some(run) = entry.runs.iter().find(|run| ended_at(run).is_some()) {
        lines.push(format!("  Last run: {}", describe_run(run)));
    }
    lines.retain(|line| !line.trim().is_empty());
    lines
}

fn in_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn ended_at(run: &AutomationRunSummary) -> Option<&str> {
    match &run.lifecycle {
        AutomationRunLifecycle::Completed(it) => Some(&it.completed_at),
        AutomationRunLifecycle::Failed(it) => Some(&it.completed_at),
        AutomationRunLifecycle::Cancelled(it) => Some(&it.completed_at),
        _ => None,
    }
}

/// `3 h ago, "Two new issues", 1.3 credits`
fn describe_run(run: &AutomationRunSummary) -> String {
    let extra: RunExtra = from_meta(run.meta.as_ref()).unwrap_or_default();
    let what = match &run.lifecycle {
        AutomationRunLifecycle::Completed(_) if extra.is_quiet => "nothing to report".into(),
        AutomationRunLifecycle::Completed(_) if extra.said.is_empty() => "done".into(),
        AutomationRunLifecycle::Completed(_) => format!("\"{}\"", extra.said),
        AutomationRunLifecycle::Failed(it) => format!("it has failed: {}", it.error.message),
        AutomationRunLifecycle::Cancelled(_) => "it was stopped".into(),
        AutomationRunLifecycle::Running(_) => "it's at work".into(),
        _ => "it's about to start".into(),
    };
    let ago = ended_at(run).map(|at| format!("{}, ", ago(at)));
    let cost = extra.cost.filter(|cost| cost.nanos > 0);
    let cost = cost.map(|cost| format!(", {}", cost.words()));
    format!(
        "{}{what}{}",
        ago.unwrap_or_default(),
        cost.unwrap_or_default()
    )
}

fn short_name(session: &str) -> String {
    short_id(Talk::new(session).id()).to_owned()
}

/// Where its runs are.
fn describe_place(link: &Link, definition: &AutomationDefinition) -> String {
    if let Some(session) = DefinitionExtra::of(definition).session {
        return format!("  Goes on in the session {}", short_name(&session));
    }
    let folders = definition.session.working_directories.iter().flatten();
    let folder = folders.map(|uri| link.path(uri)).next();
    let folder = folder.unwrap_or_else(|| "your home folder".into());
    let model = definition.session.model.as_ref();
    let model = model.map(|model| format!(", with {}", model.id));
    let each_time = match repeats(definition) {
        true => " each time",
        false => "",
    };
    format!(
        "  A new session{each_time}, in {folder}{}",
        model.unwrap_or_default()
    )
}

/// Everything about one.
fn describe_one(link: &Link, entry: &AutomationEntry, now: &Zoned) -> Vec<String> {
    let definition = &entry.definition;
    let extra = EntryExtra::of(entry);
    let about = DefinitionExtra::of(definition);
    let program = link.program();
    let mut lines = describe_short(entry, now, &program);
    lines.retain(|line| !line.starts_with("  Last run"));
    lines.push(describe_place(link, definition));
    let cost = |cost: &Option<_>| {
        let cost: Option<&sepulkit_link::extension::Cost> = cost.as_ref();
        cost.map_or_else(|| "nothing".into(), sepulkit_link::extension::Cost::words)
    };
    let limit = match about.limit {
        Some(1) => "at most 1 credit a day".into(),
        Some(limit) => format!("at most {limit} credits a day"),
        None => "without a limit".into(),
    };
    lines.push(format!(
        "  It has cost {} today and {} in the last 30 days, {limit}",
        cost(&extra.cost_of_day),
        cost(&extra.cost_of_month)
    ));
    if let Some(left_out) = &extra.left_out {
        let why = match left_out.why {
            LeaveReason::Running => "because the last run wasn't over",
            LeaveReason::Limit => "because of the limit",
            LeaveReason::Late => "because it was too late",
        };
        let last = left_out.last.parse().map(|last| when::moment(last, now));
        let last = last.unwrap_or_default();
        lines.push(match left_out.count {
            1 => format!("  Left out: {last}, {why}"),
            count => format!("  Left out: {count} times, the last one {last}, {why}"),
        });
    }
    lines.push(match &extra.set_up_in {
        Some(uri) => format!("  Set up by the agent of the session {}", short_name(uri)),
        None => "  Set up by you".into(),
    });
    lines.push("Prompt:".into());
    lines.extend(
        definition
            .message
            .text
            .lines()
            .map(|line| format!("  {line}")),
    );
    if !entry.runs.is_empty() {
        lines.push("Runs:".into());
    }
    for run in &entry.runs {
        let show = run.primary_session.as_ref();
        let show = show.map(|uri| format!("  ({program} show {})", short_name(uri)));
        lines.push(format!(
            "  {}{}",
            describe_run(run),
            show.unwrap_or_default()
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use std::thread;

    use clap::{CommandFactory, FromArgMatches};
    use sepulkit_link::automations::Wish;

    use super::*;
    use crate::args::{Arguments, Command};

    /// The same numbers each time.
    fn below(state: &mut u64, end: usize) -> usize {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (*state >> 33) as usize % end
    }

    /// The check of an agent's commands reads the arguments by itself, to find out what the user has to
    /// know. If it understood them differently, something could go on for ever without a question.
    #[test]
    fn the_check_of_commands_reads_the_same() {
        const PARTS: [&[&str]; 33] = [
            &["--when", "every hour"],
            &["--when", "every hour"],
            &["--when=in 5 minutes"],
            &["--once"],
            &["--once"],
            &["--if", "gh x"],
            &["--if=gh --y"],
            &["--if", ""],
            &["--here"],
            &["--session", "last"],
            &["--session=abc"],
            &["-f", "a/b"],
            &["-fa/b"],
            &["-f=a/b"],
            &["--folder", "a b"],
            &["--zone", "UTC"],
            &["--limit", "none"],
            &["--limit=5"],
            &["-m", "gpt"],
            &["--model=gpt:high"],
            &["--name", "Old"],
            &["--on", "server"],
            &["--on=server"],
            &["--json"],
            &["--no-wait"],
            &["--"],
            &["--help"],
            &["-V"],
            &["-"],
            &["Look"],
            &["at", "it"],
            &["--once=true"],
            &["--unheard-of"],
        ];
        const KINDS: [&str; 9] = [
            "add", "add", "add", "change", "change", "resume", "remove", "rm", "run",
        ];
        let compare = || {
            let (mut seed, mut counts) = (7, [0; 5]);
            let mut command = Arguments::command();
            for _ in 0..30_000 {
                let mut line = vec!["automation", KINDS[below(&mut seed, KINDS.len())], "News"];
                for _ in 0..below(&mut seed, 7) {
                    line.extend(PARTS[below(&mut seed, PARTS.len())]);
                }
                let line: Vec<String> = line.into_iter().map(str::to_owned).collect();
                let program = ["sepulkit".to_owned()].into_iter();
                let matches = command.try_get_matches_from_mut(program.chain(line.clone()));
                let Ok(matches) = matches else {
                    // Then `sepulkit` does nothing.
                    continue;
                };
                let given = Arguments::from_arg_matches(&matches).unwrap();
                let Some(Command::Automation { what: Some(what) }) = given.command else {
                    panic!("{line:?}");
                };
                let (kind, wish) = match what {
                    AutomationCommand::Add { when, how, .. } => {
                        (0, Wish::Add(details(&how, Some(when))))
                    }
                    AutomationCommand::Change {
                        automation,
                        when,
                        how,
                        ..
                    } => (1, Wish::Change(automation, details(&how, when))),
                    AutomationCommand::Resume { automation } => (2, Wish::Resume(automation)),
                    AutomationCommand::Remove { automation } => (3, Wish::Remove(automation)),
                    _ => (4, Wish::Other),
                };
                counts[kind] += 1;
                let read = automations::Arguments::read(&line);
                let expected = automations::Arguments { on: given.on, wish };
                assert_eq!(read, Ok(expected), "{line:?}");
            }
            assert!(counts.iter().all(|count| *count > 100), "{counts:?}");
        };
        // Without optimisations, the parser needs more stack than a test has.
        thread::scope(|scope| {
            let big = thread::Builder::new().stack_size(8 << 20);
            big.spawn_scoped(scope, compare).unwrap().join().unwrap();
        });
    }
}
