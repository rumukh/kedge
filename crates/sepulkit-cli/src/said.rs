//! Everything that somebody has told an agent, word for word.

use std::fmt;

use ahp_types::errors::json_rpc_error_codes::METHOD_NOT_FOUND;
use sepulkit_link::extension::{FIND_PROMPTS, FindPrompts, FoundPrompt, FoundPrompts, SaidBy};
use sepulkit_text::safe;

use crate::{
    calls::{is_end_of_id, moment},
    images,
    link::{Link, Result, Talk},
    work::{is_agent, short_id},
};

/// In characters. What people decide is mostly shorter, so the list has all of it.
const LONGEST: usize = 200;

/// From which turn to which one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turns {
    /// How their IDs end.
    first: String,
    last: String,
}

impl Turns {
    /// Reads `3fa2c1ab..7be01d22`, or only one of these.
    pub fn read(text: &str) -> Option<Self> {
        let (first, last) = text.split_once("..").unwrap_or((text, text));
        (is_end_of_id(first) && is_end_of_id(last)).then(|| Self {
            first: first.into(),
            last: last.into(),
        })
    }
}

impl fmt::Display for Turns {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.first == self.last {
            true => write!(f, "{}", self.first),
            false => write!(f, "{}..{}", self.first, self.last),
        }
    }
}

/// What was said in these turns, or in all of them. If the last answer wasn't everything, it goes on where
/// that one has ended.
pub async fn page(
    link: &mut Link,
    talk: &Talk,
    turns: Option<&Turns>,
    next: Option<String>,
) -> Result<FoundPrompts> {
    let params = FindPrompts {
        channel: talk.chat.clone(),
        first: next.or_else(|| turns.map(|turns| turns.first.clone())),
        last: turns.map(|turns| turns.last.clone()),
    };
    let found = link.try_to(FIND_PROMPTS, params).await?;
    let mut found: FoundPrompts = found.map_err(|failure| match failure.code() {
        Some(METHOD_NOT_FOUND) => link.too_old(),
        _ => failure.to_string(),
    })?;
    for prompt in &mut found.prompts {
        prompt.text = with_short_names(&prompt.text);
    }
    Ok(found)
}

/// The host names an image by its address, and this program by the start of its ID.
fn with_short_names(text: &str) -> String {
    let lines = text.split('\n').map(|line| match images::in_line(line) {
        Some(image) => format!("[image {image}]"),
        None => line.to_owned(),
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// A line for each: the end of the ID of its turn, when it was, and how it begins. Also says whether that's all of
/// each one.
pub fn list(prompts: &[FoundPrompt]) -> (String, bool) {
    let mut are_whole = true;
    let lines = prompts.iter().map(|prompt| {
        let words: Vec<&str> = prompt.text.split_whitespace().collect();
        let text = words.join(" ");
        are_whole &= text.chars().count() <= LONGEST;
        let text = safe::short(&text, LONGEST);
        let about = match (prompt.by, &prompt.call) {
            (SaidBy::User, None) => String::new(),
            _ => format!("({}) ", who(prompt)),
        };
        format!("{}  {about}{text}\n", when(prompt))
    });
    (lines.collect(), are_whole)
}

/// All of each one, with a line above it and an empty one below.
pub fn whole(prompts: &[FoundPrompt]) -> String {
    let texts = prompts.iter().map(|prompt| {
        let (when, who) = (when(prompt), who(prompt));
        format!("{when}  {who}\n{}\n\n", prompt.text)
    });
    texts.collect()
}

fn when(prompt: &FoundPrompt) -> String {
    format!("{}  {}", short_id(&prompt.turn), moment(&prompt.at))
}

fn who(prompt: &FoundPrompt) -> String {
    let who = match prompt.by {
        SaidBy::User if is_agent() => "the user",
        SaidBy::User => "you",
        SaidBy::Other => "not the user",
        SaidBy::Agent => "the agent",
    };
    match &prompt.call {
        Some(call) => format!("{who}, to call {}", short_id(call)),
        None => who.into(),
    }
}

#[cfg(test)]
mod tests {
    use sepulkit_link::extension::BLOB;

    use super::*;

    fn prompt(by: SaidBy, call: Option<&str>, text: &str) -> FoundPrompt {
        FoundPrompt {
            turn: "0198c2de-0000-7000-8000-00013fa2c1ab".into(),
            at: "yesterday".into(),
            by,
            call: call.map(Into::into),
            text: text.into(),
        }
    }

    #[test]
    fn one_id_is_a_turn_and_two_are_all_in_between() {
        let turns = |first: &str, last: &str| {
            let (first, last) = (first.into(), last.into());
            Some(Turns { first, last })
        };
        assert_eq!(Turns::read("3fa2c1ab"), turns("3fa2c1ab", "3fa2c1ab"));
        assert_eq!(
            Turns::read("3fa2c1ab..7be01d22"),
            turns("3fa2c1ab", "7be01d22")
        );
        for other in [
            "",
            "last",
            "3fa",
            "3fa2c1ab..",
            "..7be01d22",
            "3fa2c1ab.7be01d22",
        ] {
            assert_eq!(Turns::read(other), None, "{other}");
        }
    }

    #[test]
    fn the_list_has_a_line_for_each_and_the_rest_word_for_word() {
        let call = Some("0198c2de-0000-7000-8000-00012b68b7aa");
        let prompts = [
            prompt(SaidBy::User, None, "Use UTC.\n\nAlways."),
            prompt(SaidBy::Other, None, "Go on."),
            prompt(SaidBy::User, call, "Never do that."),
            prompt(SaidBy::User, None, &"é".repeat(300)),
        ];
        assert!(list(&prompts[..3]).1);
        let (list, are_whole) = list(&prompts);
        assert!(!are_whole);
        let lines: Vec<&str> = list.lines().collect();
        assert_eq!(
            lines[..3],
            [
                "3fa2c1ab  yesterday  Use UTC. Always.",
                "3fa2c1ab  yesterday  (not the user) Go on.",
                "3fa2c1ab  yesterday  (you, to call 2b68b7aa) Never do that.",
            ]
        );
        assert_eq!(lines.len(), 4);
        assert!(lines[3].chars().count() < 230, "{}", lines[3]);
        assert_eq!(
            whole(&prompts[..1]),
            "3fa2c1ab  yesterday  you\nUse UTC.\n\nAlways.\n\n"
        );
    }

    #[test]
    fn images_are_named_where_they_were() {
        let text = format!("Look.\n[{BLOB}{}]\n", "0a".repeat(32));
        assert_eq!(with_short_names(&text), "Look.\n[image 0a0a0a0a]\n");
    }
}
