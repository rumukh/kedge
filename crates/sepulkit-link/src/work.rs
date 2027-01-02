//! Which agent would get a prompt from a call of `sepulkit`, read from its arguments.
//!
//! The check of commands has to know that before the command runs: where the user is asked, no agent may
//! get around that by letting another one do it where nothing asks them. So this reads the arguments like
//! `sepulkit` itself, and a test there compares the two.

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

impl Work {
    /// Reads everything that comes after `sepulkit`, and what it gets through a pipe. `None` if no agent
    /// gets a prompt from that.
    pub fn read(arguments: &[String], input: &[String]) -> Option<Self> {
        let (mut words, mut on, mut id) = (Vec::new(), None, None);
        let (mut ignored, mut is_unclear) = (None, false);
        let mut arguments = arguments.iter().map(String::as_str);
        while let Some(argument) = arguments.next() {
            if argument == "--" {
                words.extend(arguments.by_ref());
                break;
            }
            if argument == "-" || !argument.starts_with('-') {
                words.push(argument);
                continue;
            }
            let (name, given) = match argument.strip_prefix("--") {
                Some(name) => match name.split_once('=') {
                    Some((name, given)) => (name, Some(given)),
                    None => (name, None),
                },
                // `-smgpt` is `-s -m gpt`.
                None => {
                    let letters = argument[1..].trim_start_matches(['s', 'y']);
                    let first = letters.chars().next().map_or(0, char::len_utf8);
                    let (name, given) = letters.split_at(first);
                    (name, Some(given).filter(|given| !given.is_empty()))
                }
            };
            let place = match name {
                "on" => &mut on,
                "id" => &mut id,
                "m" | "model" | "f" | "folder" | "attach" => &mut ignored,
                "h" | "help" | "V" | "version" => return None,
                "" | "json" | "no-wait" | "yes" | "steer" | "allow-all" | "yolo" => continue,
                _ => {
                    is_unclear = true;
                    continue;
                }
            };
            *place = given.or_else(|| arguments.next()).map(str::to_owned);
        }
        let mut words = words.into_iter();
        let whom = match (words.next(), words.next()) {
            // Without a prompt, it's only a new session.
            (Some("new" | "chat"), Some(_)) => Whom::New(id),
            // Or a conversation that begins in a new one.
            (Some("chat"), None) => match in_talk("", input)? {
                "" => Whom::New(id),
                elsewhere => Whom::Of(elsewhere.into()),
            },
            // Without one, `sepulkit` refuses it. But this may stand for several words.
            (Some("prompt"), Some(session)) if session.contains(UNKNOWN) || words.len() > 0 => {
                Whom::Of(session.into())
            }
            (Some("open"), Some(session)) => Whom::Of(in_talk(session, input)?.into()),
            // The latest one of this folder, or a new one.
            (None, _) => Whom::Of(in_talk("last", input)?.into()),
            _ => return None,
        };
        let whom = match is_unclear {
            true => Whom::Of(UNKNOWN.into()),
            false => whom,
        };
        Some(Self { on, whom })
    }
}

/// The session whose agent gets a prompt from a talk that begins in this one, if any does. What comes through
/// the pipe are lines like those that a user writes. With a slash, they're for `sepulkit` itself.
fn in_talk<'a>(session: &'a str, input: &[String]) -> Option<&'a str> {
    // Not every shell makes a line end of `\n` in a text.
    let lines = input.iter().flat_map(|text| text.split(['\n', '\r']));
    let lines = lines.flat_map(|line| line.split(r"\n"));
    let (mut has_prompt, mut moves_on) = (false, false);
    for line in lines {
        let mut words = line.split_whitespace();
        match words.next() {
            None => {}
            Some("/queue") => has_prompt |= words.next().is_some(),
            Some("/open") => moves_on = true,
            Some(word) => has_prompt |= !word.starts_with('/'),
        }
    }
    // Then nobody can say which of them gets what, and it hardly ever happens.
    let session = if moves_on { "\0" } else { session };
    has_prompt.then_some(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `on: ` for another device, and then who gets the prompt: `+` for a new agent.
    fn read(line: &str, input: &[&str]) -> Option<String> {
        let arguments = line.split('|').filter(|it| !it.is_empty());
        let arguments: Vec<String> = arguments.map(str::to_owned).collect();
        let input: Vec<String> = input.iter().map(ToString::to_string).collect();
        let Work { on, whom } = Work::read(&arguments, &input)?;
        let on = on.map(|on| format!("{on}: ")).unwrap_or_default();
        Some(match whom {
            Whom::New(id) => format!("{on}+{}", id.unwrap_or_default()),
            Whom::Of(session) => format!("{on}{session}"),
        })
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
