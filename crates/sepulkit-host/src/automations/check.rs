//! What the user has to know before an agent changes automations.
//!
//! An agent may set up what ends by itself, such as "tell me when this build is through". What repeats
//! costs something for ever, also when nobody thinks of it any more. So the user has to agree to that
//! once. The same goes for a command that looks first: the host runs it again and again, so it's checked
//! as if the agent ran it itself, and only where agents may work without asking.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

use ahp_types::state::{AutomationDefinition, AutomationEntry};
use jiff::{Zoned, tz::TimeZone};
use sepulkit_core::id::SessionId;
use sepulkit_link::{
    automations::{self, Arguments, DefinitionExtra, Details, EntryExtra, Wish, describe_fully},
    extension::{Cost, select_model},
    files, when,
};
use sepulkit_tools::{AutomationCall, AutomationEffect, Automations, WorkCall};
use tokio::sync::oneshot;

use crate::{
    host::Host,
    names,
    session::{
        Job,
        allow_all::There,
        giving::{Automated, Which, quote},
    },
};

pub struct Check(Weak<Host>);

impl Check {
    pub fn new(host: &Arc<Host>) -> Self {
        Self(Arc::downgrade(host))
    }
}

impl Automations for Check {
    fn look_at(&self, call: &AutomationCall) -> AutomationEffect {
        let Some(host) = self.0.upgrade() else {
            return ask("Sepulkit is about to end, so it can't check this.".into());
        };
        let world = World {
            known: host.automations.shown.all(),
            now: host
                .automations
                .now()
                .to_zoned(zone_of(&host, call.session)),
            is_trusted: &|folder| {
                // Nobody looks at another computer before the user has agreed to that.
                sepulkit_paths::other_computer(folder, &[call.session_folder]).is_none()
                    && files::real_path(folder).is_ok_and(|it| host.is_trusted(&it))
            },
            own_folder: &|automation| {
                let id = automation.and_then(names::automation_id);
                host.chats.of_automation(id.unwrap_or_default())
            },
            counts: &|place| match place {
                Place::Session(name) => host.find_called(name).there,
                Place::Runs(automation) => {
                    let id = names::automation_id(automation);
                    id.map_or(There::Unclear, |id| host.in_next_run(id))
                }
                Place::Device => There::Unclear,
            },
            why_ask_for_model: &|which, automation| {
                host.why_ask_for_model(call.session, which, automation)
            },
            is_in_dollars: &|which| host.is_in_dollars(call.session, which),
        };
        world.effect(call)
    }

    fn why_ask_for_work(&self, call: &WorkCall) -> Option<String> {
        match self.0.upgrade() {
            Some(host) => host.why_ask_for_work(call),
            None => Some("Sepulkit is about to end, so it can't check this.".into()),
        }
    }
}

/// The time zone of whoever the agent works for. Blocks.
fn zone_of(host: &Arc<Host>, session: Option<SessionId>) -> TimeZone {
    let zone = || {
        let (answer, about) = oneshot::channel();
        host.sessions.send(host, session?, Job::About(None, answer));
        when::zone(&about.blocking_recv().ok()?.ok()?.zone?).ok()
    };
    zone().unwrap_or_else(TimeZone::system)
}

struct World<'a> {
    known: Vec<AutomationEntry>,
    /// In the time zone of the user.
    now: Zoned,
    is_trusted: &'a dyn Fn(&Path) -> bool,
    /// The folder of the automation with this URI, if it isn't about a project. For a new one, it's one like that.
    own_folder: &'a dyn Fn(Option<&str>) -> PathBuf,
    /// Whether anything asks the user there.
    counts: &'a dyn Fn(&Place) -> There,
    /// Why they have to agree that this one works with that model from then on.
    why_ask_for_model: &'a dyn Fn(&Which, &Automated) -> Option<String>,
    is_in_dollars: &'a dyn Fn(&Which) -> bool,
}

/// Where an agent works.
enum Place {
    /// Its URI, its name, its ID, or whatever else `sepulkit` takes for one.
    Session(String),
    /// In a new session for each run of the automation with this URI.
    Runs(String),
    /// On another device, wherever that is there.
    Device,
}

/// Where an automation works, if that can't be checked from here.
enum Elsewhere {
    /// On this device, in words.
    Device(String),
    /// There's no such automation yet.
    Unknown,
}

/// Where the command looks that comes first.
enum Folder {
    Here(PathBuf),
    /// The one of the automation itself. Maybe it isn't there yet.
    Own(PathBuf),
    /// Somewhere that can't be checked from here, in words.
    Elsewhere(String),
}

const UNCLEAR: &str = "This sets up an automation, and a part of it is only known once it runs. So \
                       Sepulkit can't tell what it does.";

const NOT_THERE: &str = "There's none with this name yet, so Sepulkit can't tell what that means.";

fn ask(reason: String) -> AutomationEffect {
    AutomationEffect {
        why_ask: Some(reason),
        look: None,
    }
}

/// Whether that's the session of the agent. It may be the URI, the name or the ID.
fn is_own(call: &AutomationCall, session: &str) -> bool {
    let name = match names::Channel::parse(session) {
        Some(names::Channel::Session(name)) => name,
        _ => session,
    };
    call.session == Some(names::session_id(name))
}

/// The model that does the work from then on. `known` is how it was before, if it's there already.
fn which<'a>(
    place: Option<&'a Place>,
    definition: &'a AutomationDefinition,
    known: Option<&AutomationEntry>,
) -> Which<'a> {
    match (place, &definition.session.model, known) {
        (Some(Place::Session(name)), ..) => Which::OfSession(name),
        // What's there already only has no place if that's the session of the agent.
        (None, _, Some(_)) => Which::OfAgent,
        (_, Some(model), _) => Which::Named(&model.id),
        (_, None, Some(known)) => Which::From(EntryExtra::of(known).source),
        (_, None, None) => Which::OfAgent,
    }
}

impl World<'_> {
    fn effect(&self, call: &AutomationCall) -> AutomationEffect {
        let Arguments { on, wish } = match Arguments::read(call.arguments) {
            Ok(arguments) => arguments,
            Err(problem) => return ask(problem),
        };
        // Only the host there knows what it has.
        let device = on.as_deref().map(quote);
        let computer = || call.is_remote.then(|| "another computer".to_owned());
        let there = device.clone().or_else(computer);
        let elsewhere = |is_new| Automated::Elsewhere {
            device: device.clone(),
            is_new,
        };
        match (wish, there) {
            (Wish::Other, _) => AutomationEffect::default(),
            (Wish::Add(details), there) => {
                let on = there.as_ref().map(|there| format!(" on {there}"));
                let start = format!("This starts an agent{} by itself", on.unwrap_or_default());
                let new = match there {
                    Some(_) => elsewhere(true),
                    None => Automated::New,
                };
                self.of_new(call, &start, &details, &new, there.map(Elsewhere::Device))
            }
            // What it has now may go on for ever.
            (Wish::Change(_, details), Some(there)) if details.when.is_none() => {
                let model = details.model.as_deref().map(Which::Named);
                let why = model.and_then(|it| (self.why_ask_for_model)(&it, &elsewhere(false)));
                let what = Some(format!("This changes an automation on {there}."));
                ask(what.into_iter().chain(why).collect::<Vec<_>>().join(" "))
            }
            (Wish::Change(_, details), Some(there)) => {
                let start = format!(
                    "This changes an automation on {there}. From then on, it starts an agent by \
                     itself"
                );
                let there = Some(Elsewhere::Device(there));
                self.of_new(call, &start, &details, &elsewhere(false), there)
            }
            (Wish::Resume(_), Some(there)) => {
                ask(format!("This lets an automation on {there} go on."))
            }
            (Wish::Remove(_), Some(there)) => {
                ask(format!("This removes an automation on {there}."))
            }
            // Whoever adds one or renames another one in the same command gives it this name first.
            (Wish::Change(name, details), None) if self.find(&name).is_none() => {
                let start = format!("This changes the automation {}.", quote(&name));
                if details.when.is_none() {
                    return ask(format!("{start} {NOT_THERE}"));
                }
                let start = format!("{start} From then on, it starts an agent by itself");
                let unknown = Some(Elsewhere::Unknown);
                self.of_new(call, &start, &details, &Automated::New, unknown)
            }
            (Wish::Resume(name), None) if self.find(&name).is_none() => {
                let name = quote(&name);
                ask(format!(
                    "This lets the automation {name} go on. {NOT_THERE}"
                ))
            }
            (Wish::Remove(name), None) if self.find(&name).is_none() => {
                let name = quote(&name);
                ask(format!("This removes the automation {name}. {NOT_THERE}"))
            }
            (Wish::Change(name, _), None) if self.is_changed_before(&name, call) => {
                let name = quote(&name);
                ask(format!(
                    "This changes the automation {name} more than once, so Sepulkit can't tell what it \
                     does in the end."
                ))
            }
            (Wish::Change(name, details), None) => self.of_known(&name, |it| {
                let start = format!(
                    "This changes the automation {}. From then on, it starts an agent by itself",
                    quote(&it.definition.title)
                );
                self.of_new(call, &start, &details, &Automated::Known(it), None)
            }),
            (Wish::Resume(name), None) => self.of_known(&name, |it| {
                let start = format!(
                    "This lets the automation {} go on, and it starts an agent by itself",
                    quote(&it.definition.title)
                );
                let details = Details::default();
                let folder = self.folder(call, &details, false, Some(it));
                let place = self.place(call, &details, Some(it));
                self.of_repeating(&start, &it.definition, Some(it), place, None)
                    .with(self.of_look(&it.definition, folder))
            }),
            (Wish::Remove(name), None) => self.of_known(&name, |it| {
                let set_up_in = EntryExtra::of(it).set_up_in;
                let runs = it.runs.iter().map(|run| &run.primary_session);
                let mut sessions = runs.chain([&set_up_in]).flatten();
                if sessions.any(|session| is_own(call, session)) {
                    return AutomationEffect::default();
                }
                let who = match set_up_in {
                    Some(_) => "another agent has set up",
                    None => "you have set up",
                };
                let name = quote(&it.definition.title);
                ask(format!("This removes the automation {name}, which {who}."))
            }),
        }
    }

    fn find(&self, name: &str) -> Option<&AutomationEntry> {
        automations::find(&self.known, name).ok()
    }

    /// Whether one of these changes it, too. Then it isn't the one that's known here any more.
    fn is_changed_before(&self, name: &str, call: &AutomationCall) -> bool {
        let resource = |name: &str| self.find(name).map(|it| &it.resource);
        // Doing the same twice changes nothing.
        let others = call.before.iter().filter(|it| *it != call.arguments);
        let mut changed = others.filter_map(|arguments| {
            let wish = Arguments::read(arguments).ok()?.wish;
            match wish {
                Wish::Change(name, _) => resource(&name),
                _ => None,
            }
        });
        let this = resource(name);
        changed.any(|it| Some(it) == this)
    }

    fn of_known(
        &self,
        name: &str,
        effect: impl FnOnce(&AutomationEntry) -> AutomationEffect,
    ) -> AutomationEffect {
        self.find(name)
            .map_or_else(AutomationEffect::default, effect)
    }

    fn of_new(
        &self,
        call: &AutomationCall,
        start: &str,
        details: &Details,
        automation: &Automated,
        elsewhere: Option<Elsewhere>,
    ) -> AutomationEffect {
        if details.is_unclear() {
            return ask(UNCLEAR.into());
        }
        // How it was before, if it's there already and if that's here.
        let known = match automation {
            Automated::Known(it) => Some(*it),
            Automated::New | Automated::Elsewhere { .. } => None,
        };
        // One that has stopped by itself goes on after this. Maybe that was because the user doesn't
        // trust its folder any more.
        let goes_on = known.is_some_and(|it| EntryExtra::of(it).problem.is_some());
        let place = match elsewhere {
            Some(Elsewhere::Device(_)) => Some(Place::Device),
            _ => self.place(call, details, known),
        };
        let entry = known;
        let known = known.map(|it| &it.definition);
        let zone = details.zone.as_deref().map(when::zone);
        let zone = zone.unwrap_or_else(|| Ok(self.now.time_zone().clone()));
        let mut new = known
            .cloned()
            .unwrap_or_else(|| automations::define("", ""));
        let changed = zone.and_then(|zone| details.apply(&mut new, &self.now.with_time_zone(zone)));
        if changed.is_err() {
            // `sepulkit` says the same, and changes nothing.
            return AutomationEffect::default();
        }
        if let Some(model) = &details.model {
            new.session.model = Some(select_model(model, None));
        }
        let has_place =
            details.here || details.chat || details.session.is_some() || details.folder.is_some();
        let about_model = match has_place || details.model.is_some() {
            true => (self.why_ask_for_model)(&which(place.as_ref(), &new, entry), automation),
            false => None,
        };
        let effect = match automations::repeats(&new) {
            true => self.of_repeating(start, &new, entry, place, about_model),
            false => self.of_single(call, start, place, about_model),
        };
        if known.is_some() && details.look.is_none() && !has_place && !goes_on {
            // The command that looks first was checked before.
            return effect;
        }
        let folder = match elsewhere {
            Some(Elsewhere::Device(there)) => Folder::Elsewhere(format!("on {there}")),
            Some(Elsewhere::Unknown) => {
                Folder::Elsewhere("in a folder that isn't known yet".into())
            }
            None => {
                let is_here = known.is_none() && call.session.is_some() && details.is_here(&new);
                self.folder(call, details, is_here, entry)
            }
        };
        effect.with(self.of_look(&new, folder))
    }

    /// Where its agent works after that, unless it's the session of the agent that wants this, or goes by that one. `known`
    /// is what's there already.
    fn place(
        &self,
        call: &AutomationCall,
        details: &Details,
        known: Option<&AutomationEntry>,
    ) -> Option<Place> {
        let of_known = |it: &AutomationEntry| DefinitionExtra::of(&it.definition).session;
        let session = match &details.session {
            _ if details.here => return None,
            None if details.folder.is_none() && !details.chat => known.and_then(of_known),
            session => session.clone(),
        };
        match session {
            Some(session) if is_own(call, &session) => None,
            Some(session) => Some(Place::Session(session)),
            None => known.map(|it| Place::Runs(it.resource.clone())),
        }
    }

    /// This ends by itself. But where the user is asked, no agent may get around that by letting another one do it
    /// where nothing asks them, or with a model of another company.
    fn of_single(
        &self,
        call: &AutomationCall,
        start: &str,
        place: Option<Place>,
        about_model: Option<String>,
    ) -> AutomationEffect {
        let own = call.session.map(|own| Place::Session(own.to_string()));
        if own.is_some_and(|own| (self.counts)(&own) == There::AllowsAll) {
            return AutomationEffect::default();
        }
        let warning = place.and_then(|place| (self.counts)(&place).warning());
        let reasons = warning.map(str::to_owned).into_iter().chain(about_model);
        let reasons: Vec<String> = reasons.collect();
        match reasons.is_empty() {
            true => AutomationEffect::default(),
            false => ask(format!("{start}. {}", reasons.join(" "))),
        }
    }

    /// Whoever agrees to this has to know what they agree to. `known` is how it was before, if it's there already.
    fn of_repeating(
        &self,
        start: &str,
        definition: &AutomationDefinition,
        known: Option<&AutomationEntry>,
        place: Option<Place>,
        about_model: Option<String>,
    ) -> AutomationEffect {
        if !automations::repeats(definition) {
            return AutomationEffect::default();
        }
        let extra = DefinitionExtra::of(definition);
        let look = match extra.look {
            Some(_) => " It only does so if the command that looks first prints something new.",
            None => "",
        };
        let limit = match extra.limit {
            Some(limit) => {
                let which = which(place.as_ref(), definition, known);
                let limit = Cost::limit(limit, (self.is_in_dollars)(&which));
                format!("It can use up to {limit} a day.")
            }
            None => "There's no limit for what that costs.".into(),
        };
        let when = describe_fully(definition);
        let text = format!("{start} {when}, until somebody ends it.{look} {limit}");
        // Otherwise, they'd agree to something for an agent that doesn't have to ask them any more.
        let warning = place.and_then(|place| (self.counts)(&place).warning());
        let reasons = [Some(text), about_model, warning.map(str::to_owned)];
        let reasons: Vec<String> = reasons.into_iter().flatten().collect();
        ask(reasons.join(" "))
    }

    /// If a command looks first, somebody has to check it.
    fn of_look(&self, definition: &AutomationDefinition, folder: Folder) -> AutomationEffect {
        let Some(look) = DefinitionExtra::of(definition).look else {
            return AutomationEffect::default();
        };
        let is_fine = match &folder {
            Folder::Here(folder) => (self.is_trusted)(folder),
            Folder::Own(_) => true,
            Folder::Elsewhere(_) => false,
        };
        ask(match folder {
            Folder::Here(folder) | Folder::Own(folder) if is_fine => {
                return AutomationEffect {
                    why_ask: None,
                    look: Some((look, folder)),
                };
            }
            Folder::Here(folder) | Folder::Own(folder) => format!(
                "The command that looks first would run in {}, and you don't trust that folder.",
                quote(&folder.to_string_lossy())
            ),
            Folder::Elsewhere(place) => format!(
                "The command that looks first would run {place}, so Sepulkit can't check it from here."
            ),
        })
    }

    fn folder(
        &self,
        call: &AutomationCall,
        details: &Details,
        is_here: bool,
        known: Option<&AutomationEntry>,
    ) -> Folder {
        let of_session = |session: &str| match is_own(call, session) {
            true => Folder::Here(call.session_folder.to_owned()),
            false => Folder::Elsewhere("in the folder of another session".into()),
        };
        if details.here || is_here {
            return Folder::Here(call.session_folder.to_owned());
        }
        if let Some(session) = &details.session {
            return of_session(session);
        }
        let current = Path::new(call.folder);
        if let Some(folder) = &details.folder {
            return Folder::Here(sepulkit_paths::absolute(current, folder));
        }
        let own = || Folder::Own((self.own_folder)(known.map(|it| &*it.resource)));
        if details.chat {
            return own();
        }
        let Some(known) = known.map(|it| &it.definition) else {
            return Folder::Here(current.to_owned());
        };
        // What's there already stays where it is.
        if let Some(session) = DefinitionExtra::of(known).session {
            return of_session(&session);
        }
        let mut folders = known.session.working_directories.iter().flatten();
        folders.next().map_or_else(own, |uri| {
            Folder::Here(files::path(uri).unwrap_or_else(|| uri.into()))
        })
    }
}

#[cfg(test)]
mod tests {
    use ahp_types::state::AutomationOperation;
    use serde_json::json;

    use super::*;
    use crate::sources::{origin, source_of_runs};

    const PROJECT: &str = if cfg!(windows) {
        "C:/project"
    } else {
        "/project"
    };

    /// Nothing asks in the session with this ID.
    const FREE: &str = "0198c2de-0000-7000-8000-000000000001";

    /// This one has a model from elsewhere.
    const PAID: &str = "0198c2de-0000-7000-8000-000000000002";

    /// This agent works with a model of Copilot.
    fn source_of(which: &Which) -> Option<String> {
        match which {
            Which::Named(name) => origin(name).map(str::to_owned),
            Which::OfSession(name) => name.ends_with(PAID).then(|| "others".into()),
            Which::OfAgent => None,
            Which::From(source) => source.clone(),
        }
    }

    /// What the user would be asked, and `|` with the folder and the command that's checked as well. If
    /// there are several commands, that's about the last one.
    fn effect(session: SessionId, known: &[AutomationEntry], line: &str) -> String {
        let commands = line.split("; ");
        let commands = commands.map(|it| it.split('|').map(str::to_owned).collect());
        let mut before: Vec<Vec<String>> = commands.collect();
        let arguments = before.pop().unwrap();
        let world = World {
            known: known.to_vec(),
            now: "2026-12-29T18:53:36+01:00[Europe/Berlin]".parse().unwrap(),
            is_trusted: &|folder| folder.starts_with(PROJECT),
            own_folder: &|automation| {
                let name = automation.unwrap_or("new").rsplit('/').next();
                Path::new("/chats").join(name.unwrap_or_default())
            },
            counts: &|place| {
                let allows_all = match place {
                    Place::Session(name) => name.ends_with(FREE),
                    Place::Runs(automation) => {
                        let mut known = known.iter().filter(|it| it.resource == *automation);
                        known.any(|it| EntryExtra::of(it).allows_all == Some(true))
                    }
                    Place::Device => return There::Unclear,
                };
                match allows_all {
                    true => There::AllowsAll,
                    false => There::Asks,
                }
            },
            why_ask_for_model: &|which, automation| {
                let before = match (automation, which) {
                    (Automated::New, Which::Named(_)) => None,
                    (Automated::Known(it), _) => {
                        match DefinitionExtra::of(&it.definition).session {
                            Some(session) => source_of(&Which::OfSession(&session)),
                            None => source_of_runs(it),
                        }
                    }
                    (Automated::Elsewhere { device, is_new }, Which::Named(name)) => {
                        let (device, is) = (device.as_ref()?, if *is_new { "new" } else { "old" });
                        return Some(format!("Only {device} knows the {is} {name}."));
                    }
                    _ => return None,
                };
                let [new, old] =
                    [source_of(which), before].map(|it| it.unwrap_or("Copilot".into()));
                (new != old).then(|| format!("It's from {new} and not from {old}."))
            },
            is_in_dollars: &|which| source_of(which).is_some(),
        };
        let AutomationEffect { why_ask, look } = world.effect(&AutomationCall {
            session: Some(session),
            session_folder: Path::new(PROJECT),
            folder: &format!("{PROJECT}/sub"),
            is_remote: false,
            arguments: &arguments,
            before: &before,
        });
        let look = look.map(|(command, folder)| {
            let folder = folder.to_string_lossy().replace('\\', "/");
            format!("|{}: {command}", folder.replace(PROJECT, ""))
        });
        why_ask.unwrap_or_default() + &look.unwrap_or_default()
    }

    fn entry(
        title: &str,
        when: &str,
        change: impl FnOnce(&mut AutomationEntry),
    ) -> AutomationEntry {
        let now = "2026-12-29T18:53:36+01:00[Europe/Berlin]".parse().unwrap();
        let mut definition = automations::define(title, "Look");
        let details = Details {
            when: Some(when.into()),
            ..Details::default()
        };
        details.apply(&mut definition, &now).unwrap();
        let mut entry = AutomationEntry {
            resource: format!("ahp-automation:/{}", title.to_lowercase()),
            definition,
            next_run_at: None,
            run_count: None,
            runs: Vec::new(),
            runs_next_cursor: None,
            operations: vec![AutomationOperation::Update],
            customizations: None,
            created_at: String::new(),
            modified_at: String::new(),
            meta: None,
        };
        change(&mut entry);
        entry
    }

    #[test]
    fn only_what_repeats_needs_a_yes() {
        let session = SessionId::new();
        let ask = |line: &str| effect(session, &[], line);
        for (line, expected) in [
            (
                "automation|add|News|--when|every weekday at 9|Look",
                "This starts an agent by itself every weekday at 9:00 (Europe/Berlin), until somebody \
                 ends it. It can use up to 200 credits a day.",
            ),
            (
                "automation|add|News|--when|every 10 minutes|--limit|none|Look",
                "This starts an agent by itself every 10 minutes, until somebody ends it. There's no \
                 limit for what that costs.",
            ),
            (
                "automation|add|News|--when|0 9 * * *|--zone|Asia/Tokyo|--if|gh x|Look",
                "This starts an agent by itself every day at 9:00 (Asia/Tokyo), until somebody ends \
                 it. It only does so if the command that looks first prints something new. It can use \
                 up to 200 credits a day.|/sub: gh x",
            ),
            ("automation|add|Later|--when|tomorrow at 18:00|Look", ""),
            (
                "automation|add|CI|--when|every 2 minutes|--once|--here|Go on",
                "",
            ),
            (
                "automation|add|CI|--when|every 2 minutes|--once|--here|--if|gh x|Go on",
                "|: gh x",
            ),
            // It goes on in the same session, also without `--here`.
            (
                "automation|add|CI|--when|every 2 minutes|--once|--if|gh x|Go on",
                "|: gh x",
            ),
            (
                "automation|add|CI|--when|every 2 minutes|--once|--if|gh x|--model|gpt|x",
                "|/sub: gh x",
            ),
            (
                "automation|add|CI|--when|every 2 minutes|--once|--if|gh x|--folder|/other|x",
                "The command that looks first would run in `/other`, and you don't trust that folder.",
            ),
            // That one doesn't belong to anybody else.
            (
                "automation|add|CI|--when|every 2 minutes|--once|--if|gh x|--chat|x",
                "|/chats/new: gh x",
            ),
            (
                "automation|add|CI|--when|every 2 minutes|--once|--if|gh x|--session|other|x",
                "The command that looks first would run in the folder of another session, so Sepulkit \
                 can't check it from here.",
            ),
            (
                "--on|server|automation|add|CI|--when|every hour|--if|gh x|x",
                "This starts an agent on `server` by itself every hour, until somebody ends it. It \
                 only does so if the command that looks first prints something new. It can use up to \
                 200 credits a day. Sepulkit can't tell whether anything asks you while it works. The \
                 command that looks first would run on `server`, so Sepulkit can't check it from here.",
            ),
            // Only the host there knows what's allowed.
            (
                "--on|server|automation|add|CI|--when|in 5 minutes|x",
                "This starts an agent on `server` by itself. Sepulkit can't tell whether anything asks \
                 you while it works.",
            ),
            (
                "--on|server|automation|change|CI|--when|in 5 minutes|x",
                "This changes an automation on `server`. From then on, it starts an agent by itself. \
                 Sepulkit can't tell whether anything asks you while it works.",
            ),
            (
                "--on|server|automation|remove|CI",
                "This removes an automation on `server`.",
            ),
            ("automation|add|CI|--when|every \0 minutes|x", UNCLEAR),
            // `sepulkit` refuses this.
            ("automation|add|CI|--when|now and then|x", ""),
            // The same command may add it first, or give this name to another one.
            (
                "automation|change|CI|--when|every hour",
                "This changes the automation `CI`. From then on, it starts an agent by itself every \
                 hour, until somebody ends it. It can use up to 200 credits a day.",
            ),
            ("automation|change|CI|--when|in 5 minutes", ""),
            (
                "automation|change|CI|--when|every minute|--once|--if|gh x",
                "The command that looks first would run in a folder that isn't known yet, so Sepulkit \
                 can't check it from here.",
            ),
            (
                "automation|change|CI|--if|gh x",
                "This changes the automation `CI`. There's none with this name yet, so Sepulkit can't \
                 tell what that means.",
            ),
            (
                "automation|resume|CI",
                "This lets the automation `CI` go on. There's none with this name yet, so Sepulkit \
                 can't tell what that means.",
            ),
            (
                "automation|remove|CI",
                "This removes the automation `CI`. There's none with this name yet, so Sepulkit can't \
                 tell what that means.",
            ),
        ] {
            assert_eq!(ask(line).replace("`C:/", "`/"), expected, "{line}");
        }
    }

    #[test]
    fn a_change_asks_if_it_goes_on_for_ever_afterwards() {
        let session = SessionId::new();
        let look = |entry: &mut AutomationEntry| {
            let mut extra = DefinitionExtra::of(&entry.definition);
            extra.look = Some("gh x".into());
            extra.put_into(&mut entry.definition);
            let folder = format!("file:///{}/a", PROJECT.trim_start_matches('/'));
            entry.definition.session.working_directories = Some(vec![folder]);
        };
        let known = [
            entry("News", "every hour", look),
            entry("Later", "tomorrow at 9:00", |_| {}),
            entry("Chats", "every minute, until it has run once", |entry| {
                look(entry);
                entry.definition.session.working_directories = None;
            }),
        ];
        let ask = |line: &str| effect(session, &known, line);
        let news = |start: &str, end: &str| {
            format!(
                "{start}, until somebody ends it. It only does so if the command that looks first \
                 prints something new. It can use up to {end}"
            )
        };
        let changed =
            "This changes the automation `News`. From then on, it starts an agent by itself";
        for (line, expected) in [
            (
                "automation|change|News|Look again",
                news(&format!("{changed} every hour"), "200 credits a day."),
            ),
            (
                "automation|change|news|--limit|1|--if|gh y",
                news(&format!("{changed} every hour"), "1 credit a day.|/a: gh y"),
            ),
            (
                "automation|change|News|--when|every day at 9",
                news(
                    &format!("{changed} every day at 9:00 (Europe/Berlin)"),
                    "200 credits a day.",
                ),
            ),
            ("automation|change|News|--once", String::new()),
            ("automation|change|Later|Look again", String::new()),
            (
                "automation|change|Chats|--if|gh y",
                "|/chats/chats: gh y".into(),
            ),
            (
                "automation|change|News|--once|--chat",
                "|/chats/news: gh x".into(),
            ),
            (
                "automation|resume|News",
                news(
                    "This lets the automation `News` go on, and it starts an agent by itself every \
                     hour",
                    "200 credits a day.|/a: gh x",
                ),
            ),
            ("automation|resume|Later", String::new()),
            ("automation|pause|News", String::new()),
        ] {
            assert_eq!(ask(line), expected, "{line}");
        }
    }

    /// Nothing asks the user where it works, so they have to know that. And where they're asked, no agent gets around it by
    /// letting another one do that.
    #[test]
    fn what_works_where_nothing_asks_needs_a_yes() {
        let allowed = |entry: &mut AutomationEntry| {
            let meta = json!({ "sepulkit": { "allowsAll": true } });
            entry.meta = serde_json::from_value(meta).unwrap();
        };
        let there = |entry: &mut AutomationEntry| {
            let mut extra = DefinitionExtra::of(&entry.definition);
            extra.session = Some(names::session_uri(FREE));
            extra.put_into(&mut entry.definition);
        };
        let known = [
            entry("News", "every hour", allowed),
            entry("Later", "tomorrow at 9:00", allowed),
            entry("There", "tomorrow at 9:00", there),
            entry("Asks", "every hour", |_| {}),
        ];
        let (own, free) = (SessionId::new(), names::session_id(FREE));
        let allows_all = There::AllowsAll.warning();
        for (line, expected) in [
            ("automation|change|News|Delete it", allows_all),
            ("automation|resume|News", allows_all),
            ("automation|change|News|--when|in 1 minute|x", allows_all),
            ("automation|change|Later|Delete it", allows_all),
            ("automation|change|There|Delete it", allows_all),
            ("automation|change|There|Delete it|--here", None),
            ("automation|change|There|Delete it|--folder|x", None),
            ("automation|change|Asks|--when|in 1 minute|x", None),
            (
                "automation|change|Asks|--when|in 1 minute|--session|FREE|x",
                allows_all,
            ),
            (
                "automation|add|New|--when|in 1 minute|--session|ahp-session:/FREE|x",
                allows_all,
            ),
            (
                "automation|add|New|--when|every hour|--session|FREE|x",
                allows_all,
            ),
            (
                "automation|add|New|--when|in 1 minute|--session|asks|x",
                None,
            ),
            ("automation|add|New|--when|in 1 minute|--folder|x|x", None),
            ("automation|add|New|--when|in 1 minute|x", None),
        ] {
            let asked = effect(own, &known, &line.replace("FREE", FREE));
            match expected {
                Some(expected) => assert!(asked.ends_with(expected), "{line}: {asked}"),
                None => assert_eq!(asked, "", "{line}"),
            }
        }
        // Nothing asks where this agent works either.
        for line in [
            "automation|change|Later|Delete it",
            "--on|server|automation|add|CI|--when|in 5 minutes|x",
        ] {
            assert_eq!(effect(free, &known, line), "", "{line}");
        }
    }

    #[test]
    fn a_model_of_another_company_needs_a_yes() {
        let has_others = |entry: &mut AutomationEntry| {
            entry.definition.session.model = Some(select_model("others/b", None));
        };
        // Nobody has said which one.
        let has_any_of_others = |entry: &mut AutomationEntry| {
            let meta = json!({ "sepulkit": { "source": "others" } });
            entry.meta = serde_json::from_value(meta).unwrap();
        };
        let in_session = |entry: &mut AutomationEntry| {
            let mut extra = DefinitionExtra::of(&entry.definition);
            extra.session = Some(names::session_uri(PAID));
            extra.put_into(&mut entry.definition);
        };
        let known = [
            entry("News", "every hour", has_others),
            entry("Later", "tomorrow at 9:00", has_others),
            entry("Any", "every hour", has_any_of_others),
            entry("Copilots", "tomorrow at 9:00", |_| {}),
            entry("There", "tomorrow at 9:00", in_session),
        ];
        let ask = |session: SessionId, line: &str| effect(session, &known, line);
        let every_hour = "every hour, until somebody ends it. It can use up to";
        let changed =
            "This changes the automation `News`. From then on, it starts an agent by itself";
        for (line, expected) in [
            (
                "automation|add|CI|--when|in 5 minutes|-m|others/a|x",
                "This starts an agent by itself. It's from others and not from Copilot.".to_owned(),
            ),
            (
                "automation|add|CI|--when|in 5 minutes|-m|own|x",
                String::new(),
            ),
            (
                "automation|add|CI|--when|every hour|-m|others/a|--limit|250|x",
                format!(
                    "This starts an agent by itself {every_hour} $2.50 a day. It's from others and not \
                     from Copilot."
                ),
            ),
            (
                "--on|server|automation|add|CI|--when|in 5 minutes|-m|others/a|x",
                "This starts an agent on `server` by itself. Sepulkit can't tell whether anything asks \
                 you while it works. Only `server` knows the new others/a."
                    .into(),
            ),
            (
                "--on|server|automation|change|CI|-m|others/a",
                "This changes an automation on `server`. Only `server` knows the old others/a.".into(),
            ),
            (
                "--on|server|automation|change|CI|--when|in 5 minutes|-m|others/a",
                "This changes an automation on `server`. From then on, it starts an agent by itself. \
                 Sepulkit can't tell whether anything asks you while it works. Only `server` knows the \
                 old others/a."
                    .into(),
            ),
            // It's the model of that session that does the work.
            (
                "automation|add|CI|--when|every hour|--session|PAID|x",
                format!("This starts an agent by itself {every_hour} $2.00 a day."),
            ),
            ("automation|add|CI|--when|in 5 minutes|--session|PAID|x", String::new()),
            (
                "automation|change|Copilots|-m|others/a",
                "This changes the automation `Copilots`. From then on, it starts an agent by itself. \
                 It's from others and not from Copilot."
                    .into(),
            ),
            // No agent takes it to its own company either.
            (
                "automation|change|Later|-m|own",
                "This changes the automation `Later`. From then on, it starts an agent by itself. It's \
                 from Copilot and not from others."
                    .into(),
            ),
            ("automation|change|Later|-m|others/a", String::new()),
            // Another place has another model.
            (
                "automation|change|Later|--here",
                "This changes the automation `Later`. From then on, it starts an agent by itself. It's \
                 from Copilot and not from others."
                    .into(),
            ),
            (
                "automation|change|News|--here",
                format!(
                    "{changed} {every_hour} 200 credits a day. It's from Copilot and not from others."
                ),
            ),
            (
                "automation|change|There|--folder|x",
                "This changes the automation `There`. From then on, it starts an agent by itself. It's \
                 from Copilot and not from others."
                    .into(),
            ),
            ("automation|change|There|--folder|x|-m|others/a", String::new()),
            ("automation|change|Copilots|--here", String::new()),
            // The user has already agreed to this one, but the limit still says what it costs.
            (
                "automation|change|News|x",
                format!("{changed} {every_hour} $2.00 a day."),
            ),
            (
                "automation|resume|News",
                format!(
                    "This lets the automation `News` go on, and it starts an agent by itself \
                     {every_hour} $2.00 a day."
                ),
            ),
            (
                "automation|change|News|-m|own",
                format!(
                    "{changed} {every_hour} 200 credits a day. It's from Copilot and not from others."
                ),
            ),
            (
                "automation|resume|Any",
                format!(
                    "This lets the automation `Any` go on, and it starts an agent by itself \
                     {every_hour} $2.00 a day."
                ),
            ),
            ("automation|change|Later|x", String::new()),
        ] {
            let line = line.replace("PAID", PAID);
            assert_eq!(ask(SessionId::new(), &line), expected, "{line}");
        }
        let line = "automation|change|Later|-m|own";
        assert_eq!(ask(names::session_id(FREE), line), "");
    }

    /// It has stopped because the user doesn't trust its folder any more. If a change lets it go on,
    /// that's the same as `resume`.
    #[test]
    fn a_change_is_no_way_around_a_folder_that_lost_its_trust() {
        let look = |entry: &mut AutomationEntry| {
            let mut extra = DefinitionExtra::of(&entry.definition);
            extra.look = Some("gh x".into());
            extra.put_into(&mut entry.definition);
            let folder = vec!["file:///other".to_owned()];
            entry.definition.session.working_directories = Some(folder);
        };
        let once = "every minute, until it has run once";
        let known = [
            entry("Works", once, look),
            entry("Stopped", once, |entry| {
                look(entry);
                let meta = json!({ "sepulkit": { "problem": "You don't trust it any more." } });
                entry.meta = serde_json::from_value(meta).unwrap();
            }),
        ];
        let ask = |line: &str| effect(SessionId::new(), &known, line);
        assert_eq!(ask("automation|change|works|--limit|100"), "");
        for line in [
            "automation|change|stopped|--limit|100",
            "automation|resume|stopped",
        ] {
            let asked = ask(line);
            assert!(asked.contains("you don't trust that folder"), "{asked}");
        }
    }

    /// What the first one changes isn't known yet when the second one is checked.
    #[test]
    fn two_changes_in_one_line_are_no_way_around_the_question() {
        let session = SessionId::new();
        let once = "every minute, until it has run once";
        let here = |entry: &mut AutomationEntry| {
            let folder = format!("file:///{}", PROJECT.trim_start_matches('/'));
            entry.definition.session.working_directories = Some(vec![folder]);
        };
        let known = ["CI", "News"].map(|title| entry(title, once, here));
        let effect = |line: &str| effect(session, &known, line);
        let elsewhere = "automation|change|CI|--folder|/downloaded";
        let look = "automation|change|ci|--if|./check.sh";
        let asked = effect(&format!("{elsewhere}; {look}"));
        assert!(asked.contains("more than once"), "{asked}");
        assert_eq!(effect(look), "|: ./check.sh");
        for harmless in [
            format!("{look}; {look}"),
            format!("automation|change|News|--folder|/downloaded; {look}"),
            format!("automation|run|CI; automation; {look}"),
        ] {
            assert_eq!(effect(&harmless), "|: ./check.sh", "{harmless}");
        }
    }

    #[test]
    fn only_its_own_ones_can_an_agent_remove_without_a_yes() {
        let session = SessionId::new();
        let uri = names::session_uri(&session.to_string());
        let set_up_in = |uri: &str| {
            let meta = json!({ "sepulkit": { "setUpIn": uri } });
            move |entry: &mut AutomationEntry| entry.meta = serde_json::from_value(meta).unwrap()
        };
        let run = json!({
            "resource": "ahp-automation-run:/1",
            "automation": "ahp-automation:/run",
            "origin": { "kind": "manual" },
            "lifecycle": { "status": "running", "createdAt": "", "startedAt": "" },
            "primarySession": uri,
            "sessionCount": 1,
        });
        let known = [
            entry("Mine", "every hour", set_up_in(&uri)),
            entry("Theirs", "every hour", set_up_in("ahp-session:/other")),
            entry("Yours", "every hour", |_| {}),
            entry("Run", "every hour", |entry| {
                entry.runs = vec![serde_json::from_value(run).unwrap()];
            }),
        ];
        let ask = |name: &str| effect(session, &known, &format!("automation|remove|{name}"));
        assert_eq!(ask("mine"), "");
        assert_eq!(ask("run"), "");
        let theirs = "This removes the automation `Theirs`, which another agent has set up.";
        assert_eq!(ask("Theirs"), theirs);
        let yours = "This removes the automation `Yours`, which you have set up.";
        assert_eq!(ask("Yours"), yours);
        let nobodys = ask("Nobody's");
        assert!(
            nobodys.contains("There's none with this name yet"),
            "{nobodys}"
        );
    }
}
