//! What clients want to do with automations.
//!
//! None of this happens where the automations are owned, because it can take a while: a session has to
//! be opened, or a command has to look for the first time. By then, somebody else may have changed the
//! same automation. So the owner hears what the change was made from, and if that's outdated, it's
//! made once more.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use ahp_types::{
    actions::{AutomationCreateRequestedAction, AutomationUpdateRequestedAction, StateAction},
    commands::{RunAutomationParams, RunAutomationResult},
    common::Uri,
    errors::ahp_error_codes::NOT_FOUND,
    state::{AutomationDefinition, AutomationDefinitionPatch, Message},
};
use sepulkit_contain::be_silent_if_ending;
use sepulkit_core::id::{ExecutionId, GrantId, PromptId};
use sepulkit_link::{
    automations::{ChangedAutomation, DefinitionExtra, RunWish, message, repeats},
    extension::{Chain, from_meta},
    files, when,
};
use tokio::{
    sync::oneshot,
    task::{JoinError, spawn_blocking},
};

use super::{
    LONGEST_LOOK, NEEDS_PLACE, Refused, folder_of,
    machine::{Automation, Event, New, NotLooked},
    plan::{Place, Plan},
};
use crate::{
    host::Host,
    names,
    rpc::Fault,
    session::{Job, chain::Wish, run::About, sent::SentFrom},
    sources::origin,
};

const IN_ARCHIVE: &str = "Its session is archived. Take it out of the archive first.";

/// An agent that wants something.
pub struct Agent {
    pub session: Uri,
    /// The prompt of the run that it works for, if there's one.
    pub work: Option<PromptId>,
    /// The call with which it wants that.
    pub call: Option<ExecutionId>,
}

/// Adds, changes or removes an automation. If there's no agent, the user wants this.
pub async fn change(
    host: &Arc<Host>,
    action: &StateAction,
    agent: Option<Agent>,
    by: Option<GrantId>,
) -> Result<ChangedAutomation, Fault> {
    let about = match &agent {
        Some(agent) => Some(ask_about(host, &agent.session, agent.call).await?),
        None => None,
    };
    let work = agent.and_then(|agent| agent.work);
    host.automations.shown.ready().await;
    let who = Who {
        by: by.or_else(|| right_of(host, work, about.as_ref())),
        about,
        work,
    };
    host.devices.check(who.by)?;
    let (automation, done) = match action {
        StateAction::AutomationCreateRequested(new) => (&new.resource, who.create(host, new).await),
        StateAction::AutomationUpdateRequested(update) => {
            (&update.resource, who.update(host, update).await)
        }
        StateAction::AutomationRemoved(old) => (&old.resource, remove(host, &old.resource).await),
        _ => return Err(Fault::invalid("Clients can't change this.")),
    };
    // Maybe it has had a folder, and doesn't need that any more. Or it isn't even set up.
    if let Ok(id) = automation_id(automation) {
        let (host, id) = (host.clone(), id.to_owned());
        spawn_blocking(move || host.tidy_up_after(&id));
    }
    done
}

async fn remove(host: &Host, automation: &str) -> Result<ChangedAutomation, Fault> {
    let event = Event::Remove(automation_id(automation)?.to_owned());
    host.automations.ask(event, None).await.map_err(fault)?;
    Ok(ChangedAutomation {
        automation: None,
        printed: None,
    })
}

/// Whoever has started the agent answers for it. If it works for a run, that's still so while no turn is
/// running, for example in a script in the background.
fn right_of(host: &Host, work: Option<PromptId>, about: Option<&About>) -> Option<GrantId> {
    let of_run = work.and_then(|work| host.automations.right_of(work));
    of_run.or(about?.by)
}

/// Starts a run, whenever the automation would be due.
pub async fn run_now(
    host: &Arc<Host>,
    params: RunAutomationParams,
    by: Option<GrantId>,
) -> Result<RunAutomationResult, Fault> {
    let id = automation_id(&params.automation)?;
    let RunWish {
        session,
        work,
        call,
    } = from_meta(params.meta.as_ref()).unwrap_or_default();
    let call = call.map(ExecutionId);
    let work = work.map(PromptId);
    host.automations.shown.ready().await;
    let about = match &session {
        Some(session) => Some(ask_about(host, session, call).await?),
        None => None,
    };
    let by = by.or_else(|| right_of(host, work, about.as_ref()));
    host.devices.check(by)?;
    let wish = params.request_id;
    let known = host.automations.find(id).await.ok_or_else(gone)?;
    // These would only be runs that fail.
    if known.run_for(&wish).is_none() && known.lost.is_some() {
        return Err(Fault::invalid(NEEDS_PLACE));
    }
    if known.run_for(&wish).is_none()
        && let Some(plan) = known.plan.as_ref().filter(|plan| !plan.once)
        && let Place::Session(name) = &plan.place
        && let Ok(about) = ask_about(host, &names::session_uri(name), None).await
        && about.is_archived
    {
        return Err(Fault::invalid(IN_ARCHIVE));
    }
    // Otherwise, two of them could start each other for ever.
    let chain = match &session {
        Some(session) => Some(give_work(host, session, work).await?),
        None => None,
    };
    let event = Event::Run {
        id: id.to_owned(),
        wish: wish.clone(),
        by,
        chain,
        work,
    };
    host.automations.ask(event, None).await.map_err(fault)?;
    let known = host.automations.find(id).await.ok_or_else(gone)?;
    let run = known.run_for(&wish).ok_or_else(gone)?;
    Ok(RunAutomationResult {
        resource: names::run_uri(run.id),
    })
}

/// Runs the command of an automation. The inner error is about the command, or about something else that
/// may work the next time.
pub async fn look_again(
    host: &Arc<Host>,
    it: &Automation,
) -> Result<Result<String, String>, NotLooked> {
    let by = it.look.as_ref().and_then(|look| look.by);
    let right = host.devices.check(by);
    right.map_err(|fault| NotLooked::NoRight(fault.message))?;
    let Some((plan, look)) = it
        .plan
        .as_ref()
        .and_then(|plan| Some((plan, plan.look.as_ref()?)))
    else {
        return Ok(Ok(String::new()));
    };
    let (here, place, once) = (host.clone(), plan.place.clone(), plan.once);
    let id = it.id.clone();
    let folder = spawn_blocking(move || match place {
        Place::Session(name) => folder_of(&here, &name, once),
        Place::New(Some(folder)) => Ok(Ok(folder)),
        Place::New(None) => Ok(own_folder(&here, &id)),
    });
    let folder = match folder.await {
        Ok(folder) => folder.map_err(NotLooked::Never)?,
        Err(crash) => Err(crash.to_string()),
    };
    let folder = match folder {
        Ok(folder) => folder,
        Err(problem) => return Ok(Err(problem)),
    };
    if it.needs_trust && !is_trusted(host, folder.clone()).await {
        return Err(NotLooked::Never(format!(
            "You don't trust the folder {} any more, and the command would run there without a \
             question. If that's fine, let the automation go on.",
            folder.display()
        )));
    }
    Ok(look_in(host, look.clone(), folder).await)
}

/// The one of an automation that isn't about a project. Blocks.
fn own_folder(host: &Host, automation: &str) -> Result<PathBuf, String> {
    let folder = host.chats.of_automation(automation);
    let made = host.chats.make_again(&folder);
    made.map_err(|error| format!("Can't make a folder for this automation: {error}."))?;
    Ok(folder)
}

async fn look_in(host: &Host, command: String, folder: PathBuf) -> Result<String, String> {
    let automations = &host.automations;
    let Ok(_turn) = automations.looks.acquire().await else {
        return Ok(String::new());
    };
    let ran = automations
        .commands
        .run(command, folder, LONGEST_LOOK, &host.stop);
    // If somebody ends this process, the command goes with it. That says nothing about it.
    ran.await.inspect_err(|_| be_silent_if_ending())
}

async fn is_trusted(host: &Arc<Host>, folder: PathBuf) -> bool {
    let host = host.clone();
    let is_trusted = spawn_blocking(move || {
        let real = files::real_path(&folder).unwrap_or(folder);
        host.is_trusted(&real)
    });
    is_trusted.await.unwrap_or(false)
}

/// Whoever wants a change.
struct Who {
    by: Option<GrantId>,
    /// About the session of the agent, if it's one.
    about: Option<About>,
    work: Option<PromptId>,
}

impl Who {
    async fn create(
        &self,
        host: &Arc<Host>,
        new: &AutomationCreateRequestedAction,
    ) -> Result<ChangedAutomation, Fault> {
        let id = automation_id(&new.resource)?;
        let mut definition = new.definition.clone();
        definition.message = self.message(host, &definition.message.text);
        self.add_zone(&mut definition);
        name_session(host, &mut definition).await?;
        let plan = Plan::read(&definition).map_err(Fault::invalid)?;
        let folder = self.check(host, id, &plan).await?;
        let sent_from = self.sent_from(host, &plan, &folder).await;
        // Once more after a lost connection, there's no need to look again. That may have been because of a
        // restart, and the host only answers this once it has read all of them.
        let is_known = host.automations.find(id).await.is_some();
        let (printed, needs_trust) = match &plan.look {
            Some(look) if !is_known => {
                let needs_trust = is_trusted(host, folder.clone()).await;
                let printed = look_in(host, look.clone(), folder).await;
                let refused = |problem| broken("It isn't set up", problem);
                (Some(printed.map_err(refused)?), needs_trust)
            }
            _ => (None, false),
        };
        let chain = self.give_work(host, &definition).await?;
        keep_session(host, &plan);
        let from = self.about.as_ref().map(|it| it.session.clone());
        // It has just looked, and the user may have said something else in the meantime.
        let (here, agent) = (host.clone(), from.clone());
        let said = spawn_blocking(move || here.said_in(&agent?)).await;
        let (allow_all, from_runs_of) = said.ok().flatten().unwrap_or_default();
        let event = Event::Add(Box::new(New {
            id: id.to_owned(),
            work: self.payer(&definition),
            chain,
            definition,
            plan,
            by: self.by,
            from,
            from_runs_of,
            allow_all,
            sent_from,
            source: self.source(host),
            needs_trust,
            printed: printed.clone(),
            pauses: false,
        }));
        host.automations.ask(event, None).await.map_err(fault)?;
        Ok(ChangedAutomation {
            automation: host.automations.shown.find(id),
            printed,
        })
    }

    async fn update(
        &self,
        host: &Arc<Host>,
        update: &AutomationUpdateRequestedAction,
    ) -> Result<ChangedAutomation, Fault> {
        let id = automation_id(&update.resource)?;
        // What a command has printed, and where. If something else has to be changed once more, it
        // doesn't have to look again.
        let mut looked: Option<(String, PathBuf, String)> = None;
        loop {
            let known = host.automations.find(id).await.ok_or_else(gone)?;
            let base = known.definition.clone();
            let mut definition = base.clone();
            apply(&mut definition, &update.changes);
            if let Some(new) = &update.changes.message {
                definition.message = self.message(host, &new.text);
            }
            self.add_zone(&mut definition);
            if self.payer(&definition).is_some() {
                // Its times may be from anywhere, but its limit still goes by the same day.
                let mut extra = DefinitionExtra::of(&definition);
                extra.zone = DefinitionExtra::of(&base).zone.or(extra.zone);
                extra.put_into(&mut definition);
            }
            let session = |it| DefinitionExtra::of(it).session;
            if session(&definition) != session(&base) {
                name_session(host, &mut definition).await?;
            }
            let plan = Plan::read(&definition).map_err(Fault::invalid)?;
            let before = known.plan.as_ref();
            let is_elsewhere = before.is_none_or(|it| it.place != plan.place);
            let looks_anew = is_elsewhere || before.is_none_or(|it| it.look != plan.look);
            let has_new_model = before.is_none_or(|it| it.model != plan.model);
            let starts = definition.enabled && !base.enabled;
            // As long as it has no place, nobody can try a new command. That comes with its next one.
            let has_place = is_elsewhere || known.lost.is_none();
            if starts && !has_place {
                return Err(Fault::invalid(NEEDS_PLACE));
            }
            let folder = match has_place && (looks_anew || has_new_model || starts) {
                true => Some(self.check(host, id, &plan).await?),
                false => None,
            };
            let sent_from = match &folder {
                Some(folder) if is_elsewhere => self.sent_from(host, &plan, folder).await,
                _ => known.sent_from.clone(),
            };
            let mut needs_trust = known.needs_trust;
            let mut printed = None;
            if let (Some(look), Some(folder)) = (&plan.look, folder)
                && (looks_anew || starts)
            {
                needs_trust = is_trusted(host, folder.clone()).await;
                let is_it =
                    |(it, there, _): &&(String, PathBuf, String)| it == look && *there == folder;
                if looks_anew {
                    printed = looked.as_ref().filter(is_it).map(|(.., text)| text.clone());
                    if printed.is_none() {
                        let text = look_in(host, look.clone(), folder.clone()).await;
                        let refused = |problem| broken("Your change isn't saved", problem);
                        let text = text.map_err(refused)?;
                        looked = Some((look.clone(), folder, text.clone()));
                        printed = Some(text);
                    }
                }
            }
            let chain = self.give_work(host, &definition).await?;
            if is_elsewhere || starts {
                keep_session(host, &plan);
            }
            let event = Event::Change(Box::new(New {
                id: id.to_owned(),
                work: self.payer(&definition),
                definition,
                plan,
                by: self.by,
                chain,
                from: known.from.clone(),
                from_runs_of: None,
                allow_all: None,
                sent_from,
                source: None,
                needs_trust,
                printed: printed.clone(),
                pauses: update.changes.enabled == Some(false),
            }));
            match host.automations.ask(event, Some(base)).await {
                Ok(()) => {
                    return Ok(ChangedAutomation {
                        automation: host.automations.shown.find(id),
                        printed,
                    });
                }
                Err(Refused::Outdated) => {}
                Err(refused) => return Err(fault(refused)),
            }
        }
    }

    /// What runs a single time starts without a question. So an agent could set up the next one in each
    /// run, or give the same one another time, and that would never end. This says no if agents have set
    /// too much going. It comes last, because what fails before it shouldn't count.
    async fn give_work(
        &self,
        host: &Arc<Host>,
        definition: &AutomationDefinition,
    ) -> Result<Option<Chain>, Fault> {
        match &self.about {
            Some(about) if definition.enabled && !repeats(definition) => {
                give_work(host, &about.session, self.work).await.map(Some)
            }
            // The user wants this or says yes to all of its runs, or nothing starts.
            _ => Ok(None),
        }
    }

    /// The run that this one is for. If it repeats, the user has agreed to what it may cost by itself, unless
    /// nobody asks them any more.
    fn payer(&self, definition: &AutomationDefinition) -> Option<PromptId> {
        let is_asked = self.about.as_ref().is_some_and(|it| !it.allows_all);
        self.work.filter(|_| !is_asked || !repeats(definition))
    }

    /// What each run gets. If an agent has sent on a whole file, a key may be in there, see
    /// [`without_keys`](crate::prompts::without_keys).
    fn message(&self, host: &Host, text: &str) -> Message {
        match self.about {
            Some(_) => message(&host.hidden.hide(text)),
            None => message(text),
        }
    }

    /// A day of the limit goes by the clock of whoever has set it up.
    fn add_zone(&self, definition: &mut AutomationDefinition) {
        let mut extra = DefinitionExtra::of(definition);
        if extra.zone.is_none() {
            let of_session = self.about.as_ref().and_then(|it| it.zone.clone());
            let own = || when::name_of(&jiff::tz::TimeZone::system()).to_owned();
            extra.zone = Some(of_session.unwrap_or_else(own));
        }
        extra.put_into(definition);
    }

    /// See [`Automation::sent_from`]. If it goes on in a session, that one knows it.
    async fn sent_from(&self, host: &Arc<Host>, plan: &Plan, folder: &Path) -> Option<SentFrom> {
        let agent = self.about.as_ref()?.session.clone();
        if let Place::Session(_) = plan.place {
            return None;
        }
        let (host, folder) = (host.clone(), folder.to_owned());
        let found = spawn_blocking(move || host.sent_from(Some(&agent), &folder));
        found.await.unwrap_or_else(|_| Some(SentFrom::default()))
    }

    /// See [`Automation::source`].
    fn source(&self, host: &Host) -> Option<String> {
        let model = match &self.about {
            Some(about) => about.model.clone(),
            None => host.remembered.get().next_model()?.model,
        };
        origin(&model).map(str::to_owned)
    }

    /// Whether what the automation needs is there now. Returns the folder in which it works.
    async fn check(&self, host: &Arc<Host>, id: &str, plan: &Plan) -> Result<PathBuf, Fault> {
        if let Some(model) = plan.model.clone() {
            let host = host.clone();
            let chosen = spawn_blocking(move || host.choose_model(&model, None)).await;
            chosen.map_err(|crash| Fault::internal(crash.to_string()))??;
        }
        let folder = match &plan.place {
            Place::Session(name) => {
                // This also gets it here if another program has recorded it.
                let about = ask_about(host, &names::session_uri(name), None).await?;
                if about.is_archived && !plan.once {
                    return Err(Fault::invalid(IN_ARCHIVE));
                }
                about.folder
            }
            Place::New(Some(folder)) => folder.clone(),
            Place::New(None) => {
                let (host, id) = (host.clone(), id.to_owned());
                let made = spawn_blocking(move || own_folder(&host, &id)).await;
                let crashed = |crash: JoinError| Fault::internal(crash.to_string());
                made.map_err(crashed)?.map_err(Fault::internal)?
            }
        };
        let there = folder.clone();
        match spawn_blocking(move || there.is_dir()).await {
            Ok(true) => Ok(folder),
            _ => {
                let folder = folder.display();
                Err(Fault::invalid(format!("There's no folder {folder}.")))
            }
        }
    }
}

/// If the session in which it goes on is from a run, it isn't only for that one any more. And what repeats needs
/// it in the list, also if it's only there for a reminder. Otherwise, it would be archived after that, and that
/// stops what goes on in there.
fn keep_session(host: &Arc<Host>, plan: &Plan) {
    if let Place::Session(name) = &plan.place {
        let keep = Job::Keep {
            repeats: !plan.once,
        };
        host.sessions.send(host, names::session_id(name), keep);
    }
}

/// If it goes on in a session, whoever wants that may only know the ID. All others look for the name.
async fn name_session(
    host: &Arc<Host>,
    definition: &mut AutomationDefinition,
) -> Result<(), Fault> {
    let mut extra = DefinitionExtra::of(definition);
    if let Some(session) = &extra.session {
        extra.session = Some(ask_about(host, session, None).await?.session);
        extra.put_into(definition);
    }
    Ok(())
}

fn apply(definition: &mut AutomationDefinition, changes: &AutomationDefinitionPatch) {
    let AutomationDefinitionPatch {
        title,
        message: new_message,
        session,
        enabled,
        triggers,
        disable_conditions,
        meta,
    } = changes.clone();
    if let Some(title) = title {
        definition.title = title;
    }
    if let Some(new) = new_message {
        definition.message = message(&new.text);
    }
    if let Some(session) = session {
        definition.session = session;
    }
    if let Some(enabled) = enabled {
        definition.enabled = enabled;
    }
    if let Some(triggers) = triggers {
        definition.triggers = triggers;
    }
    if let Some(conditions) = disable_conditions {
        definition.disable_conditions = Some(conditions).filter(|it| !it.is_empty());
    }
    if meta.is_some() {
        definition.meta = meta;
    }
}

async fn ask_about(
    host: &Arc<Host>,
    session: &str,
    call: Option<ExecutionId>,
) -> Result<About, Fault> {
    ask(host, session, |answer| Job::About(call, answer)).await
}

/// The agent of this session sets something going. The session of the run isn't one of another agent,
/// because this one goes on in it.
async fn give_work(
    host: &Arc<Host>,
    session: &str,
    work: Option<PromptId>,
) -> Result<Chain, Fault> {
    let given = ask(host, session, |answer| {
        Job::GiveWork(Wish {
            starts_agent: false,
            counts: true,
            is_elsewhere: false,
            work,
            call: None,
            from: None,
            answer: Box::new(|given| drop(answer.send(given))),
        })
    });
    Ok(given.await?.from.chain)
}

async fn ask<T>(
    host: &Arc<Host>,
    session: &str,
    question: impl FnOnce(oneshot::Sender<Result<T, Fault>>) -> Job,
) -> Result<T, Fault> {
    let Some(names::Channel::Session(name)) = names::Channel::parse(session) else {
        let message = format!("This isn't the URI of a session: {session}");
        return Err(Fault::invalid(message));
    };
    let (answer, given) = oneshot::channel();
    host.sessions
        .send(host, names::session_id(name), question(answer));
    let crashed = |_| Fault::internal("The session has crashed.");
    given.await.map_err(crashed)?
}

fn automation_id(uri: &str) -> Result<&str, Fault> {
    names::automation_id(uri).ok_or_else(|| {
        let message = format!("This isn't the URI of an automation: {uri}");
        Fault::invalid(message)
    })
}

fn broken(what: &str, problem: String) -> Fault {
    let why = "because the command that looks first doesn't work";
    Fault::invalid(format!("{what}, {why}. {problem}"))
}

fn gone() -> Fault {
    Fault::new(NOT_FOUND, "This automation isn't there any more.")
}

pub fn fault(refused: Refused) -> Fault {
    match refused {
        Refused::Outdated => Fault::too_late("Somebody else has changed it just now."),
        Refused::Because(problem) => Fault::invalid(problem),
        Refused::NotSaved(problem) => Fault::internal(problem),
    }
}
