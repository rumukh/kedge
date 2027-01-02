//! Single commands, for people in a hurry and for scripts.

use std::{
    collections::HashSet,
    env,
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use ahp_types::state::{MessageAttachment, ResponsePart, Turn, TurnState};
use sepulkit_link::{
    changes::{Undid, Undo},
    client::Event,
    devices::Rights,
    extension,
    extensions::{ExtensionChange, PLAIN_SECRETS, PublishResult},
    place::Place,
};
use sepulkit_supervisor::{client, message::ToSupervisor};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::{
    task::{JoinHandle, spawn_blocking},
    time::{sleep, timeout},
};
use uuid::Uuid;

use crate::{
    allow_all,
    args::{Allow, Command, ExtensionCommand, How, Origin, QueueChange, Switch},
    attach, automations,
    calls::{self, Output},
    changes, choices, devices, editor,
    extensions::{self, asked_by},
    families::{self, Chosen},
    find,
    images::{self, Image},
    link::{Link, NOT_ALL, Result, Sessions, Talk, is_quotable, is_word},
    running,
    said::{self, Turns},
    screen::{self, Page, Script, Silent, has_user, print},
    sources,
    transcript::{Input, Progress, Question, Screen, gap, question, show_turn},
    versions::{describe_end, describe_running},
    work::{self, Answer, End, Prompt},
};

pub const NO_KEYRING: &str = "This computer has no keyring for the token. Sepulkit can only save it \
                              as plain text, in a file that nobody but you can read.";

pub const DONE: u8 = 0;
pub const NOT_DONE: u8 = 1;
pub const NEEDS_APPROVAL: u8 = 3;
pub const FAILED: u8 = 4;
pub const STOPPED: u8 = 5;
pub const WAITING: u8 = 6;
pub const INTERRUPTED: u8 = 130;

/// Commands that are running have some time to stop.
const LONGEST_END: Duration = Duration::from_secs(60);

/// How long the supervisor may take to answer, and to end after its host.
const LONGEST_ANSWER: Duration = Duration::from_secs(5);

/// Whoever answers this soon after a question has appeared can't have read it. Maybe they were
/// just writing something else.
pub const TOO_SOON: Duration = Duration::from_millis(800);

pub async fn run(link: &mut Link, command: Command, json: bool) -> Result<u8> {
    match command {
        Command::List {
            limit,
            archived,
            from,
        } => {
            // A person sees at once what there is. A script may not notice that something is missing.
            let sessions = match json && from != Some(Origin::Sepulkit) {
                true => link.complete_list().await?,
                false => link.list().await?,
            };
            let is_complete = !sessions.is_looking || from == Some(Origin::Sepulkit);
            let mut list = sessions.items;
            list.retain(|it| from.is_none_or(|from| work::is_from(it, from)));
            let all: HashSet<_> = list.iter().map(|it| it.resource.clone()).collect();
            if !archived && limit.is_none() && !json {
                list = families::without_archived(list);
            } else if !archived {
                list.retain(|it| !work::is_archived(it));
            }
            let hidden = all.len() - list.len();
            list.truncate(limit.unwrap_or(usize::MAX));
            if json {
                let list = list.iter().map(|it| {
                    let mut shown = json!(it);
                    shown["allowsAll"] = work::allows_all(link, it).into();
                    shown
                });
                print_json(&list.collect::<Vec<_>>());
                return match is_complete {
                    true => Ok(DONE),
                    false => Err(NOT_ALL.into()),
                };
            }
            let all = is_complete.then_some(&all);
            let lines = families::describe_list(link, list, all);
            lines.iter().for_each(|it| line(it));
            if !is_complete {
                Script.note(NOT_ALL);
            }
            if hidden > 0 && limit.is_none() {
                Script.note(&format!(
                    "Not shown because they're archived: {hidden}. `--archived` shows them."
                ));
            }
        }
        Command::New {
            folder,
            how,
            prompt,
        } => {
            let folder = work::folder(link, folder.as_deref()).await?;
            return begin(link, Some(&folder), how, &prompt, json).await;
        }
        Command::Chat { how, prompt } => return begin(link, None, how, &prompt, json).await,
        Command::Prompt {
            session,
            steer,
            how,
            prompt,
        } => {
            let attachments = attach::read(&how.attach).await?;
            let talk = work::find_session(link, &session).await?;
            if how.allow_all {
                allow_all::change_in(link, &talk, Some(true)).await?;
            }
            return prompt_and_wait(link, &talk, &prompt, attachments, steer, how, json).await;
        }
        Command::Wait {
            session,
            prompt,
            yes,
        } => {
            let talk = open(link, &session).await?;
            let mut progress = prompt.as_deref().map(Progress::of).unwrap_or_default();
            progress.skip(link.chat(&talk)?);
            return follow(link, &talk, prompt.as_deref(), yes, progress, json).await;
        }
        Command::Find {
            words,
            limit,
            within,
            everywhere: _,
        } => find::run(link, &words.join(" "), limit, within.as_deref(), json).await?,
        Command::Show {
            session,
            turns,
            all,
            agent,
            turn,
        } => {
            let mut talk = work::find_session(link, &session).await?;
            let count = u32::try_from(turns).unwrap_or(u32::MAX).max(1);
            link.open(&talk, count).await?;
            link.wait_for_import(&talk).await?;
            if let Some(agent) = agent {
                talk = work::find_agent(link, &talk, &agent)?;
                link.open_chat(&talk, count).await?;
            }
            if let Some(turn) = turn {
                let turn = work::find_turn(link, &talk, &turn).await?;
                return show_one(&turn, json);
            }
            while (all || link.chat(&talk)?.turns.len() < turns) && link.load_more(&talk).await? {}
            show(link, &talk, if all { usize::MAX } else { turns }, json)?;
        }
        Command::Agents { session } => {
            let talk = open(link, &session).await?;
            let agents = work::agents(link, &talk)?;
            match json {
                true => print_json(&agents),
                false => work::describe_agents(agents).iter().for_each(|it| line(it)),
            }
        }
        Command::Output {
            session,
            call,
            list,
            only_call,
        } => {
            // An agent doesn't have to name its own session. On other devices, it has none.
            let own = work::own_session().filter(|_| link.there().is_none());
            match (session, own.map(|own| Talk::new(&own))) {
                (None, Some(own)) => list_calls(link, &own, json).await?,
                (Some(id), Some(own)) if call.is_none() && !list && calls::is_end_of_id(&id) => {
                    own_output(link, &own, &id, only_call, json).await?;
                }
                (session, _) => {
                    // This asks which one if there's no name.
                    let talk = open(link, &session.unwrap_or_default()).await?;
                    if list {
                        list_calls(link, &talk, json).await?;
                    } else {
                        let output = calls::output(link, &talk, call.as_deref()).await?;
                        show_output(link, &talk, &output, only_call, json)?;
                    }
                }
            }
        }
        Command::Said { session, turns } => {
            let own = work::own_session().filter(|_| link.there().is_none());
            let own = own.map(|own| Talk::new(&own));
            let only = match &turns {
                None => session.as_deref().and_then(Turns::read),
                Some(_) => None,
            };
            match (session, own, only) {
                (None, Some(own), _) => print_prompts(link, &own, None, json).await?,
                // It could also mean another session.
                (Some(id), Some(own), Some(turns)) => {
                    let problem = match print_prompts(link, &own, Some(&turns), json).await {
                        Ok(()) => return Ok(0),
                        Err(problem) => problem,
                    };
                    let talk = open(link, &id).await;
                    let talk = talk.map_err(|other| format!("{problem}\n{other}"))?;
                    print_prompts(link, &talk, None, json).await?;
                }
                (session, ..) => {
                    let talk = open(link, &session.unwrap_or_default()).await?;
                    let read = |turns: String| {
                        let problem = format!("\"{turns}\" isn't the end of an ID.");
                        Turns::read(&turns).ok_or(problem)
                    };
                    let turns = turns.map(read).transpose()?;
                    print_prompts(link, &talk, turns.as_ref(), json).await?;
                }
            }
        }
        Command::Changes {
            session,
            undo,
            redo,
            sure,
            ..
        } if !undo.is_empty() || !redo.is_empty() => {
            let own = work::own_talk(link).await?;
            let talk = match (session, &own) {
                (None, Some(own)) => own.clone(),
                (session, _) => work::find_session(link, &session.unwrap_or_default()).await?,
            };
            let is_own = own.is_some_and(|own| own == talk);
            if work::is_agent() && !is_own {
                return Err(
                    "That's the work of another agent. Only that one can take it back, or the user."
                        .into(),
                );
            }
            let call = work::own_call().filter(|_| is_own);
            let puts_back = !redo.is_empty();
            let wish = Undo {
                channel: talk.session,
                puts_back,
                is_sure: sure,
                call: call.map(|call| call.to_string()),
                ..Undo::default()
            };
            let files = if puts_back { redo } else { undo };
            return take_back(link, &wish, &files, json).await;
        }
        Command::Changes {
            session, all, diff, ..
        } => {
            let own = work::own_session().filter(|_| link.there().is_none());
            let (talk, call) = match (session, own) {
                // Otherwise, everybody would wait for the end of this call.
                (None, Some(own)) => (Talk::new(&own), work::own_call()),
                (session, _) => {
                    let session = session.unwrap_or_default();
                    (work::find_session(link, &session).await?, None)
                }
            };
            let call = call.map(|call| call.to_string());
            let mut list = changes::list(link, &talk, all, call.as_deref()).await?;
            if diff {
                changes::add_differences(link, &mut list).await?;
            }
            match json {
                true => print_json(&list),
                false => print(&list.to_text(diff)),
            }
        }
        Command::Image { session, image, to } => {
            let own = match image.is_none() && images::is_start_of_id(&session) {
                true => work::own_talk(link).await?,
                false => None,
            };
            let image = match own {
                Some(own) => own_image(link, &own, &session).await?,
                None => {
                    let talk = open(link, &session).await?;
                    images::find(link, &talk, image.as_deref()).await?
                }
            };
            // An agent only wants to read it. In the project, nobody would clean it up.
            let to = to.or_else(|| work::is_agent().then(env::temp_dir));
            let path = images::save(link, &image, to.as_deref()).await?;
            match json {
                true => print_json(&json!({ "path": path })),
                false => line(&path.display().to_string()),
            }
            if work::is_agent() && !json {
                Script.note("To see it, read this file.");
            }
        }
        Command::Question { session } => {
            let talk = open(link, &session).await?;
            link.complete_question(&talk).await?;
            let question = question(link.chat(&talk)?);
            match question {
                Some(question) if json => print_json(&as_json(&question)),
                Some(question) => {
                    question.describe_all().iter().for_each(|it| line(it));
                    question.describe_reason().iter().for_each(|it| line(it));
                    line(&how_to_answer(link, &talk, &question));
                }
                None => return Err(NO_QUESTION.into()),
            }
        }
        Command::Approve { session, call } => {
            let talk = open(link, &session).await?;
            return decide(link, &talk, call.as_deref(), Ok(()), json).await;
        }
        Command::Deny {
            session,
            call,
            reason,
        } => {
            let talk = open(link, &session).await?;
            let reason = Some(reason.join(" ")).filter(|reason| !reason.is_empty());
            return decide(link, &talk, call.as_deref(), Err(reason), json).await;
        }
        Command::Stop { session } => {
            let talk = open(link, &session).await?;
            work::stop(link, &talk).await?;
            let mut nothing = Silent;
            let mut progress = Progress::default();
            let turn = link.chat(&talk)?.active_turn.as_ref();
            if let Some(turn) = turn.map(|turn| turn.id.clone()) {
                let turn = Some(turn.as_str());
                work::wait(link, &talk, turn, false, &mut progress, &mut nothing).await?;
            }
            let (program, session) = (link.program(), calls::in_command(&talk));
            let how = format!("`{program} running {session} --stop all`");
            let rest = running::describe_rest(&running::of(link, &talk), &how);
            rest.iter().for_each(|it| Script.note(it));
        }
        Command::Running {
            session,
            stop,
            wait,
        } => {
            let own = work::own_talk(link).await?;
            let only = match &session {
                Some(session) => Some(work::find_session(link, session).await?),
                None => own.clone(),
            };
            let all = running::list(link, only.as_ref()).await?;
            if let Some(name) = stop {
                let (only, own) = (only.as_ref(), own.as_ref());
                let lines = running::stop(link, &all, &name, only, own).await?;
                lines.iter().for_each(|it| line(it));
            } else if let Some(name) = wait {
                line(&running::wait(link, &all, &name).await?);
            } else if json {
                print_json(&running::as_json(link, &all));
            } else {
                let lines = running::describe(link, &all, only.is_none());
                lines.iter().for_each(|it| line(it));
                if all.is_empty() {
                    Script.note(running::NOTHING);
                }
                let servers = running::build_servers(link, only.as_ref(), false).await?;
                servers.iter().for_each(|it| Script.note(it));
            }
        }
        Command::Resume { session } => {
            let talk = open(link, &session).await?;
            let mut progress = Progress::default();
            progress.skip(link.chat(&talk)?);
            let turn = work::resume(link, &talk).await?;
            return follow(link, &talk, Some(&turn), false, progress, json).await;
        }
        Command::Queue { session, change } => {
            let talk = open(link, &session).await?;
            match change {
                None => {}
                Some(QueueChange::Start { prompt }) => {
                    work::start_waiting(link, &talk, &prompt).await?;
                }
                Some(QueueChange::Remove { prompt }) => {
                    work::remove_waiting(link, &talk, &prompt).await?;
                }
                Some(QueueChange::Order { prompts }) => {
                    work::order_waiting(link, &talk, &prompts).await?;
                }
            }
            let chat = link.chat(&talk)?;
            match json {
                true => print_json(&work::waiting(chat)),
                false => work::describe_waiting(chat).iter().for_each(|it| line(it)),
            }
        }
        Command::Source { what } => return sources::run(link, what, json).await,
        Command::Model {
            model,
            session,
            all,
        } => {
            let talk = match session {
                Some(session) => Some(open(link, &session).await?),
                None => None,
            };
            work::wait_for_models(link, &mut Script).await?;
            if let Some(model) = model {
                work::use_model(link, talk.as_ref(), &model).await?;
            }
            let current = work::current_model(link, talk.as_ref());
            let models = match all {
                true => work::all_models(link, "").await?,
                false => link.models().to_vec(),
            };
            match json {
                true => print_json(&json!({
                    "current": current.as_ref().map(|current| &current.id),
                    "config": current.as_ref().and_then(|current| current.config.as_ref()),
                    "models": models,
                })),
                false => {
                    let models = work::describe_models(link, &models, current.as_ref());
                    models.iter().for_each(|it| line(it));
                }
            }
        }
        Command::Rename { session, title } => {
            let talk = work::find_session(link, &session).await?;
            work::rename(link, &talk, &title.join(" ")).await?;
        }
        Command::Archive {
            sessions,
            recursive,
        } => archive(link, &sessions, recursive, true).await?,
        Command::Unarchive {
            sessions,
            recursive,
        } => archive(link, &sessions, recursive, false).await?,
        Command::Move {
            session, folder, ..
        } => {
            let talk = work::find_session(link, &session).await?;
            let folder = work::move_to(link, &talk, folder.as_deref()).await?;
            match json {
                true => print_json(&json!({ "session": talk.id(), "folder": folder })),
                false => line(&work::describe_move(folder.as_deref())),
            }
        }
        Command::Import => {
            let report = match json {
                true => work::import(link, &mut Silent).await?,
                false => work::import(link, &mut Script).await?,
            };
            if json {
                print_json(&report);
                return Ok(DONE);
            }
            let list = link.list().await?.items;
            let lines = work::describe_report(&report, &list);
            lines.iter().for_each(|it| line(it));
        }
        Command::Settings { setting, value } => {
            let what = setting.map(|setting| setting.0);
            if let (Some(what), Some(value)) = (what, value.map(Switch::is_on)) {
                choices::change(link, what, value).await?;
            }
            // Before its first look for sessions, a host can't say how many there are.
            link.list().await?;
            if json {
                print_json(choices::of(link)?);
                return Ok(DONE);
            }
            let command = format!("{} settings", link.program());
            let lines = choices::describe(link, what, &command)?;
            lines.iter().for_each(|it| line(it));
        }
        Command::Delete {
            sessions,
            recursive,
            yes,
        } => {
            let chosen = Chosen::find(link, &sessions, recursive).await?;
            let along = chosen.files(link).await?;
            let files = along.describe(chosen.is_single());
            if (chosen.has_others() || files.is_some()) && !yes {
                let lines = chosen.describe(link);
                lines.iter().for_each(|it| Script.note(it));
                // A script doesn't get to see the question.
                Script.note(&chosen.before_deleting());
                files.iter().for_each(|it| Script.note(it));
                if !confirm("Go on? [y/N]").await? {
                    return Err("Nothing has changed. With `--yes`, this doesn't ask.".into());
                }
            }
            for talk in chosen.talks() {
                let lost = automations::delete_session(link, &talk, &along.folders).await?;
                lost.iter().for_each(|it| Script.note(it));
            }
            let rest = chosen.about_the_rest();
            rest.iter().for_each(|it| Script.note(it));
        }
        Command::SignIn { plain_text } => sign_in(link, plain_text).await?,
        Command::SignOut => {
            let state = work::sign_out(link).await?;
            match json {
                true => print_json(&json!({ "signIn": link.host().sign_in })),
                false => line(&state),
            }
        }
        Command::Extension { what } => return extension_command(link, what, json).await,
        Command::Automation { what } => return automations::run(link, what, json).await,
        Command::Trust { folder } => trust(link, folder, true, json).await?,
        Command::Untrust { folder } => trust(link, folder, false, json).await?,
        Command::AllowAll { wish, session } => {
            allow_all(link, wish.map(Allow::is_on), session.as_deref(), json).await?;
        }
        Command::Devices { change: None } => devices::list(link, json).await?,
        Command::Devices {
            change: Some(change),
        } => devices::change(link, change, json).await?,
        Command::Status => status(link, json).await?,
        // These are handled before this.
        Command::Autostart { .. }
        | Command::Browser { .. }
        | Command::Open { .. }
        | Command::Pair { .. }
        | Command::Service { .. }
        | Command::Handover(_)
        | Command::Install(_)
        | Command::Saved { .. }
        | Command::Uninstall(_)
        | Command::Update(_)
        | Command::Versions { .. }
        | Command::Web { .. }
        | Command::Ask { .. }
        | Command::StopHost => {}
    }
    Ok(DONE)
}

/// Starts a session in this folder, or a chat.
async fn begin(
    link: &mut Link,
    folder: Option<&str>,
    how: How,
    prompt: &[String],
    json: bool,
) -> Result<u8> {
    if how.allow_all {
        allow_all::check(link)?;
    }
    // If one is missing, there shouldn't be an empty session afterwards.
    let attachments = attach::read(&how.attach).await?;
    let talk = work::create(link, folder, how.id.as_deref()).await?;
    if how.allow_all {
        allow_all::change(link, &talk.session, Some(true)).await?;
    }
    if prompt.is_empty() {
        if let Some(model) = &how.model {
            work::use_model(link, Some(&talk), model).await?;
        }
        match json {
            true => print_json(&json!({ "session": talk.id() })),
            false => line(talk.id()),
        }
        return Ok(DONE);
    }
    if !json {
        Script.note(&format!("Session {}", talk.id()));
        link.open(&talk, 1).await?;
        if let Some(warning) = work::describe_trust(link, &talk) {
            let program = link.program();
            let folder = folder.map(|folder| link.path(folder)).unwrap_or_default();
            let folder = match link.there() {
                Some(_) if is_quotable(&folder) => format!(" \"{folder}\""),
                Some(_) => " FOLDER".into(),
                None => String::new(),
            };
            Script.note(&format!(
                "{warning} `{program} trust{folder}` changes that."
            ));
        }
        let problems = work::describe_problems(link, &talk);
        problems.iter().for_each(|line| Script.note(line));
    }
    prompt_and_wait(link, &talk, prompt, attachments, false, how, json).await
}

async fn archive(
    link: &mut Link,
    names: &[String],
    recursive: bool,
    is_archived: bool,
) -> Result<()> {
    let chosen = Chosen::find(link, names, recursive).await?;
    for talk in chosen.keep_if_archived(!is_archived).talks() {
        work::archive(link, &talk, is_archived).await?;
    }
    Ok(())
}

// Extensions.

async fn extension_command(
    link: &mut Link,
    what: Option<ExtensionCommand>,
    json: bool,
) -> Result<u8> {
    let show = |lines: Vec<String>| lines.iter().for_each(|it| line(it));
    let Some(what) = what else {
        let program = link.program();
        let all = extensions::follow(link).await?;
        match json {
            true => print_json(all),
            false => show(extensions::describe_all(all, &program)),
        }
        return Ok(DONE);
    };
    let change = match &what {
        ExtensionCommand::Back { extension, number } => {
            let change = number.map_or(ExtensionChange::Undo, ExtensionChange::Version);
            Some((extension, change))
        }
        ExtensionCommand::Off { extension } => Some((extension, ExtensionChange::TurnOff)),
        ExtensionCommand::On { extension } => Some((extension, ExtensionChange::TurnOn)),
        ExtensionCommand::Remove { extension } => Some((extension, ExtensionChange::Remove)),
        _ => None,
    };
    if let Some((extension, change)) = change {
        extensions::find(link, extension).await?;
        let done = extensions::change(link, extension, change).await?;
        match json {
            true => print_json(&extensions::follow(link).await?.get(extension)),
            false => line(&done),
        }
        return Ok(DONE);
    }
    match what {
        ExtensionCommand::Show { extension } => {
            let listed = extensions::find(link, &extension).await?;
            match json {
                true => print_json(&listed),
                false => show(extensions::describe_one(&listed, &link.program())),
            }
        }
        ExtensionCommand::Versions { extension } => {
            let current = extensions::find(link, &extension).await?.version;
            let versions = extensions::versions(link, &extension).await?;
            match json {
                true => print_json(&versions),
                false => show(extensions::describe_versions(&versions, current)),
            }
        }
        ExtensionCommand::Diff { extension, number } => {
            let diff = extensions::diff(link, &extension, number).await?;
            match json {
                true => print_json(&json!({ "diff": diff })),
                false => print(&diff),
            }
        }
        ExtensionCommand::Source { extension, number } => {
            let source = extensions::source(link, &extension, number).await?;
            match json {
                true => print_json(&json!({ "source": source })),
                false => print(&source),
            }
        }
        ExtensionCommand::Log { extension } => {
            let lines = extensions::log(link, &extension).await?;
            match json {
                true => print_json(&lines),
                false => show(lines),
            }
        }
        ExtensionCommand::Add { file, change, yes } => {
            return add_extension(link, &file, change, yes, json).await;
        }
        ExtensionCommand::Secret {
            extension,
            secret,
            forget,
        } => {
            let (receiver, is_plain) = extensions::receiver_of(link, &extension, &secret).await?;
            if is_plain && !forget && has_user() {
                screen::note(PLAIN_SECRETS);
            }
            let value = match forget {
                true => None,
                false => Some(read_secret(&format!("{secret} for {receiver}")).await?),
            };
            extensions::set_secret(link, &extension, &secret, receiver, value).await?;
        }
        ExtensionCommand::Panel {
            panel,
            session,
            action,
            yes,
        } => {
            let talk = work::find_session(link, &session).await?;
            let mut state = extensions::open_panel(link, &talk, &panel).await?;
            for event in extensions::events_of(&action, &state)? {
                let mut confirmed = None;
                state = loop {
                    let event = event.clone();
                    let used = extensions::use_panel(link, &talk, &panel, event, confirmed);
                    match used.await? {
                        Ok(state) => break state,
                        Err(asked) if yes || may_go_on(&asked_by(&panel, &asked), json).await? => {
                            confirmed = Some(asked);
                        }
                        Err(_) => return Ok(NEEDS_APPROVAL),
                    }
                };
            }
            match json {
                true => print_json(&state),
                false => show(extensions::describe_panel(&state)),
            }
        }
        ExtensionCommand::Run {
            command,
            session,
            text,
            yes,
        } => {
            let talk = work::find_session(link, &session).await?;
            let text = text.join(" ");
            let mut confirmed = None;
            let done = loop {
                let done = extensions::run_command(link, &talk, &command, &text, confirmed);
                match done.await? {
                    Ok(done) => break done,
                    Err(asked) if yes || may_go_on(&asked_by(&command, &asked), json).await? => {
                        confirmed = Some(asked);
                    }
                    Err(_) => return Ok(NEEDS_APPROVAL),
                }
            };
            match json {
                true => print_json(&json!({ "text": done })),
                false => done.iter().for_each(|it| line(it)),
            }
        }
        // They were handled before.
        ExtensionCommand::Back { .. }
        | ExtensionCommand::Off { .. }
        | ExtensionCommand::On { .. }
        | ExtensionCommand::Remove { .. } => {}
    }
    Ok(DONE)
}

/// Takes back what the agent has done in these files, one after the other, or puts it back again.
async fn take_back(link: &mut Link, wish: &Undo, files: &[String], json: bool) -> Result<u8> {
    let (mut all, mut code) = (Vec::new(), DONE);
    for file in files {
        let mut wish = changes::about(wish, file)?;
        let mut done = changes::undo(link, &wish).await?;
        if let Undid::Asks { text } = &done
            && !json
            && has_user()
        {
            screen::note(text);
            if !confirm("Take it back all the same? y or n:").await? {
                code = code.max(NOT_DONE);
                continue;
            }
            wish.is_sure = true;
            done = changes::undo(link, &wish).await?;
        }
        code = code.max(match &done {
            Undid::Done { .. } => DONE,
            Undid::Asks { .. } => NEEDS_APPROVAL,
            Undid::Stopped { .. } => NOT_DONE,
        });
        if json {
            all.push(json!({ "file": file, "result": done }));
            continue;
        }
        match &done {
            Undid::Done { text, .. } if wish.puts_back => line(text),
            Undid::Done { text, .. } => line(&format!("{text} `--redo` puts it back.")),
            Undid::Asks { text } if work::is_agent() => screen::note(&format!(
                "{text} Only the user can say whether that's fine. With `--sure`, this asks them."
            )),
            Undid::Asks { text } => {
                screen::note(&format!("{text} `--sure` takes it back all the same."))
            }
            Undid::Stopped { text, .. } => screen::note(text),
        }
    }
    if json {
        print_json(&all);
    }
    Ok(code)
}

/// Asks the user, if there's one. Otherwise it says how a script can say yes.
async fn may_go_on(question: &str, json: bool) -> Result<bool> {
    if json {
        print_json(&json!({ "question": question }));
        return Ok(false);
    }
    screen::note(question);
    if !has_user() {
        screen::note("`--yes` says yes to that.");
        return Ok(false);
    }
    confirm("Go on? y or n:").await
}

async fn add_extension(
    link: &mut Link,
    file: &Path,
    change: String,
    yes: bool,
    json: bool,
) -> Result<u8> {
    let mut publishing = extensions::Publishing::new(file, change)?;
    loop {
        let result = publishing.go_on(link).await?;
        let question = match &result {
            PublishResult::Question(question) => {
                // The question comes last, so that nobody has to look for it.
                let diff = question.diff.as_deref().unwrap_or_default();
                format!("{diff}{}", question.text())
            }
            PublishResult::Conflict { extension, newest } => {
                match extensions::describe_conflict(link, extension, *newest).await? {
                    Some(question) => question,
                    None => {
                        publishing.accept(&result);
                        continue;
                    }
                }
            }
            PublishResult::Published { extension, version } => {
                match json {
                    true => print_json(&result),
                    false => line(&format!("Version {version} of {extension} is live.")),
                }
                return Ok(DONE);
            }
            PublishResult::Problems { problems } => {
                if json {
                    print_json(&result);
                    return Ok(1);
                }
                return Err(format!("It isn't live.\n\n{}", problems.join("\n\n")));
            }
        };
        if !yes {
            if json {
                print_json(&result);
                return Ok(NEEDS_APPROVAL);
            }
            if !may_go_on(&question, false).await? {
                return Ok(NEEDS_APPROVAL);
            }
        }
        publishing.accept(&result);
    }
}

/// The user enters it without anyone seeing it.
pub async fn read_secret(name: &str) -> Result<String> {
    let prompt = format!("{name} (it isn't shown): ");
    let read = spawn_blocking(move || match has_user() {
        true => screen::read_hidden(&prompt).map(Option::unwrap_or_default),
        false => {
            let mut text = String::new();
            io::stdin().read_to_string(&mut text)?;
            Ok(text)
        }
    });
    let secret = read.await.map_err(|error| error.to_string())?;
    let secret = secret.map_err(|error| format!("Can't read it: {error}."))?;
    let secret = secret.trim();
    match secret.is_empty() {
        true => Err("There's nothing to save.".into()),
        false => Ok(secret.to_owned()),
    }
}

/// Returns when the host on another device has ended. Maybe something there starts a new one.
pub async fn stop_host_there(link: &mut Link) -> Result<u8> {
    link.stop_host().await?;
    if link.is_gone() {
        // Its answer got lost. The user already knows that there's no connection, but not why.
        screen::note("The host has ended.");
        return Ok(DONE);
    }
    let start = Instant::now();
    loop {
        match timeout(LONGEST_END.saturating_sub(start.elapsed()), link.next()).await {
            Err(_) => return Err("The host is still running.".into()),
            Ok(Err(_)) => return Ok(DONE),
            Ok(Ok(Some(Event::NoHost(_)))) => return Ok(DONE),
            Ok(Ok(Some(Event::Connected {
                restarted: true, ..
            }))) => {
                screen::note("The host has ended, and a new one has started.");
                return Ok(DONE);
            }
            Ok(Ok(_)) => {}
        }
    }
}

pub fn had_host_here() -> Result<bool> {
    let place = Place::from_env().map_err(|error| error.to_string())?;
    Ok(place.had_host())
}

/// For a device that never had a host. The first one gets GitHub's runtime right away, and that
/// would be a large download only to find nobody.
pub fn nobody_to_sign_out(json: bool) -> u8 {
    match json {
        true => print_json(&json!({ "signIn": extension::SignIn::Unknown })),
        false => line(work::NO_SIGN_IN),
    }
    DONE
}

/// Returns when the host on this device has really ended, and whoever looks after it, so that their
/// programs can be replaced, for example.
pub async fn stop_host_here() -> Result<u8> {
    let place = Place::from_env().map_err(|error| error.to_string())?;
    let is_unused = |patience| {
        let place = place.clone();
        async move {
            let end = spawn_blocking(move || place.wait_until_unused(patience));
            let end = end.await.map_err(|error| error.to_string())?;
            end.map_err(|error| format!("Can't see whether a host is running: {error}."))
        }
    };
    let start = Instant::now();
    let mut has_seen_one = false;
    let mut link = loop {
        if is_unused(Duration::from_millis(100)).await? {
            if !place.has_service() {
                if !has_seen_one {
                    screen::note("No host is running.");
                }
                return Ok(DONE);
            }
            // The supervisor is about to start one, or about to end.
            has_seen_one = true;
            let stop = client::ask(&place.pipe, &ToSupervisor::Stop, LONGEST_ANSWER);
            if stop.await.is_err() && start.elapsed() > LONGEST_END {
                return Err("The supervisor is still running.".into());
            }
            sleep(Duration::from_millis(50)).await;
            continue;
        }
        has_seen_one = true;
        let ask = async {
            // This client mustn't start another one.
            let mut link = Link::connect_here(place.clone(), None).await?;
            link.stop_host().await.map(|()| link)
        };
        match ask.await {
            Ok(link) => break link,
            Err(problem) if start.elapsed() > LONGEST_END => return Err(problem),
            // It has only just started, or it's already about to end.
            Err(_) => {}
        }
    };
    link.is_patient = true;
    let has_ended = async {
        let has_ended = is_unused(LONGEST_END).await?;
        let end = Instant::now();
        // On a server, the next one can already be there.
        while place.has_service() && end.elapsed() < LONGEST_ANSWER {
            sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, String>(has_ended)
    };
    tokio::select! {
        has_ended = has_ended => match has_ended? {
            true => Ok(DONE),
            false => Err("The host is still running.".into()),
        },
        () = link.restart() => {
            screen::note("The host has ended, but another program has started a new one.");
            Ok(DONE)
        }
    }
}

/// Opens a session and waits until all of it is there.
async fn open(link: &mut Link, session: &str) -> Result<Talk> {
    let talk = work::find_session(link, session).await?;
    link.open(&talk, 1).await?;
    link.wait_for_import(&talk).await?;
    Ok(talk)
}

/// `-` stands for the standard input.
pub async fn read_prompt(words: &[String]) -> Result<String> {
    let text = words.join(" ");
    if text != "-" {
        return Ok(text);
    }
    // Somewhere else, so that Ctrl+C still works.
    let read = spawn_blocking(|| {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text).map(|_| text)
    });
    let read = read.await.map_err(|error| error.to_string())?;
    read.map_err(|error| format!("Can't read the prompt: {error}."))
}

/// The next ones only come when these are written. So if nobody reads on, this ends early.
async fn list_calls(link: &mut Link, talk: &Talk, json: bool) -> Result<()> {
    let mut all = Vec::new();
    let mut last = None;
    loop {
        let calls = calls::page(link, talk, last.as_ref()).await?;
        let Some(oldest) = calls.last() else { break };
        last = Some(oldest.clone());
        match json {
            true => all.extend(calls),
            false => print(&calls::describe(&calls)),
        }
    }
    if json {
        print_json(&all);
    } else if last.is_none() {
        Script.note("No call of this session has ended yet.");
    }
    Ok(())
}

/// What was said in these turns, word for word, or a list of everything.
async fn print_prompts(
    link: &mut Link,
    talk: &Talk,
    turns: Option<&Turns>,
    json: bool,
) -> Result<()> {
    let (mut all, mut next) = (Vec::new(), None);
    let (mut are_any, mut are_whole) = (false, true);
    loop {
        let found = said::page(link, talk, turns, next).await?;
        // Nobody knows what another device says. Without this, it could go on forever.
        next = found.next.filter(|_| !found.prompts.is_empty());
        are_any |= !found.prompts.is_empty();
        match turns {
            _ if json => all.extend(found.prompts),
            Some(_) => print(&said::whole(&found.prompts)),
            None => {
                let (list, is_all) = said::list(&found.prompts);
                are_whole &= is_all;
                print(&list);
            }
        }
        if next.is_none() {
            break;
        }
    }
    let (program, session) = (link.program(), calls::in_command(talk));
    if let (Some(turns), false) = (turns, are_any) {
        return Err(format!(
            "This session has no turn \"{turns}\". `{program} said {session}` lists everything that somebody \
             has said."
        ));
    }
    if json {
        print_json(&all);
    } else if !are_any {
        Script.note("Nobody has told the agent of this session anything yet.");
    } else if !are_whole {
        Script.note(&format!(
            "Long ones only have their start here. `{program} said {session} ID` prints all of one."
        ));
    }
    Ok(())
}

/// An agent wants to see a call of its own session again. But it could also mean another session.
async fn own_output(
    link: &mut Link,
    own: &Talk,
    id: &str,
    only_call: bool,
    json: bool,
) -> Result<()> {
    if let Some(output) = calls::find_output(link, own, id).await? {
        return show_output(link, own, &output, only_call, json);
    }
    let problem = format!("This session has no call \"{id}\".");
    let talk = open(link, id).await.map_err(|other| {
        let program = link.program();
        format!("{problem} `{program} output` shows all that have ended.\n{other}")
    })?;
    let output = calls::output(link, &talk, None).await?;
    if !json {
        let session = talk.id();
        Script.note(&format!(
            "{problem} This is the last one of the session {session}."
        ));
    }
    show_output(link, &talk, &output, only_call, json)
}

/// The same for an image. It can also be the ID of the call that has returned it. The list of calls only has that
/// one, and nobody can tell from an ID what it belongs to.
async fn own_image(link: &mut Link, own: &Talk, id: &str) -> Result<Image> {
    link.open(own, 1).await?;
    let call = calls::find_output(link, own, id).await?;
    let image = call.and_then(|output| output.image);
    match images::find(link, own, Some(image.as_deref().unwrap_or(id))).await {
        Ok(image) => Ok(image),
        Err(problem) => {
            let talk = open(link, id).await;
            let talk = talk.map_err(|other| format!("{problem}\n{other}"))?;
            images::find(link, &talk, None).await
        }
    }
}

fn show_output(
    link: &Link,
    talk: &Talk,
    output: &Output,
    only_call: bool,
    json: bool,
) -> Result<()> {
    if only_call {
        let call = output.call.as_deref();
        let call =
            call.ok_or("The host can't say what was called. Maybe it's an older version.")?;
        match json {
            true => print_json(&call),
            false => print(&format!("{}\n", call.trim_end_matches('\n'))),
        }
        return Ok(());
    }
    if json {
        print_json(&output.text);
        return Ok(());
    }
    print(&output.text);
    if let Some(image) = output.image.as_deref().filter(|image| is_word(image)) {
        let (program, session) = (link.program(), calls::in_command(talk));
        Script.note(&format!(
            "`{program} image {session} {image}` saves the image as a file."
        ));
    }
    if let Some(recording) = &output.recording {
        let program = link.program();
        Script.note(&format!(
            "`{program} ask --attach {recording} 'QUESTION'` asks a model about the recording."
        ));
    }
    Ok(())
}

async fn prompt_and_wait(
    link: &mut Link,
    talk: &Talk,
    words: &[String],
    attachments: Vec<MessageAttachment>,
    steers: bool,
    how: How,
    json: bool,
) -> Result<u8> {
    let mut text = read_prompt(words).await?;
    if !attachments.is_empty() {
        text = format!("{text}\n\n{}", attach::names(&attachments));
    }
    link.open(talk, 1).await?;
    link.wait_for_import(talk).await?;
    if !json {
        let folder = format!("`{} move`", link.program());
        let problems = work::describe_missing(link, talk, "`--model`", &folder);
        problems.iter().for_each(|line| Script.note(line));
    }
    let id = how.id.unwrap_or_else(|| Uuid::now_v7().to_string());
    let prompt = Prompt {
        id: id.clone(),
        text,
        attachments,
        model: how.model,
        steers,
    };
    let note = work::send(link, talk, &prompt).await;
    let note = note.map_err(|problem| match link.has_no_host() {
        // The connection may have broken before or after the host has got it.
        true => format!(
            "{problem}\nNobody knows whether the prompt has arrived. If you send it again with \
             --id {id}, it runs once in any case."
        ),
        false => problem,
    })?;
    if how.no_wait {
        match json {
            true => print_json(&json!({ "session": talk.id(), "prompt": id })),
            false => line(&id),
        }
        return Ok(DONE);
    }
    if let Some(note) = note.filter(|_| !json) {
        Script.note(note);
    }
    follow(link, talk, Some(&id), how.yes, Progress::of(&id), json).await
}

pub async fn follow(
    link: &mut Link,
    talk: &Talk,
    turn: Option<&str>,
    approve_all: bool,
    mut progress: Progress,
    json: bool,
) -> Result<u8> {
    let (mut script, mut silent) = (Script, Silent);
    let screen: &mut dyn Screen = if json { &mut silent } else { &mut script };
    let mut user = (!json && has_user()).then(User::default);
    loop {
        let end = work::wait(link, talk, turn, approve_all, &mut progress, screen).await?;
        let (code, mut result) = match &end {
            End::Turn(turn) => {
                let changes = match changes::summary(turn) {
                    Some(summary) => Some(changes::settled(link, summary).await),
                    None => None,
                };
                let changes = changes.filter(|changes| !changes.is_empty);
                if progress.take_looking().is_some()
                    && let Some(changes) = &changes
                {
                    let (program, session) = (link.program(), calls::in_command(talk));
                    progress.add(&changes.text(), screen);
                    if changes.is_looking {
                        screen.note(&format!("`{program} changes {session}` shows it later."));
                    }
                }
                let answer = last_words(turn);
                let result = json!({ "turn": turn, "answer": answer, "changes": changes });
                (code_of(turn), result)
            }
            End::Question(question) => {
                if let Some(user) = &mut user
                    && user.decide(link, talk, question).await?
                {
                    continue;
                }
                screen.note(&how_to_answer(link, talk, question));
                (NEEDS_APPROVAL, json!({ "question": as_json(question) }))
            }
            End::Waiting => {
                screen.note("The prompt is waiting, because the agent was stopped or has failed.");
                let program = link.program();
                screen.note(&format!(
                    "`{program} queue SESSION start PROMPT` starts it."
                ));
                (WAITING, json!({ "waiting": turn }))
            }
            End::Idle => (DONE, json!({})),
        };
        if json {
            result["session"] = talk.id().into();
            print_json(&result);
        }
        return Ok(code);
    }
}

pub fn code_of(turn: &Turn) -> u8 {
    match turn.state {
        TurnState::Complete => DONE,
        TurnState::Cancelled => STOPPED,
        TurnState::Error => FAILED,
    }
}

/// What the model has said after its last call.
fn last_words(turn: &Turn) -> String {
    let parts = turn.response_parts.iter().rev();
    let parts = parts.take_while(|part| !matches!(part, ResponsePart::ToolCall(_)));
    let texts: Vec<&str> = parts
        .filter_map(|part| match part {
            ResponsePart::Markdown(text) => Some(text.content.as_str()),
            _ => None,
        })
        .collect();
    texts
        .into_iter()
        .rev()
        .fold(String::new(), |mut all, text| {
            if !all.is_empty() {
                all.push_str(gap(&all));
            }
            all + text
        })
}

const NO_QUESTION: &str = "The agent doesn't ask anything at the moment.";

fn as_json(question: &Question) -> Value {
    json!({
        "call": question.call,
        "turn": question.turn,
        "title": question.title,
        "input": match &question.input {
            Input::Known(input) => Some(input),
            Input::Coming | Input::Hidden => None,
        },
        "reason": question.reason,
    })
}

fn how_to_answer(link: &Link, talk: &Talk, question: &Question) -> String {
    let (program, session, call) = (link.program(), talk.id(), &question.call);
    if !is_word(session) || !is_word(call) {
        return format!("`{program} approve` allows it, and `{program} deny` refuses it.");
    }
    let how = format!(
        "To allow it:  {program} approve {session} --call {call}\n\
         To refuse it: {program} deny {session} --call {call} WHY"
    );
    if !work::is_agent() {
        return how;
    }
    // Otherwise it could ask again and again whether the user has answered.
    format!(
        "Only the user can allow this, so tell them. Once they've answered, `{program} wait {session}` \
         shows the rest.\n{how}"
    )
}

/// The person in front of the terminal.
#[derive(Default)]
struct User {
    /// The call that's on the screen, and since when.
    seen: Option<(String, Instant)>,
    /// The next line that the user writes, and which call it's about.
    line: Option<(String, JoinHandle<io::Result<Option<Written>>>)>,
}

/// A line, and when the user pressed Enter.
struct Written {
    line: String,
    at: Instant,
}

fn read_line(prompt: &str) -> io::Result<Option<Written>> {
    let line = editor::ask(prompt)?;
    let at = Instant::now();
    Ok(line.map(|line| Written { line, at }))
}

/// Asks something else than whether a call is fine. Without an answer, it's a no.
pub async fn confirm(question: &str) -> Result<bool> {
    loop {
        let prompt = format!("{question} ");
        let asked = Instant::now();
        let written = spawn_blocking(move || read_line(&prompt)).await;
        let written = written.map_err(|error| error.to_string())?;
        let written = written.map_err(|error| format!("Can't read your answer: {error}."))?;
        let Some(Written { line, at }) = written else {
            return Ok(false);
        };
        if at.duration_since(asked) > TOO_SOON {
            return Ok(read_answer(&line).is_some_and(|answer| answer.is_ok()));
        }
    }
}

impl User {
    /// Asks until somebody has answered, here or in another client. Returns false if the user
    /// can't answer.
    async fn decide(&mut self, link: &mut Link, talk: &Talk, question: &Question) -> Result<bool> {
        if self
            .seen
            .as_ref()
            .is_none_or(|(call, _)| *call != question.call)
        {
            self.seen = Some((question.call.clone(), Instant::now()));
        }
        loop {
            let (call, line) = self.line.get_or_insert_with(|| {
                let line = spawn_blocking(|| read_line("  Allow it? y, or n and why: "));
                (question.call.clone(), line)
            });
            tokio::select! {
                written = line => {
                    let is_about_this = *call == question.call;
                    self.line = None;
                    let Ok(Ok(Some(Written { line, at }))) = written else { return Ok(false) };
                    // Whoever wrote this may not have seen what it's about now.
                    let is_read = self.seen.as_ref().is_some_and(|(_, since)| {
                        at.duration_since(*since) > TOO_SOON
                    });
                    let answer = read_answer(&line).filter(|_| is_about_this && is_read);
                    let Some(answer) = answer else {
                        continue;
                    };
                    if work::answer(link, talk, question, &answer).await? {
                        Script.note(&format!("  {}", describe_answer(question, &answer)));
                        return Ok(true);
                    }
                }
                event = link.next() => drop(event?),
            }
            if !work::is_open(link, talk, question) {
                screen::note("\nSomebody else has answered.");
                return Ok(true);
            }
        }
    }
}

pub fn describe_answer(question: &Question, answer: &Answer) -> String {
    let did = if answer.is_ok() {
        "Approved"
    } else {
        "Refused"
    };
    format!("{did}: {}", question.title)
}

/// `None` if it's neither a yes nor a no.
pub fn read_answer(text: &str) -> Option<Answer> {
    let text = text.trim();
    let (word, rest) = text
        .split_once(|c: char| c.is_whitespace() || c == ',')
        .unwrap_or((text, ""));
    let rest = rest.trim_start_matches([',', ' ']).trim();
    match word.to_lowercase().as_str() {
        "y" | "yes" if rest.is_empty() => Some(Ok(())),
        "n" | "no" => Some(Err(Some(rest.to_owned()).filter(|rest| !rest.is_empty()))),
        _ => None,
    }
}

/// How much of the ID of a call has to be there. It's the end that counts: the start is the time, so
/// calls that follow each other have the same.
const SHORTEST_CALL: usize = 8;

async fn decide(
    link: &mut Link,
    talk: &Talk,
    call: Option<&str>,
    answer: Answer,
    json: bool,
) -> Result<u8> {
    link.complete_question(talk).await?;
    let question = question(link.chat(talk)?).ok_or(NO_QUESTION)?;
    match call {
        Some(call) if call.len() < SHORTEST_CALL => {
            return Err(format!(
                "That's too short. Give the ID of the call, or at least its last {SHORTEST_CALL} \
                 characters."
            ));
        }
        Some(call) if !question.call.ends_with(call) => {
            return Err("The agent asks for another call now, or somebody has answered.".into());
        }
        None if answer.is_ok() && has_user() && !json => {
            let (lines, reason) = (question.describe_all(), &question.reason);
            lines.iter().for_each(|line| Script.note(line));
            Script.note(&format!("  Needs your approval. {reason}"));
            let has_answered = User::default().decide(link, talk, &question).await?;
            return Ok(if has_answered { DONE } else { NEEDS_APPROVAL });
        }
        // Between looking and approving, the agent may have gone on to something else.
        None if answer.is_ok() => {
            return Err(format!(
                "Say which call you mean, with --call. `{} question` shows it.",
                link.program()
            ));
        }
        _ => {}
    }
    if !work::answer(link, talk, &question, &answer).await? {
        return Err("Somebody else has already answered.".into());
    }
    let approved = answer.is_ok();
    match json {
        true => print_json(&json!({
            "session": talk.id(),
            "call": question.call,
            "approved": approved,
        })),
        false => line(&describe_answer(&question, &answer)),
    }
    Ok(DONE)
}

/// A single turn, with all that was said.
fn show_one(turn: &Turn, json: bool) -> Result<u8> {
    match json {
        true => print_json(turn),
        false => show_turn(turn, &mut Page::whole()),
    }
    Ok(DONE)
}

fn show(link: &Link, talk: &Talk, most: usize, json: bool) -> Result<()> {
    let chat = link.chat(talk)?;
    let turns = &chat.turns[chat.turns.len().saturating_sub(most)..];
    let import = work::import_of(link, talk);
    if json {
        let state = json!({
            "session": talk.id(),
            "title": link.session(talk)?.title,
            "import": import,
            "allowsAll": link.host().allows_all_in(&work::extra_of(link, talk)),
            "turns": turns,
            "activeTurn": chat.active_turn,
            "waiting": work::waiting(chat),
        });
        print_json(&state);
        return Ok(());
    }
    let mut page = Page::default();
    if let Some(problem) = import.and_then(|import| import.problem) {
        page.note(&problem);
    }
    if link.host().allows_all_in(&work::extra_of(link, talk)) {
        page.note(&describe_allowed(link, talk));
    }
    turns.iter().for_each(|turn| show_turn(turn, &mut page));
    if chat.active_turn.is_some() {
        Progress::default().follow(chat, &mut page);
        page.say("\n");
        page.note("The agent is still working.");
    }
    let waiting = work::describe_waiting(chat);
    if !waiting.is_empty() {
        page.note("Waiting:");
        waiting.iter().for_each(|it| page.note(it));
    }
    let active = chat.active_turn.iter();
    let active = active.map(|turn| (&turn.message, &turn.response_parts));
    let ended = turns
        .iter()
        .map(|turn| (&turn.message, &turn.response_parts));
    let all: Vec<_> = active.chain(ended).collect();
    let program = link.program();
    if all
        .iter()
        .any(|(message, parts)| images::has_image(message, parts))
    {
        let session = calls::in_command(talk);
        page.note(&format!("To save an image: {program} image {session} ID"));
    }
    if all
        .iter()
        .any(|(message, parts)| images::has_recording(message, parts))
    {
        page.note(&format!(
            "To ask a model about a recording: {program} ask --attach ID 'QUESTION'"
        ));
    }
    Ok(())
}

async fn trust(link: &mut Link, folder: Option<PathBuf>, trusted: bool, json: bool) -> Result<()> {
    let folder = work::folder_to_trust(link, folder.as_deref(), trusted).await?;
    let still = work::trust(link, &folder, trusted).await?;
    if json {
        let trusted = trusted || still.is_some();
        let because_of = still.map(|still| still.because_of);
        print_json(&json!({ "folder": folder, "trusted": trusted, "becauseOf": because_of }));
        return Ok(());
    }
    line(&match (still, trusted) {
        (Some(still), _) => still.words(),
        (None, true) => format!("Trusted: {folder}"),
        (None, false) => format!("Not trusted any more: {folder}"),
    });
    Ok(())
}

/// Whether nothing asks in this session, and how to change that.
fn describe_allowed(link: &Link, talk: &Talk) -> String {
    let (program, session) = (link.program(), work::short_id(talk.id()));
    allow_all::describe(link, talk, |wish| {
        format!("{program} allow-all {wish} {session}")
    })
}

async fn allow_all(
    link: &mut Link,
    wish: Option<Option<bool>>,
    session: Option<&str>,
    json: bool,
) -> Result<()> {
    if (wish, session) == (Some(None), None) {
        return Err("`reset` is for a session. For all of them, it's either on or off.".into());
    }
    let command = format!("{} allow-all", link.program());
    // All sessions of its runs have the same name, and they share this.
    let entry = match session {
        Some(name) => automations::find_by_runs(link, name).await?,
        None => None,
    };
    // What counts in the only one is in its session. But what they say about it also reaches whoever works for it.
    let only = entry.as_ref().filter(|_| wish.is_none());
    let only = only.and_then(automations::only_session);
    if let Some(entry) = entry.filter(|_| only.is_none()) {
        if let Some(wish) = wish {
            allow_all::change(link, &entry.resource, wish).await?;
        }
        let now = automations::allows_all(link, &entry.resource)?;
        let command = |wish: &str| format!("{command} {wish} \"{}\"", entry.definition.title);
        match json {
            true => print_json(&json!({ "automation": entry.resource, "allowsAll": now })),
            false => line(&allow_all::describe_runs(now, &entry.definition, command)),
        }
        return Ok(());
    }
    let talk = match only.as_deref().or(session) {
        Some(session) => Some(open(link, session).await?),
        None => None,
    };
    match (wish, &talk) {
        (Some(wish), Some(talk)) => allow_all::change_in(link, talk, wish).await?,
        (Some(wish), None) => allow_all::change(link, extension::HOST, wish).await?,
        (None, _) => {}
    }
    let (now, text) = match &talk {
        Some(talk) => {
            // What counts there comes with the session, and it's here before the answer.
            let extra = work::extra_of(link, talk);
            (
                link.host().allows_all_in(&extra),
                describe_allowed(link, talk),
            )
        }
        None => (
            allow_all::for_all(link)?,
            allow_all::describe_all(link, &command)?,
        ),
    };
    match json {
        true => {
            let session = talk.as_ref().map(Talk::id);
            print_json(&json!({ "session": session, "allowsAll": now }));
        }
        false => line(&text),
    }
    Ok(())
}

async fn sign_in(link: &mut Link, plain_text: bool) -> Result<()> {
    if work::sign_in(link, &mut Page::default(), plain_text.then_some(true)).await? {
        return Ok(());
    }
    if !has_user() {
        link.ask_host(extension::SIGN_OUT).await?;
        return Err(format!("{NO_KEYRING} `--plain-text` allows that."));
    }
    let is_fine = confirm(&format!("{NO_KEYRING} Is that fine?")).await?;
    work::sign_in(link, &mut Page::default(), Some(is_fine))
        .await
        .map(drop)
}

async fn status(link: &mut Link, json: bool) -> Result<()> {
    use ahp_types::state::SessionStatus as Status;
    let Sessions {
        items: list,
        is_looking,
    } = link.list().await?;
    let count = |bits: Status| {
        list.iter()
            .filter(|it| Status(it.status).contains(bits))
            .count()
    };
    let (asking, working) = (count(Status::InputNeeded), count(Status::InProgress));
    let copilot = list
        .iter()
        .filter(|it| work::is_from(it, Origin::Copilot))
        .count();
    let host = link.host();
    if json {
        print_json(&json!({
            "device": link.there(),
            "rights": link.welcome().rights,
            "host": host,
            "sessions": {
                "all": list.len(),
                "working": working,
                "asking": asking,
                "fromCopilot": copilot,
                "isLooking": is_looking,
            },
        }));
        return Ok(());
    }
    let whose = link.there().map(|name| format!(" on {name}"));
    line(&format!(
        "The host{} is running, version {}, process {}.",
        whose.unwrap_or_default(),
        host.identity.version,
        host.identity.process
    ));
    describe_running(host.running.as_ref())
        .iter()
        .for_each(|it| line(it));
    if let Some(change) = &host.change {
        line(&format!(
            "It's about to change to the version {}.",
            change.to
        ));
    }
    if let Some(end) = host.last_change.as_ref().and_then(describe_end) {
        line(&end);
    }
    if link.welcome().rights == Rights::ViewOnly {
        line("From here, you can only watch.");
    }
    line(&work::describe_sign_in(link));
    for source in &host.sources {
        if let Some(problem) = sources::problem_of(source, &link.program()) {
            line(&format!("! {}: {problem}", source.name));
        }
    }
    if host.allows_all == Some(true) {
        let command = format!("{} allow-all", link.program());
        line(&allow_all::describe_all(link, &command)?);
    }
    line(&format!(
        "{} sessions. {working} are working, and {asking} of those ask for your approval.",
        list.len()
    ));
    if copilot > 0 {
        let left = host.importing.map_or(String::new(), |left| {
            format!(" {left} of them are still being imported.")
        });
        line(&format!(
            "{copilot} of the sessions are from Copilot.{left}"
        ));
    }
    if is_looking {
        line(NOT_ALL);
    }
    match host.trusted_folders[..] {
        [] => line("No trusted folders."),
        _ => line(&format!("Trusted: {}", host.trusted_folders.join(", "))),
    }
    Ok(())
}

pub fn print_json(value: &impl Serialize) {
    screen::print_json(&serde_json::to_string_pretty(value).unwrap_or_default());
}

pub fn line(text: &str) {
    print(&format!("{text}\n"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_can_have_a_reason() {
        assert_eq!(read_answer(" Yes\n"), Some(Ok(())));
        assert_eq!(read_answer("y"), Some(Ok(())));
        assert_eq!(read_answer("n"), Some(Err(None)));
        let why = Some("use npm instead".to_owned());
        assert_eq!(read_answer("no, use npm instead"), Some(Err(why.clone())));
        assert_eq!(read_answer("n use npm instead"), Some(Err(why)));
        // It isn't clear whether that's a yes, so better ask again.
        for unclear in ["yes, but not now", "nothing", "", "maybe"] {
            assert_eq!(read_answer(unclear), None, "{unclear}");
        }
    }
}
