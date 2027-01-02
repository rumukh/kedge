//! Which agent would get a prompt from a call of `sepulkit`, and which models it chooses, read from its
//! arguments.
//!
//! The check of commands has to know that before the command runs: where the user is asked, no agent may
//! get around that by letting another one do it where nothing asks them. And a model of another company has
//! another price, and that company gets to read what it's told. So this reads the arguments like `sepulkit`
//! itself, and tests there compare the two.

/// Stands for a part of an argument that only running the command would tell.
pub const UNKNOWN: char = '\0';

/// A prompt for an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Work {
    /// The other device that it's on, if it's one.
    pub on: Option<String>,
    pub whom: Whom,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Whom {
    /// A new one. If there's a session with this ID already, it's the one of that.
    New(Option<String>),
    /// The one of the session that's called like this. An [`UNKNOWN`] in there stands for any text.
    Of(String),
}

/// The models that a call chooses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Models {
    /// See [`Work::on`].
    pub on: Option<String>,
    pub whose: Whose,
    /// As somebody writes them, such as `opus` or `anthropic/opus:high`. An [`UNKNOWN`] in there stands for
    /// any text. Without any, it's the usual one that answers a [question](Whose::Question).
    pub names: Vec<String>,
}

/// Who gets the model that a call chooses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Whose {
    Agent(Whom),
    /// A single question, without any agent.
    Question,
    /// All new sessions from then on.
    Usual,
}

/// What the arguments say, as far as it matters here.
#[derive(Default)]
struct Line<'a> {
    words: Vec<&'a str>,
    on: Option<String>,
    id: Option<String>,
    session: Option<String>,
    model: Option<String>,
    /// It has an option that isn't known here.
    is_unclear: bool,
}

impl<'a> Line<'a> {
    /// Reads everything that comes after `sepulkit`. `None` if it only shows something about itself.
    fn read(arguments: &'a [String]) -> Option<Self> {
        let mut line = Self::default();
        let mut ignored = None;
        let mut arguments = arguments.iter().map(String::as_str);
        while let Some(argument) = arguments.next() {
            if argument == "--" {
                line.words.extend(arguments.by_ref());
                break;
            }
            if argument == "-" || !argument.starts_with('-') {
                line.words.push(argument);
                continue;
            }
            // There, `-s` is a session, and everywhere else, it's `--steer`.
            let is_about_models = matches!(line.words.first(), Some(&("model" | "models")));
            let (name, given) = match argument.strip_prefix("--") {
                Some(name) => match name.split_once('=') {
                    Some((name, given)) => (name, Some(given)),
                    None => (name, None),
                },
                // `-smgpt` is `-s -m gpt`, and so is `-sm=gpt`.
                None => {
                    let without_value: &[char] = match is_about_models {
                        true => &['a'],
                        false => &['s', 'y'],
                    };
                    let letters = argument[1..].trim_start_matches(without_value);
                    let first = letters.chars().next().map_or(0, char::len_utf8);
                    let (name, given) = letters.split_at(first);
                    let given = given.strip_prefix('=').unwrap_or(given);
                    (name, Some(given).filter(|given| !given.is_empty()))
                }
            };
            let place = match name {
                "on" => &mut line.on,
                "id" => &mut line.id,
                "m" | "model" => &mut line.model,
                "f" | "folder" | "attach" => &mut ignored,
                "s" | "session" if is_about_models => &mut line.session,
                "all" if is_about_models => continue,
                "h" | "help" | "V" | "version" => return None,
                "" | "json" | "no-wait" | "yes" | "steer" | "allow-all" | "yolo" => continue,
                _ => {
                    line.is_unclear = true;
                    continue;
                }
            };
            *place = given.or_else(|| arguments.next()).map(str::to_owned);
        }
        Some(line)
    }
}

impl Work {
    /// Reads everything that comes after `sepulkit`, and what it gets through a pipe. `None` if no agent
    /// gets a prompt from that.
    pub fn read(arguments: &[String], input: &[String]) -> Option<Self> {
        let Line {
            words,
            on,
            id,
            is_unclear,
            ..
        } = Line::read(arguments)?;
        let mut words = words.into_iter();
        let whom = match (words.next(), words.next()) {
            // Without a prompt, it's only a new session.
            (Some("new" | "chat"), Some(_)) => Whom::New(id),
            // Or a conversation that begins in a new one.
            (Some("chat"), None) => Talk::read(Whom::New(id), input).prompted()?,
            // Without one, `sepulkit` refuses it. But this may stand for several words.
            (Some("prompt"), Some(session)) if session.contains(UNKNOWN) || words.len() > 0 => {
                Whom::Of(session.into())
            }
            (Some("open"), Some(session)) => {
                Talk::read(Whom::Of(session.into()), input).prompted()?
            }
            (None, _) => Talk::read(Whom::Of(LATEST.into()), input).prompted()?,
            _ => return None,
        };
        let whom = match is_unclear {
            true => Whom::Of(UNKNOWN.into()),
            false => whom,
        };
        Some(Self { on, whom })
    }
}

impl Models {
    /// Like [`Work::read`]. `None` if it has nothing to do with models. What `sepulkit automation` does is
    /// [somewhere else](crate::automations::Arguments).
    pub fn read(arguments: &[String], input: &[String]) -> Option<Self> {
        let Line {
            words,
            on,
            id,
            session,
            model,
            is_unclear,
        } = Line::read(arguments)?;
        let mut words = words.into_iter();
        let (whose, names) = match words.next() {
            Some("ask") => {
                let names = model.into_iter().collect();
                let whose = Whose::Question;
                return Some(Self { on, whose, names });
            }
            Some("model" | "models") => {
                let whose = session.map_or(Whose::Usual, |it| Whose::Agent(Whom::Of(it)));
                (whose, words.next().map(str::to_owned).into_iter().collect())
            }
            Some("new") => (Whose::Agent(Whom::New(id)), model.into_iter().collect()),
            Some("chat") if words.next().is_some() => {
                (Whose::Agent(Whom::New(id)), model.into_iter().collect())
            }
            Some("chat") => {
                let (whose, names) = Talk::read(Whom::New(id), input).choices();
                (whose, model.into_iter().chain(names).collect())
            }
            Some("prompt") => {
                let whom = Whom::Of(words.next()?.into());
                (Whose::Agent(whom), model.into_iter().collect())
            }
            Some("open") => Talk::read(Whom::Of(words.next()?.into()), input).choices(),
            None => Talk::read(Whom::Of(LATEST.into()), input).choices(),
            _ => return None,
        };
        let whose = match whose {
            Whose::Agent(_) if is_unclear => Whose::Agent(Whom::Of(UNKNOWN.into())),
            whose => whose,
        };
        (!names.is_empty()).then_some(Self { on, whose, names })
    }
}

/// Without a word about it, a talk begins in the latest session of this folder, or in a new one.
const LATEST: &str = "last";

/// A talk whose lines come through a pipe. They're like those that a user writes: with a slash, a line is for
/// `sepulkit` itself.
struct Talk {
    whom: Whom,
    has_prompt: bool,
    models: Vec<String>,
}

impl Talk {
    /// It begins with this one.
    fn read(whom: Whom, input: &[String]) -> Self {
        let (mut has_prompt, mut moves_on, mut models) = (false, false, Vec::new());
        // Not every shell makes a line end of `\n` in a text.
        let lines = input.iter().flat_map(|text| text.split(['\n', '\r']));
        for line in lines.flat_map(|line| line.split(r"\n")) {
            let line = line.trim();
            let (first, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            match first {
                "" => {}
                "/queue" => has_prompt |= !rest.is_empty(),
                "/open" | "/new" | "/delete" => moves_on = true,
                "/model" | "/models" if !rest.is_empty() => models.push(rest.trim().into()),
                _ => has_prompt |= !first.starts_with('/'),
            }
        }
        Self {
            whom: match moves_on {
                // Then nobody can say which of them gets what, and it hardly ever happens.
                true => Whom::Of(UNKNOWN.into()),
                false => whom,
            },
            has_prompt,
            models,
        }
    }

    fn prompted(self) -> Option<Whom> {
        self.has_prompt.then_some(self.whom)
    }

    fn choices(self) -> (Whose, Vec<String>) {
        (Whose::Agent(self.whom), self.models)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(line: &str, input: &[&str]) -> (Vec<String>, Vec<String>) {
        let arguments = line.split('|').filter(|it| !it.is_empty());
        let input = input.iter().map(ToString::to_string);
        (arguments.map(str::to_owned).collect(), input.collect())
    }

    /// `on: ` for another device, and then who it is: `+` for a new agent.
    fn show(on: Option<String>, whom: Whom) -> String {
        let on = on.map(|on| format!("{on}: ")).unwrap_or_default();
        match whom {
            Whom::New(id) => format!("{on}+{}", id.unwrap_or_default()),
            Whom::Of(session) => format!("{on}{session}"),
        }
    }

    fn read(line: &str, input: &[&str]) -> Option<String> {
        let (arguments, input) = split(line, input);
        let Work { on, whom } = Work::read(&arguments, &input)?;
        Some(show(on, whom))
    }

    #[test]
    fn it_finds_out_who_gets_a_prompt() {
        for (line, expected) in [
            ("prompt|abc|Go on", Some("abc")),
            ("prompt|abc|-", Some("abc")),
            ("--json|prompt|--steer|abc|Go|on", Some("abc")),
            ("prompt|-sm|gpt|abc|--id|1|Go", Some("abc")),
            ("prompt|-smgpt|--model=x:high|abc|-y|Go", Some("abc")),
            ("prompt|--on|server|abc|Go", Some("server: abc")),
            ("--on=server|new|Go", Some("server: +")),
            ("new|Go", Some("+")),
            ("chat|Go", Some("+")),
            ("--on|server|chat|--id|abc|-", Some("server: +abc")),
            ("new|-f|../x|--no-wait|--id=abc|Go", Some("+abc")),
            ("prompt|--attach|a=b.ogg|abc|--attach=c|Go", Some("abc")),
            ("--allow-all|new|-", Some("+")),
            // After this, everything is part of the prompt.
            ("prompt|abc|--|--on|server|--help", Some("abc")),
            ("prompt|--|abc|--help", Some("abc")),
            // Only running these would tell.
            ("prompt|\0|Go", Some("\0")),
            ("prompt|\0", Some("\0")),
            ("prompt|Review \0|Go", Some("Review \0")),
            ("prompt|abc|\0", Some("abc")),
            ("prompt|abc|--unheard-of|Go", Some("\0")),
            ("new|-x|Go", Some("\0")),
            ("new|--id|\0|Go", Some("+\0")),
            // Nobody gets anything from these.
            ("new", None),
            ("chat", None),
            ("new|--id|abc|-f|x", None),
            ("prompt|abc", None),
            ("prompt", None),
            ("prompt|abc|Go|--help", None),
            ("new|-h|Go", None),
            ("--version", None),
            ("", None),
            ("open|abc", None),
            ("resume|abc", None),
            ("queue|abc|start|1", None),
            ("wait|abc|--yes", None),
            ("list|new", None),
            ("rename|prompt|abc|Go", None),
        ] {
            assert_eq!(read(line, &[]).as_deref(), expected, "{line}");
        }
    }

    #[test]
    fn it_finds_out_which_models_are_chosen_and_who_gets_them() {
        // `?` for a question, and `*` for all new sessions.
        let read = |line: &str, input: &[&str]| {
            let (arguments, input) = split(line, input);
            let Models { on, whose, names } = Models::read(&arguments, &input)?;
            let whom = match whose {
                Whose::Agent(whom) => whom,
                Whose::Question => Whom::Of("?".into()),
                Whose::Usual => Whom::Of("*".into()),
            };
            Some(format!("{} = {}", show(on, whom), names.join(", ")))
        };
        for (line, input, expected) in [
            ("new|-m|opus|Go", &[][..], Some("+ = opus")),
            ("new|-m|opus|--id|abc", &[], Some("+abc = opus")),
            ("chat|-m|opus|Go", &["/model x"], Some("+ = opus")),
            ("chat|-m|opus", &["/model x"], Some("+ = opus, x")),
            ("chat", &["/open other\n/model x"], Some("\0 = x")),
            ("chat", &["Go"], None),
            ("new|Go|--model=x/opus:high", &[], Some("+ = x/opus:high")),
            ("prompt|abc|-smx/opus|Go", &[], Some("abc = x/opus")),
            ("prompt|-m=x|abc|Go", &[], Some("abc = x")),
            ("--on|server|ask|What?|-m|x", &[], Some("server: ? = x")),
            ("ask|-m|\0|What?", &[], Some("? = \0")),
            ("new|--unheard-of|-m|x|Go", &[], Some("\0 = x")),
            ("model|x/opus", &[], Some("* = x/opus")),
            ("model|x|--on=server|-s|abc", &[], Some("server: abc = x")),
            ("models|-s|abc|x", &[], Some("abc = x")),
            ("model|-as|abc|x", &[], Some("abc = x")),
            ("model|--session=\0|x|--all", &[], Some("\0 = x")),
            (
                "open|abc",
                &["/model x\nGo", r"/models  y:low \n/model"],
                Some("abc = x, y:low"),
            ),
            ("open|abc", &["/open other\n/model x"], Some("\0 = x")),
            ("", &["/model x"], Some("last = x")),
            // Without a word about it, another device may take any.
            ("ask|What?", &["/model x"], Some("? = ")),
            // These choose none, and after the two dashes, it's the prompt.
            ("new|Go", &[], None),
            ("new|Go|--|-m|x", &[], None),
            ("model", &[], None),
            ("models|-a|-s|abc", &[], None),
            ("open|abc", &["/model", "Which model x?"], None),
            ("list|-m|x", &[], None),
            ("new|-m|x|--help", &[], None),
        ] {
            assert_eq!(read(line, input).as_deref(), expected, "{line} {input:?}");
        }
    }

    #[test]
    fn a_talk_gives_on_what_comes_through_the_pipe() {
        for (line, input, expected) in [
            ("open|abc", &["Go on"][..], Some("abc")),
            ("open|abc", &["/model x", "/queue Go"], Some("abc")),
            (
                "--on|server|open|abc",
                &["\n Go\n/wait\n"],
                Some("server: abc"),
            ),
            ("open|abc", &["\0"], Some("abc")),
            ("open|abc", &["/open other\nGo"], Some("\0")),
            ("open|abc", &["/new", "Go"], Some("\0")),
            ("chat|--id|abc", &["Go"], Some("+abc")),
            ("chat", &["/open other\nGo"], Some("\0")),
            ("chat", &["/quit"], None),
            ("open|abc", &[r"/wait\nGo"], Some("abc")),
            ("", &["Go"], Some("last")),
            ("--json|--yolo", &["Go"], Some("last")),
            ("open|abc", &["/wait", "/queue", "/open other\n/more"], None),
            ("open|abc", &["", " \n"], None),
            ("--help", &["Go"], None),
            // They only read it if the prompt is a `-`, and it's the same for everybody.
            ("list", &["Go"], None),
        ] {
            assert_eq!(read(line, input).as_deref(), expected, "{line} {input:?}");
        }
    }
}
