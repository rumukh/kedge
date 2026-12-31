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
    files, when,
};
use sepulkit_tools::{AutomationCall, AutomationEffect, Automations};
use tokio::sync::oneshot;

use crate::{host::Host, names, session::Job};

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
                    && files::real_path(folder).is_ok_and(|it| host.remembered.is_trusted(&it))
            },
            allows_all: &|place| match place {
                Place::Session(id) => host.allows_all_in(&names::session_uri(&id.to_string())),
                Place::Runs(automation) => {
                    let id = names::automation_id(automation)?;
                    Some(host.allows_all_in_next(id))
                }
            },
        };
        world.effect(call)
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
    /// Whether nothing asks the user there. `None` if nobody can tell.
    allows_all: &'a dyn Fn(Place) -> Option<bool>,
}

/// Where an agent works.
#[derive(Clone, Copy)]
enum Place<'a> {
    Session(SessionId),
    /// In a new session for each run of the automation with this URI.
    Runs(&'a str),
}

/// Where the command looks that comes first.
enum Folder {
    Here(PathBuf),
    /// Somewhere that can't be checked from here, in words.
    Elsewhere(String),
}

const UNCLEAR: &str = "This sets up an automation, and a part of it is only known once it runs. So \
                       Sepulkit can't tell what it does.";

const NOT_THERE: &str = "There's none with this name yet, so Sepulkit can't tell what that means.";

const ALLOWS_ALL: &str = "You've allowed everything there, so nothing asks you while it works.";

const MAY_ALLOW_ALL: &str = "Sepulkit can't tell whether you've allowed everything there.";

fn ask(reason: String) -> AutomationEffect {
    AutomationEffect {
        why_ask: Some(reason),
        look: None,
    }
}

/// It may be the URI, the name or the ID.
fn session_id(session: &str) -> SessionId {
    names::session_id(match names::Channel::parse(session) {
        Some(names::Channel::Session(name)) => name,
        _ => session,
    })
}

/// Whether that's the session of the agent.
fn is_own(call: &AutomationCall, session: &str) -> bool {
    call.session == Some(session_id(session))
}

/// Only what Sepulkit says itself has no marks.
fn quote(text: &str) -> String {
    format!("`{}`", text.replace('`', "'"))
}

impl World<'_> {
    fn effect(&self, call: &AutomationCall) -> AutomationEffect {
        let Arguments { on, wish } = match Arguments::read(call.arguments) {
            Ok(arguments) => arguments,
            Err(problem) => return ask(problem),
        };
        // Only the host there knows what it has.
        let there = match on {
            Some(name) => Some(quote(&name)),
            None => call.is_remote.then(|| "another computer".to_owned()),
        };
        match (wish, there) {
            (Wish::Other, _) => AutomationEffect::default(),
            (Wish::Add(details), there) => {
                let place = there.map(|there| format!("on {there}"));
                let on = place.as_ref().map(|place| format!(" {place}"));
                let start = format!("This starts an agent{} by itself", on.unwrap_or_default());
                self.of_new(call, &start, &details, None, place)
            }
            // What it has now may go on for ever.
            (Wish::Change(_, details), Some(there)) if details.when.is_none() => {
                ask(format!("This changes an automation on {there}."))
            }
            (Wish::Change(_, details), Some(there)) => {
                let start = format!(
                    "This changes an automation on {there}. From then on, it starts an agent by \
                     itself"
                );
                let place = Some(format!("on {there}"));
                self.of_new(call, &start, &details, None, place)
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
                let place = Some("in a folder that isn't known yet".to_owned());
                self.of_new(call, &start, &details, None, place)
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
                self.of_new(call, &start, &details, Some(it), None)
            }),
            (Wish::Resume(name), None) => self.of_known(&name, |it| {
                let start = format!(
                    "This lets the automation {} go on, and it starts an agent by itself",
                    quote(&it.definition.title)
                );
                let details = Details::default();
                let folder = self.folder(call, &details, false, Some(&it.definition));
                let place = self.place(call, &details, Some(it));
                self.of_repeating(&start, &it.definition, place)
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

    /// `known` is how it was before, if it's there already and if that's here. `elsewhere` says where
    /// it works, if that can't be checked from here.
    fn of_new(
        &self,
        call: &AutomationCall,
        start: &str,
        details: &Details,
        known: Option<&AutomationEntry>,
        elsewhere: Option<String>,
    ) -> AutomationEffect {
        if details.is_unclear() {
            return ask(UNCLEAR.into());
        }
        // One that has stopped by itself goes on after this. Maybe that was because the user doesn't
        // trust its folder any more.
        let goes_on = known.is_some_and(|it| EntryExtra::of(it).problem.is_some());
        let place = self.place(call, details, known);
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
        let effect = match automations::repeats(&new) {
            true => self.of_repeating(start, &new, place),
            false => self.of_single(call, start, place),
        };
        let has_place = details.here || details.session.is_some() || details.folder.is_some();
        if known.is_some() && details.look.is_none() && !has_place && !goes_on {
            // The command that looks first was checked before.
            return effect;
        }
        let folder = match elsewhere {
            Some(place) => Folder::Elsewhere(place),
            None => {
                let is_here = known.is_none() && call.session.is_some() && details.is_here(&new);
                self.folder(call, details, is_here, known)
            }
        };
        effect.with(self.of_look(&new, folder))
    }

    /// Where its agent works after that, if that isn't as in the session of the agent that wants this. `known` is
    /// what's there already.
    fn place<'b>(
        &self,
        call: &AutomationCall,
        details: &Details,
        known: Option<&'b AutomationEntry>,
    ) -> Option<Place<'b>> {
        let of_known = |it: &AutomationEntry| DefinitionExtra::of(&it.definition).session;
        let session = match &details.session {
            _ if details.here => return None,
            None if details.folder.is_none() => known.and_then(of_known),
            session => session.clone(),
        };
        let of_session = |session: String| match is_own(call, &session) {
            true => None,
            false => Some(Place::Session(session_id(&session))),
        };
        let runs = || known.map(|it| Place::Runs(&it.resource));
        session.map_or_else(runs, of_session)
    }

    /// This ends by itself. But where the user is asked, no agent may get around that by letting another one do it
    /// where nothing asks them.
    fn of_single(
        &self,
        call: &AutomationCall,
        start: &str,
        place: Option<Place>,
    ) -> AutomationEffect {
        let own = call.session.map(Place::Session);
        let allows_all = |place: Option<Place>| (self.allows_all)(place?);
        if place.is_none() || allows_all(own) == Some(true) {
            return AutomationEffect::default();
        }
        match allows_all(place) {
            Some(true) => ask(format!("{start}. {ALLOWS_ALL}")),
            None => ask(format!("{start}. {MAY_ALLOW_ALL}")),
            Some(false) => AutomationEffect::default(),
        }
    }

    /// Whoever agrees to this has to know what they agree to.
    fn of_repeating(
        &self,
        start: &str,
        definition: &AutomationDefinition,
        place: Option<Place>,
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
            Some(1) => "It can use up to 1 credit a day.".into(),
            Some(limit) => format!("It can use up to {limit} credits a day."),
            None => "There's no limit for what that costs.".into(),
        };
        let when = describe_fully(definition);
        let text = format!("{start} {when}, until somebody ends it.{look} {limit}");
        // Otherwise, they'd agree to something for an agent that doesn't have to ask them any more.
        let allows_all = place.is_some_and(|place| (self.allows_all)(place) == Some(true));
        ask(match allows_all {
            true => format!("{text} {ALLOWS_ALL}"),
            false => text,
        })
    }

    /// If a command looks first, somebody has to check it.
    fn of_look(&self, definition: &AutomationDefinition, folder: Folder) -> AutomationEffect {
        let Some(look) = DefinitionExtra::of(definition).look else {
            return AutomationEffect::default();
        };
        ask(match folder {
            Folder::Here(folder) if (self.is_trusted)(&folder) => {
                return AutomationEffect {
                    why_ask: None,
                    look: Some((look, folder)),
                };
            }
            Folder::Here(folder) => format!(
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
        known: Option<&AutomationDefinition>,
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
        let Some(known) = known else {
            return Folder::Here(current.to_owned());
        };
        // What's there already stays where it is.
        if let Some(session) = DefinitionExtra::of(known).session {
            return of_session(&session);
        }
        let folders = known.session.working_directories.iter().flatten();
        let folder = folders.filter_map(|uri| files::path(uri)).next();
        Folder::Here(folder.or_else(std::env::home_dir).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use ahp_types::state::AutomationOperation;
    use serde_json::json;

    use super::*;

    const PROJECT: &str = if cfg!(windows) {
        "C:/project"
    } else {
        "/project"
    };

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
            allows_all: &|place| match place {
                Place::Session(id) if id == names::session_id("unknown") => None,
                Place::Session(id) => Some(id == names::session_id("free")),
                Place::Runs(automation) => {
                    let it = known.iter().find(|it| it.resource == automation)?;
                    Some(EntryExtra::of(it).allows_all == Some(true))
                }
            },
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
            (
                "automation|add|CI|--when|every 2 minutes|--once|--if|gh x|--session|other|x",
                "The command that looks first would run in the folder of another session, so Sepulkit \
                 can't check it from here.",
            ),
            (
                "--on|server|automation|add|CI|--when|every hour|--if|gh x|x",
                "This starts an agent on `server` by itself every hour, until somebody ends it. It \
                 only does so if the command that looks first prints something new. It can use up to \
                 200 credits a day. The command that looks first would run on `server`, so Sepulkit \
                 can't check it from here.",
            ),
            ("--on|server|automation|add|CI|--when|in 5 minutes|x", ""),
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
            extra.session = Some("ahp-session:/free".into());
            extra.put_into(&mut entry.definition);
        };
        let known = [
            entry("News", "every hour", allowed),
            entry("Later", "tomorrow at 9:00", allowed),
            entry("There", "tomorrow at 9:00", there),
            entry("Asks", "every hour", |_| {}),
        ];
        let (own, free) = (SessionId::new(), names::session_id("free"));
        for (line, expected) in [
            ("automation|change|News|Delete it", Some(ALLOWS_ALL)),
            ("automation|resume|News", Some(ALLOWS_ALL)),
            (
                "automation|change|News|--when|in 1 minute|x",
                Some(ALLOWS_ALL),
            ),
            ("automation|change|Later|Delete it", Some(ALLOWS_ALL)),
            ("automation|change|There|Delete it", Some(ALLOWS_ALL)),
            ("automation|change|There|Delete it|--here", None),
            ("automation|change|There|Delete it|--folder|x", None),
            ("automation|change|Asks|--when|in 1 minute|x", None),
            (
                "automation|change|Asks|--when|in 1 minute|--session|free|x",
                Some(ALLOWS_ALL),
            ),
            (
                "automation|add|New|--when|in 1 minute|--session|ahp-session:/free|x",
                Some(ALLOWS_ALL),
            ),
            (
                "automation|add|New|--when|every hour|--session|free|x",
                Some(ALLOWS_ALL),
            ),
            (
                "automation|add|New|--when|in 1 minute|--session|unknown|x",
                Some(MAY_ALLOW_ALL),
            ),
            (
                "automation|add|New|--when|in 1 minute|--session|asks|x",
                None,
            ),
            ("automation|add|New|--when|in 1 minute|--folder|x|x", None),
            ("automation|add|New|--when|in 1 minute|x", None),
        ] {
            let asked = effect(own, &known, line);
            match expected {
                Some(expected) => assert!(asked.ends_with(expected), "{line}: {asked}"),
                None => assert_eq!(asked, "", "{line}"),
            }
        }
        // Nothing asks where this agent works either.
        for line in [
            "automation|change|Later|Delete it",
            "automation|add|New|--when|in 1 minute|--session|unknown|x",
        ] {
            assert_eq!(effect(free, &known, line), "", "{line}");
        }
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
