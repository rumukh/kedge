//! What the user can do with automations, and their agents as well.
//!
//! An agent doesn't get around the user here: the check of its commands asks before something goes on
//! for ever.

use std::{collections::HashMap, time::Duration};

use ahp_types::{
    actions::{
        AutomationCreateRequestedAction, AutomationRemovedAction, AutomationUpdateRequestedAction,
        StateAction,
    },
    commands::{RunAutomationParams, RunAutomationResult},
    common::Uri,
    state::{
        AutomationDefinition, AutomationDefinitionPatch, AutomationEntry, AutomationRunLifecycle,
        AutomationRunSummary,
    },
};
use jiff::{Timestamp, Zoned, tz::TimeZone};
use sepulkit_link::{
    automations::{
        self, AUTOMATION, AUTOMATIONS, Allowed, CHANGE_AUTOMATION, ChangeAutomation,
        ChangedAutomation, DELETED, DefinitionExtra, Details, EntryExtra, IS_OVER, LeaveReason,
        RunExtra, RunWish, Standing, Waits, describe_when, going_on_in, has_new_sessions, in_order,
        is_over, only_time, repeats, standing,
    },
    extension::{Cost, to_meta},
    mirror::Mirror,
    sources::COPILOT,
    when,
};
use serde_json::json;
use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    allow_all,
    args::{AutomationCommand, AutomationHow},
    link::{Link, Result, Talk},
    once::{DONE, FAILED, STOPPED, follow as follow_turn, line, print_json, read_prompt},
    screen::Script,
    transcript::Progress,
    work::{self, ago, is_agent, own_call, own_session, own_work, short_id, source_of},
};

/// How long to wait for the list of all automations if somebody wants something else. If the host can't read them,
/// this mustn't hold anybody up.
const LONGEST_LOOK: Duration = Duration::from_secs(2);

/// The same for the end of a run. The host saves that before it tells anybody, and a disk can be busy.
const LONGEST_END: Duration = Duration::from_secs(30);

pub async fn run(link: &mut Link, what: Option<AutomationCommand>, json: bool) -> Result<u8> {
    match what.unwrap_or(AutomationCommand::List) {
        AutomationCommand::List => {
            let now = now_of_user();
            let allowed = match json {
                true => HashMap::new(),
                false => allowed(link).await?,
            };
            let all = follow(link).await?.to_vec();
            match json {
                true => print_json(&in_order(&all)),
                false => show(&describe_all(link, &all, &allowed, &now)),
            }
        }
        AutomationCommand::Add {
            name,
            when,
            how,
            prompt,
        } => {
            count_here(link).await?;
            let (changed, is_here) = add(link, &name, when, &how, &prompt).await?;
            say(link, &changed, Some(is_here), json);
        }
        AutomationCommand::Show { automation } => {
            let entry = find(link, &automation).await?;
            if json {
                print_json(&entry);
                return Ok(DONE);
            }
            let allowed = allowed(link).await?.remove(&entry.resource);
            show(&describe_one(
                link,
                &entry,
                allowed.as_ref(),
                &now_of_user(),
            ));
        }
        AutomationCommand::Change {
            automation,
            name,
            when,
            how,
            prompt,
        } => {
            let entry = find(link, &automation).await?;
            count_here(link).await?;
            let changed = change(link, &entry, name, when, &how, &prompt).await?;
            let has_place = how.here || how.chat || how.session.is_some() || how.folder.is_some();
            say(link, &changed, has_place.then_some(how.here), json);
        }
        AutomationCommand::Pause { automation } => {
            let entry = find(link, &automation).await?;
            let changed = set_enabled(link, &entry, false).await?;
            say(link, &changed, None, json);
        }
        AutomationCommand::Resume { automation } => {
            let entry = find(link, &automation).await?;
            has_place(link, &entry)?;
            count_here(link).await?;
            let changed = set_enabled(link, &entry, true).await?;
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
                "Sepulkit{on} is too old for automations. `{program} update` gets the latest version."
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

/// If this name is about the runs of an automation that have sessions of their own, that one. All of these have its
/// name, and a session of the user may have a longer one that this is a part of. So it comes first.
pub async fn find_by_runs(link: &mut Link, name: &str) -> Result<Option<AutomationEntry>> {
    if name == "last" {
        return Ok(None);
    }
    let all = all_soon(link).await;
    let called: Vec<_> = automations::called(&all, name).collect();
    let found = match called[..] {
        [it] => Some(it),
        _ => match work::automation_of(link, name).await? {
            Some(Some(origin)) => all.iter().find(|it| it.resource == origin),
            Some(None) => automations::find(&all, name).ok(),
            None => None,
        },
    };
    Ok(found.filter(|it| has_new_sessions(&it.definition)).cloned())
}

/// All of them, or none if this host is too old, or if it can't read them. Nobody should wait for that.
async fn all_soon(link: &mut Link) -> Vec<AutomationEntry> {
    let all = timeout(LONGEST_LOOK, async {
        let is_there =
            link.mirror().automations.is_some() || link.follow_if_there(AUTOMATIONS).await?;
        Ok::<_, String>(match is_there {
            true => follow(link).await?.to_vec(),
            false => Vec::new(),
        })
    });
    all.await.ok().and_then(Result::ok).unwrap_or_default()
}

/// The session of its only run, once that has begun.
pub fn only_session(entry: &AutomationEntry) -> Option<String> {
    EntryExtra::of(entry).only_session
}

/// Whether nothing asks the user in the runs of this one from now on.
pub fn allows_all(link: &Link, resource: &str) -> Result<bool> {
    let all = link.mirror().automations.iter().flat_map(|it| &it.entries);
    let mut all = all.filter(|it| it.resource == resource);
    let entry = all.next().ok_or("This automation isn't there any more.")?;
    match EntryExtra::of(entry).allows_all {
        Some(said) => Ok(said),
        None => allow_all::for_all(link),
    }
}

/// Where nothing asks the user in what they do, by their URIs, as far as that isn't so in all sessions.
async fn allowed(link: &mut Link) -> Result<HashMap<String, Allowed>> {
    let entries = follow(link).await?.to_vec();
    if entries.is_empty() {
        return Ok(HashMap::new());
    }
    let sessions = work::extras(link).await?;
    let found = entries.into_iter().filter_map(|entry| {
        let allowed = automations::allowed(&entry, |session| sessions.get(session).cloned());
        Some((entry.resource, allowed?))
    });
    Ok(found.collect())
}

/// The host over there knows nothing of a session here. So the one here counts what its agents set going
/// there.
async fn count_here(link: &mut Link) -> Result<()> {
    match link.there() {
        Some(_) => work::giver(link, false).await.map(drop),
        None => Ok(()),
    }
}

/// Asks the host for it, and says who wants it.
async fn ask(link: &mut Link, action: StateAction) -> Result<ChangedAutomation> {
    let is_here = link.there().is_none();
    let params = ChangeAutomation {
        channel: AUTOMATIONS.into(),
        action,
        session: own_session().filter(|_| is_here),
        work: own_work().filter(|_| is_here),
        call: own_call().filter(|_| is_here),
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
    let now = now_there(how)?;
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
    let (says_when, says_limit) = (when.is_some(), how.limit.is_some());
    if let Some(name) = name {
        new.title = name.trim().to_owned();
    }
    if !prompt.is_empty() {
        new.message = automations::message(&read_task(prompt).await?);
    }
    details(how, when).apply(&mut new, &now_there(how)?)?;
    set_place(link, how, &mut new, how.here, false).await?;
    if new == *old {
        let goes_on = format!("`{} automation resume` lets it go on", link.program());
        let is_paused = is_paused(entry);
        let shares_limit = EntryExtra::of(entry).paid_by.is_some();
        return match says_limit && shares_limit {
            // From now on, it has a limit of its own, also with the same number.
            true if !is_paused => set_enabled(link, entry, true).await,
            true => Err(format!(
                "It's paused. {goes_on}, and then this limit is only for this one."
            )),
            false if says_when => {
                let when = describe_when(old, only_time(entry), &now_of_user());
                Err(match standing(entry) {
                    Standing::Stopped(_) => {
                        format!("It's for {when} already, but it has stopped. {goes_on}.")
                    }
                    _ if is_paused => {
                        format!("It's for {when} already, but it's paused. {goes_on}.")
                    }
                    _ => format!("It already runs {when}."),
                })
            }
            false => Err(
                "Nothing would change. Say what should be different, for example with `--when`."
                    .into(),
            ),
        };
    }
    // Whoever repairs it wants it to go on.
    new.enabled |= EntryExtra::of(entry).problem.is_some();
    update(link, entry, automations::difference(old, new)).await
}

/// Whether somebody has paused it, maybe while it was at work. What only runs once is switched off by its run.
fn is_paused(entry: &AutomationEntry) -> bool {
    let is_off = !entry.definition.enabled && EntryExtra::of(entry).problem.is_none();
    is_off && (repeats(&entry.definition) || standing(entry) == Standing::Paused)
}

async fn set_enabled(
    link: &mut Link,
    entry: &AutomationEntry,
    enabled: bool,
) -> Result<ChangedAutomation> {
    // It says so also if nothing is different, because one that has stopped is only off by itself.
    let changes = AutomationDefinitionPatch {
        enabled: Some(enabled),
        ..AutomationDefinitionPatch::default()
    };
    update(link, entry, changes).await
}

async fn update(
    link: &mut Link,
    entry: &AutomationEntry,
    changes: AutomationDefinitionPatch,
) -> Result<ChangedAutomation> {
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
        keeps_once: true,
        look: how.look.clone(),
        here: how.here,
        chat: how.chat,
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
fn now_of_user() -> Zoned {
    let zone = when::own_zone().and_then(|zone| when::zone(&zone).ok());
    Timestamp::now().to_zoned(zone.unwrap_or_else(TimeZone::system))
}

/// The same in the time zone that somebody wants.
fn now_there(how: &AutomationHow) -> Result<Zoned> {
    let zone = how.zone.as_deref().map(when::zone).transpose()?;
    Ok(match zone {
        Some(zone) => now_of_user().with_time_zone(zone),
        None => now_of_user(),
    })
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
    } else if how.chat {
        work::needs_chats(link)?;
        extra.session = None;
        definition.session.working_directories = None;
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
        definition.session.model = Some(work::read_model(link, model).await?);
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
    has_place(link, &entry)?;
    count_here(link).await?;
    let is_here = link.there().is_none();
    let wish = RunWish {
        session: own_session().filter(|_| is_here),
        work: own_work().filter(|_| is_here),
        call: own_call().filter(|_| is_here),
    };
    let params = RunAutomationParams {
        channel: AUTOMATIONS.into(),
        automation: entry.resource.clone(),
        request_id: Uuid::now_v7().to_string(),
        meta: to_meta(&wish),
    };
    let begun: RunAutomationResult = link.request("runAutomation", params).await?;
    // Before the session has the prompt, a command may look first.
    let has_begun = |mirror: &Mirror| {
        let entries = &mirror.automations.as_ref()?.entries;
        let runs = entries.iter().filter(|it| it.resource == entry.resource);
        let mut runs = runs.flat_map(|it| &it.runs);
        let Some(run) = runs.find(|run| run.resource == begun.resource) else {
            return Some(Err("This automation isn't there any more."));
        };
        let is_over = ended_at(run).is_some();
        let has_begun = run.primary_session.is_some() || RunExtra::of(run).waits.is_some();
        (has_begun || is_over).then(|| Ok(run.clone()))
    };
    let run = link.until(has_begun).await??;
    let extra = RunExtra::of(&run);
    if let AutomationRunLifecycle::Failed(failed) = &run.lifecycle
        && run.primary_session.is_none()
    {
        return Err(failed.error.message.clone());
    }
    let place = DefinitionExtra::of(&entry.definition).session;
    let session = run.primary_session.clone().or(place);
    let talk = Talk::new(&session.ok_or("The run is over already.")?);
    let waits = extra.waits.filter(|it| match it {
        // An agent would wait for the end of its own turn, and that never comes.
        Waits::Turn => is_agent(),
        // It has begun, and there's something to see already.
        Waits::Command => false,
        Waits::Trouble => true,
    });
    if no_wait || waits.is_some() {
        match (waits, json) {
            (_, true) => print_json(&run),
            (None, false) => line(talk.id()),
            (Some(Waits::Turn), false) => line(&format!(
                "It comes after what the agent of the session {} is doing now. If that's you, end your \
                 turn.",
                short_id(talk.id())
            )),
            (Some(waits), false) => {
                let show = format!("{} show {}", link.program(), short_id(talk.id()));
                line(&format!("{} {show}", waits.words()));
            }
        }
        return Ok(DONE);
    }
    link.open(&talk, 1).await?;
    let turn = extra.turn;
    let code = follow_turn(link, &talk, Some(&turn), false, Progress::of(&turn), json).await?;
    if matches!(code, DONE | FAILED | STOPPED) {
        // The automation hears of it after the others. Whoever lets it run again right after this shouldn't be told that
        // it's still at work.
        let has_settled = |mirror: &Mirror| {
            let entries = &mirror.automations.as_ref()?.entries;
            let mut runs = entries.iter().flat_map(|it| &it.runs);
            let run = runs.find(|run| run.resource == begun.resource);
            let is_at_work = |it: &AutomationRunSummary| {
                ended_at(it).is_none() && RunExtra::of(it).waits.is_none()
            };
            (!run.is_some_and(is_at_work)).then_some(())
        };
        let _ = timeout(LONGEST_END, link.until(has_settled)).await;
    }
    Ok(code)
}

/// What has come of a change. If its place is new, `is_here` says whether that's the session of the
/// agent that runs this. It doesn't know what others call that.
fn say(link: &Link, changed: &ChangedAutomation, is_here: Option<bool>, json: bool) {
    match (&changed.automation, json) {
        (_, true) => print_json(changed),
        (Some(entry), false) => {
            let printed = changed.printed.as_deref();
            show(&describe_change(link, entry, printed, &now_of_user()));
            match is_here {
                Some(true) => line("  Goes on in this session"),
                Some(false) => line(&describe_place(link, entry)),
                None => {}
            }
        }
        (None, false) => {}
    }
}

fn describe_change(
    link: &Link,
    entry: &AutomationEntry,
    printed: Option<&str>,
    now: &Zoned,
) -> Vec<String> {
    let once = !repeats(&entry.definition);
    let allows_all = EntryExtra::of(entry).allows_all == Some(true);
    let allowed = allows_all.then_some(Allowed::InRuns);
    let mut lines = describe_short(link, entry, allowed.as_ref(), now);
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

fn describe_all(
    link: &Link,
    entries: &[AutomationEntry],
    allowed: &HashMap<String, Allowed>,
    now: &Zoned,
) -> Vec<String> {
    if entries.is_empty() {
        return vec![format!(
            "There are no automations yet. Tell an agent what you want, such as \"Look at the new \
             issues every weekday at 9\". `{} automation add --help` says how to do it yourself.",
            link.program()
        )];
    }
    let entries = in_order(entries).into_iter();
    entries
        .flat_map(|entry| {
            let allowed = allowed.get(&entry.resource);
            describe_short(link, entry, allowed, now)
        })
        .collect()
}

fn next_run(entry: &AutomationEntry) -> Option<Timestamp> {
    entry.next_run_at.as_ref()?.parse().ok()
}

/// The name, when it runs, and how it's doing. `allowed` says where nothing asks the user.
fn describe_short(
    link: &Link,
    entry: &AutomationEntry,
    allowed: Option<&Allowed>,
    now: &Zoned,
) -> Vec<String> {
    let program = link.program();
    let when = describe_when(&entry.definition, only_time(entry), now);
    let mut lines = vec![format!("{}: {when}", entry.definition.title)];
    let about = DefinitionExtra::of(&entry.definition);
    if let Some(look) = &about.look {
        lines.push(format!("  Looks first: {}", in_one_line(look)));
    }
    // An agent doesn't know which clock its user looks at.
    let zone = match is_agent() {
        true => format!(" ({})", when::name_of(now.time_zone())),
        false => String::new(),
    };
    let next = next_run(entry);
    let next = next.map(|next| format!("Next: {}{zone}.", when::moment(next, now)));
    lines.push(match standing(entry) {
        Standing::Stopped(problem) => format!("  ! It has stopped. {problem}"),
        Standing::Works(run) => {
            let waits = RunExtra::of(run).waits.map(Waits::words);
            let session = run.primary_session.as_ref();
            let session = session.or(about.session.as_ref().filter(|_| waits.is_some()));
            let show = session.map(|it| format!("{program} show {}", short_name(it)));
            match (waits, show) {
                (Some(waits), show) => format!("  {waits} {}", show.unwrap_or_default()),
                (None, Some(show)) => format!("  It's at work: {show}"),
                (None, None) => "  It's about to start.".into(),
            }
        }
        Standing::AtLimit(of) => {
            let why = match of {
                Some(name) => {
                    format!("It shares the limit of \"{name}\", and that's used up for today.")
                }
                None => "It has used up what it may use today.".into(),
            };
            format!("  ! {why} {}", next.unwrap_or_default())
        }
        Standing::Paused if is_over(entry, now.timestamp()) => format!("  Paused. {IS_OVER}"),
        Standing::Paused => "  Paused.".into(),
        Standing::Waits => format!("  {}", next.unwrap_or_default()),
    });
    if let Some(way_out) = way_out(link, entry) {
        lines.push(match standing(entry) {
            // It has said why already.
            Standing::Stopped(_) => format!("    {way_out}"),
            _ => format!("  ! {DELETED} {way_out}"),
        });
    }
    if let Some(allowed) = allowed {
        let place = match allowed {
            Allowed::FromNextRun => "from its next run on",
            Allowed::InThisRun(_) => "in the run that's at work",
            _ if repeats(&entry.definition) => "in its runs",
            _ => "in its run",
        };
        let name = match allowed {
            Allowed::InSession(session) | Allowed::InThisRun(session) => short_name(session),
            _ => format!("\"{}\"", entry.definition.title),
        };
        lines.push(format!(
            "  ! Nothing asks you {place}. `{program} allow-all off {name}` changes that."
        ));
    }
    if let Some(run) = entry.runs.iter().find(|run| ended_at(run).is_some()) {
        lines.push(format!("  Last run: {}", describe_run(run)));
    }
    lines.retain(|line| !line.trim().is_empty());
    lines
}

/// The command that helps if the session is gone where it goes on. Until then, it can only fail.
fn way_out(link: &Link, entry: &AutomationEntry) -> Option<String> {
    let lost = EntryExtra::of(entry).lost_session?;
    let folder = lost.folder.as_ref().map(|uri| link.path(uri));
    let folder = folder.unwrap_or_else(|| "FOLDER".into());
    let (program, name) = (link.program(), &entry.definition.title);
    let (option, place) = match (lost.is_chat, repeats(&entry.definition)) {
        (true, true) => ("--chat".into(), "new chats"),
        (true, false) => ("--chat".into(), "a new chat"),
        (false, true) => (format!("--folder \"{folder}\""), "new sessions"),
        (false, false) => (format!("--folder \"{folder}\""), "a new session"),
    };
    let effect = match is_paused(entry) {
        true => format!("gives it {place}"),
        false => format!("lets it go on in {place}"),
    };
    Some(format!(
        "`{program} automation change \"{name}\" {option}` {effect}."
    ))
}

fn has_place(link: &Link, entry: &AutomationEntry) -> Result<()> {
    match way_out(link, entry) {
        Some(way_out) => Err(format!("{DELETED} {way_out}")),
        None => Ok(()),
    }
}

/// Deletes a session, and these folders together with it. What goes on in there loses its place with it, so this returns
/// what the user has to know about that.
pub async fn delete_session(
    link: &mut Link,
    talk: &Talk,
    with_folders: &[Uri],
) -> Result<Vec<String>> {
    let all = all_soon(link).await;
    let lost = going_on_in(&all, &talk.session, Timestamp::now());
    let lost: Vec<String> = lost.map(|it| it.definition.title.clone()).collect();
    link.delete(talk, with_folders).await?;
    let program = link.program();
    let say = |name| {
        format!(
            "! The automation \"{name}\" went on in there. `{program} automation show \"{name}\"` says how \
             it can still do so."
        )
    };
    Ok(lost.into_iter().map(say).collect())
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
    let extra = RunExtra::of(run);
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
fn describe_place(link: &Link, entry: &AutomationEntry) -> String {
    let definition = &entry.definition;
    if let Some(session) = DefinitionExtra::of(definition).session {
        return format!("  Goes on in the session {}", short_name(&session));
    }
    let folders = definition.session.working_directories.iter().flatten();
    let folder = folders.map(|uri| link.path(uri)).next();
    let model = definition.session.model.as_ref();
    let model = model.map(|model| format!(", with {}", model.id));
    let sources = &link.host().sources;
    let any_model = || {
        let from = match EntryExtra::of(entry).source {
            _ if sources.is_empty() => return None,
            None => COPILOT,
            Some(id) => &sources.iter().find(|source| source.id == id)?.name,
        };
        Some(format!(", with a model from {from}"))
    };
    let each_time = match repeats(definition) {
        true => " each time",
        false => "",
    };
    let what = match folder {
        Some(folder) => format!("session{each_time}, in {folder}"),
        None => format!("chat{each_time}, without a project"),
    };
    let model = model.or_else(any_model).unwrap_or_default();
    format!("  A new {what}{model}")
}

/// Everything about one.
fn describe_one(
    link: &Link,
    entry: &AutomationEntry,
    allowed: Option<&Allowed>,
    now: &Zoned,
) -> Vec<String> {
    let definition = &entry.definition;
    let extra = EntryExtra::of(entry);
    let about = DefinitionExtra::of(definition);
    let program = link.program();
    let mut lines = describe_short(link, entry, allowed, now);
    lines.retain(|line| !line.starts_with("  Last run"));
    if extra.lost_session.is_none() {
        lines.push(describe_place(link, entry));
    }
    let cost = |cost: &Option<_>| {
        let cost: Option<&Cost> = cost.as_ref();
        cost.map_or_else(|| "nothing".into(), Cost::words)
    };
    // For a single run, a day's worth says nothing.
    let matters = repeats(definition) || extra.has_used_up(about.limit);
    let limit = match (&extra.paid_by, about.limit) {
        (Some(name), _) => format!(", and it shares the limit of \"{name}\""),
        (None, Some(_)) if !matters => String::new(),
        (None, Some(limit)) => {
            let source = match &definition.session.model {
                Some(model) => source_of(&link.host().sources, &model.id),
                None => extra.source.as_deref(),
            };
            let limit = match &extra.cost_of_month {
                Some(month) => month.as_limit(limit),
                None => Cost::limit(limit, source.is_some()),
            };
            format!(", at most {limit} a day")
        }
        (None, None) => ", without a limit".into(),
    };
    lines.push(format!(
        "  It has cost {} today and {} in the last 30 days{limit}",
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
        const PARTS: [&[&str]; 34] = [
            &["--chat"],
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
