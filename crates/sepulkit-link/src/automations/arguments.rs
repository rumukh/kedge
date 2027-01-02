//! What `sepulkit automation` would do, read from its arguments.
//!
//! The check of commands has to know that before the command runs. So this reads them like `sepulkit`
//! itself, and a test there compares the two. Whatever isn't clear is an error, because then the
//! user has to decide.

use ahp_types::state::AutomationDefinition;
use jiff::Zoned;

use super::{DefinitionExtra, LIMIT, is_single, repeats, set_once, set_when};
use crate::when::{self, When};

/// Stands for a part of an argument that only running the command would tell.
const UNKNOWN: char = '\0';

const UNCLEAR: &str = "This changes automations, and a part of it is only known once it runs. So \
                       Sepulkit can't tell what it does.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arguments {
    /// The other device that it's about, if it's one.
    pub on: Option<String>,
    pub wish: Wish,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wish {
    /// Nothing that the user would have to know in advance: it shows something, runs an automation once,
    /// or pauses one.
    Other,
    Add(Details),
    /// The name of the automation comes first, here and below.
    Change(String, Details),
    Resume(String),
    Remove(String),
}

/// How an automation should be. What's missing stays as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Details {
    pub when: Option<String>,
    pub once: bool,
    /// Whether `when` only says how often. Then what has waited for something goes on waiting for it, and
    /// doesn't suddenly go on for ever. In the window, the user sees and changes both in one text.
    pub keeps_once: bool,
    /// The command that looks first. An empty one means that there's none any more.
    pub look: Option<String>,
    /// Each run is a prompt for the session of the agent that says this.
    pub here: bool,
    pub session: Option<String>,
    pub folder: Option<String>,
    /// Each run is a chat without a project.
    pub chat: bool,
    /// Only new sessions can have one.
    pub model: Option<String>,
    pub zone: Option<String>,
    pub limit: Option<String>,
}

impl Arguments {
    /// Reads everything that comes after `sepulkit`. The error is for the user.
    pub fn read(arguments: &[String]) -> Result<Self, String> {
        let mut words = Vec::new();
        let mut details = Details {
            keeps_once: true,
            ..Details::default()
        };
        let (mut on, mut is_text) = (None, false);
        let mut arguments = arguments.iter().map(String::as_str);
        while let Some(argument) = arguments.next() {
            if is_text || argument == "-" || !argument.starts_with(['-', UNKNOWN]) {
                words.push(argument);
                continue;
            }
            let (name, given) = match argument.split_once('=') {
                Some((name, given)) => (name, Some(given)),
                // `-fproject`
                None if !argument.starts_with("--") && argument.is_char_boundary(2) => {
                    let (name, given) = argument.split_at(2);
                    (name, Some(given).filter(|given| !given.is_empty()))
                }
                None => (argument, None),
            };
            let mut ignored = None;
            let place = match name {
                "--" => {
                    is_text = true;
                    continue;
                }
                "-h" | "--help" | "-V" | "--version" => {
                    let wish = Wish::Other;
                    return Ok(Self { on, wish });
                }
                "--json" | "--no-wait" if given.is_none() => continue,
                "--once" if given.is_none() => {
                    details.once = true;
                    continue;
                }
                "--here" if given.is_none() => {
                    details.here = true;
                    continue;
                }
                "--chat" if given.is_none() => {
                    details.chat = true;
                    continue;
                }
                "--on" => &mut on,
                "--when" => &mut details.when,
                "--if" => &mut details.look,
                "--session" => &mut details.session,
                "-f" | "--folder" => &mut details.folder,
                "-m" | "--model" => &mut details.model,
                "--zone" => &mut details.zone,
                "--limit" => &mut details.limit,
                // The user doesn't have to know this in advance.
                "--name" => &mut ignored,
                _ => return Err(UNCLEAR.into()),
            };
            let value = given.or_else(|| arguments.next());
            *place = value.map(str::to_owned);
        }
        let mut words = words.into_iter();
        let is_it = matches!(words.next(), Some("automation" | "automations"));
        let (what, name) = (words.next(), words.next().map(str::to_owned));
        // Without a name, `sepulkit` refuses it.
        let wish = match (what, name) {
            _ if !is_it => Wish::Other,
            (Some("add"), Some(_)) => Wish::Add(details),
            (Some("change" | "resume" | "remove" | "rm"), Some(name)) if name.contains(UNKNOWN) => {
                return Err(UNCLEAR.into());
            }
            (Some("change"), Some(name)) => Wish::Change(name, details),
            (Some("resume"), Some(name)) => Wish::Resume(name),
            (Some("remove" | "rm"), Some(name)) => Wish::Remove(name),
            _ => Wish::Other,
        };
        Ok(Self { on, wish })
    }
}

impl Details {
    /// Changes everything except for the place. `now` is in the time zone of whoever wants this.
    pub fn apply(&self, definition: &mut AutomationDefinition, now: &Zoned) -> Result<(), String> {
        let mut extra = DefinitionExtra::of(definition);
        if let Some(look) = &self.look {
            extra.look = Some(look.clone()).filter(|look| !look.trim().is_empty());
        }
        if let Some(limit) = &self.limit {
            extra.limit = read_limit(limit)?;
        }
        if self.when.is_some() || extra.zone.is_none() {
            extra.zone = Some(when::name_of(now.time_zone()).to_owned());
        }
        extra.put_into(definition);
        let is_new = definition.triggers.is_empty();
        let waits_for_once = !is_new && !repeats(definition) && !is_single(definition);
        let once = self.once || self.keeps_once && waits_for_once;
        match &self.when {
            Some(when) => set_when(definition, &When::read(when, now)?, once),
            None if self.once => set_once(definition, true),
            None => {}
        }
        Ok(())
    }

    /// Whether an agent that sets this up means its own session. What runs only once is nearly always
    /// something that it waits for, or that it wants to do later. In a new session, nobody would know
    /// what that's about, and small models forget to say `--here`.
    pub fn is_here(&self, new: &AutomationDefinition) -> bool {
        let has_place = self.session.is_some() || self.folder.is_some() || self.chat;
        let is_elsewhere = has_place || self.model.is_some();
        self.here || !is_elsewhere && !repeats(new)
    }

    /// Whether a part of what matters is only known once the command runs.
    pub fn is_unclear(&self) -> bool {
        let texts = [&self.when, &self.folder, &self.zone, &self.limit];
        texts.into_iter().flatten().any(|it| it.contains(UNKNOWN))
    }
}

/// `100`, or `none`.
fn read_limit(text: &str) -> Result<Option<u32>, String> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let number = text.parse().ok().filter(|limit| *limit > 0);
    let problem = || {
        format!(
            "\"{text}\" isn't a limit. That's a whole number of credits for each day, such as {LIMIT}, \
             or \"none\"."
        )
    };
    number.map(Some).ok_or_else(problem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automations::{define, describe_when, repeats};

    fn read(line: &str) -> Result<Arguments, String> {
        let arguments = line.split('|').map(str::to_owned);
        Arguments::read(&arguments.collect::<Vec<_>>())
    }

    #[test]
    fn it_finds_out_what_a_command_would_do() {
        let add = |line: &str| match read(line).unwrap().wish {
            Wish::Add(details) => details,
            wish => panic!("{line}: {wish:?}"),
        };
        let news = "automation|add|News|--when|every day at 9|Look|at|--if=gh x|it|-fa/b|-mgpt";
        let news = add(news);
        let expected = Details {
            when: Some("every day at 9".into()),
            look: Some("gh x".into()),
            folder: Some("a/b".into()),
            model: Some("gpt".into()),
            keeps_once: true,
            ..Details::default()
        };
        assert_eq!(news, expected);
        assert!(add("--json|automations|add|--once|--when|in 5 minutes|x|--here|-").once);
        // After this, everything belongs to the prompt.
        assert!(!add("automation|add|x|--when|every hour|--|--once|--help").once);

        let on = read("--on|server|automation|rm|News").unwrap();
        let expected = Arguments {
            on: Some("server".into()),
            wish: Wish::Remove("News".into()),
        };
        assert_eq!(on, expected);
        for harmless in [
            "automation",
            "automation|list",
            "automation|run|News|--no-wait",
            "automation|pause|News",
            "automation|add",
            "automation|add|News|--when|every hour|--help",
            "new|automation|add|News",
        ] {
            assert_eq!(read(harmless).unwrap().wish, Wish::Other, "{harmless}");
        }
        for unclear in [
            "automation|add|News|\0|--when|in 5 minutes",
            "automation|add|News|--when|in 5 minutes|--unheard-of",
            "automation|add|News|--when|in 5 minutes|--once=no|x",
            "automation|change|Build \0|--when|every hour",
            "automation|resume|Build \0",
            "automation|rm|\0 build",
        ] {
            assert!(read(unclear).is_err(), "{unclear}");
        }
        assert!(add("automation|add|News|--when|every \0 minutes|--|\0").is_unclear());
        assert!(!add("automation|add|News|--when|in 5 minutes|--|\0").is_unclear());
    }

    #[test]
    fn what_runs_once_goes_on_where_it_was_set_up() {
        let now: Zoned = "2026-12-29T18:53:36+01:00[Europe/Berlin]".parse().unwrap();
        for (line, expected) in [
            ("--when|tomorrow at 9:00", true),
            ("--when|every minute|--once", true),
            ("--when|every minute, until it has run once", true),
            ("--when|every minute", false),
            ("--when|every minute|--here", true),
            ("--when|tomorrow at 9:00|--folder|.", false),
            ("--when|tomorrow at 9:00|--session|other", false),
            ("--when|tomorrow at 9:00|--model|gpt", false),
        ] {
            let read = read(&format!("automation|add|A|{line}|Look")).unwrap();
            let Wish::Add(details) = read.wish else {
                panic!("{line}");
            };
            let mut new = define("A", "Look");
            details.apply(&mut new, &now).unwrap();
            assert_eq!(details.is_here(&new), expected, "{line}");
        }
    }

    #[test]
    fn what_is_not_said_stays_as_it_is() {
        let now: Zoned = "2026-12-29T18:53:36+01:00[Europe/Berlin]".parse().unwrap();
        let mut definition = define("News", "Look");
        let mut change = |details: Details| {
            details.apply(&mut definition, &now)?;
            let words = describe_when(&definition, None, &now);
            let extra = DefinitionExtra::of(&definition);
            Ok::<_, String>((words, repeats(&definition), extra))
        };
        let some = |text: &str| Some(text.to_owned());
        let (words, repeats, extra) = change(Details {
            when: some("every weekday at 9"),
            look: some("gh x"),
            limit: some("none"),
            ..Details::default()
        })
        .unwrap();
        assert_eq!((words.as_str(), repeats), ("every weekday at 9:00", true));
        assert_eq!((extra.look, extra.limit), (some("gh x"), None));
        assert_eq!(extra.zone.as_deref(), Some("Europe/Berlin"));

        let (words, repeats, extra) = change(Details {
            once: true,
            look: some(""),
            ..Details::default()
        })
        .unwrap();
        let expected = "every weekday at 9:00, until it has run once";
        assert_eq!((words.as_str(), repeats), (expected, false));
        assert_eq!((extra.look, extra.limit), (None, None));

        // Whoever only says how often it should look still waits for the same.
        let every_hour = |keeps_once| Details {
            when: some("every hour"),
            keeps_once,
            ..Details::default()
        };
        assert!(!change(every_hour(true)).unwrap().1);
        // The window shows the end as well. If the user has removed it, it goes on for ever.
        assert!(change(every_hour(false)).unwrap().1);
        let tomorrow = Details {
            when: some("tomorrow at 9:00"),
            keeps_once: true,
            ..Details::default()
        };
        assert!(!change(tomorrow).unwrap().1);
        // At a single time, nobody has waited for anything.
        assert!(change(every_hour(true)).unwrap().1);
        for (when, limit) in [(some("now and then"), None), (None, some("0"))] {
            let details = Details {
                when,
                limit,
                ..Details::default()
            };
            assert!(change(details).is_err());
        }
    }
}
