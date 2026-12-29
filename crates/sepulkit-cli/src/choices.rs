//! What the host only does by itself if the user wants it, see [`sepulkit_link::choices`].

use std::time::Instant;

use clap::ValueEnum;
use sepulkit_link::{
    choices::{CHOOSE, Choice, Choices, Choose, What},
    extension::HOST,
};
use serde_json::Value;

use crate::{
    args::{Setting, Switch},
    link::{Link, Result},
    once::{TOO_SOON, read_answer},
    work::only_for_users,
};

pub fn of(link: &Link) -> Result<&Choices> {
    let too_old = || match link.there() {
        Some(device) => format!("The Sepulkit on {device} is too old for that."),
        None => "The host is too old for that.".into(),
    };
    link.host().choices.as_ref().ok_or_else(too_old)
}

/// How everything is, or only this one. `settings` is the command that changes it.
pub fn describe(link: &Link, only: Option<What>, settings: &str) -> Result<Vec<String>> {
    let choices = of(link)?;
    let shown = What::ALL.into_iter();
    let shown = shown.filter(|what| only.is_none_or(|only| only == *what));
    let lines = shown.flat_map(|what| {
        let (now, other) = match choices.of(what).is_on() {
            true => ("on", "off"),
            false => ("off", "on"),
        };
        [
            format!("{}: {now}", what.title()),
            format!("  {}", choices.describe(what)),
            format!(
                "  `{settings} {} {other}` switches it {other}.",
                what.name()
            ),
        ]
    });
    Ok(lines.collect())
}

/// Returns when it's saved.
pub async fn change(link: &mut Link, what: What, is_on: bool) -> Result<()> {
    only_for_users()?;
    of(link)?;
    let params = Choose {
        channel: HOST.into(),
        what,
        choice: is_on.into(),
    };
    link.request::<Value>(CHOOSE, params).await.map(drop)
}

/// The user has seen the question, so it doesn't have to come again. Nobody waits for that.
pub fn mark_asked(link: &Link, what: What) {
    let params = Choose {
        channel: HOST.into(),
        what,
        choice: Choice::Asked,
    };
    let client = link.client();
    tokio::spawn(async move { client.request::<Value>(CHOOSE, params).await });
}

/// What somebody has written behind `/settings`: nothing, a name, or also what it should be.
pub fn read(text: &str) -> Result<(Option<What>, Option<bool>)> {
    let mut words = text.split_whitespace();
    let what = words.next().map(|name| Setting::from_str(name, true));
    let value = words.next().map(|value| Switch::from_str(value, true));
    match (what.transpose(), value.transpose(), words.next()) {
        (Ok(what), Ok(value), None) => Ok((what.map(|it| it.0), value.map(Switch::is_on))),
        _ => {
            let names = What::ALL.map(What::name).join(" and ");
            Err(format!(
                "It's /settings NAME on, or /settings NAME off. The names are {names}."
            ))
        }
    }
}

/// Asks a new user, one thing after the other. That's over as soon as they write a prompt, because
/// then they want to work.
#[derive(Default)]
pub struct Asking {
    is_over: bool,
    /// They've seen these.
    seen: Vec<What>,
    /// The one that waits for an answer, and since when it's on the screen.
    open: Option<(What, Instant)>,
}

impl Asking {
    /// Lines with the next question, if it's time for one. `on` is for [`Choices::questions`].
    pub fn next(&mut self, choices: &Choices, on: &str) -> Option<(What, Vec<String>)> {
        if self.is_over || self.open.is_some() {
            return None;
        }
        let is_new = |what| choices.of(what) == Choice::Open && !self.seen.contains(&what);
        let mut questions = choices.questions(on).into_iter();
        let question = questions.find(|it| is_new(it.what))?;
        let what = question.what;
        self.seen.push(what);
        self.open = Some((what, Instant::now()));

        let mut lines = vec![question.title, format!("  {}", question.text)];
        for is_on in [question.advice, !question.advice] {
            let key = if is_on { "y" } else { "n" };
            let advised = match is_on == question.advice {
                true => " (recommended)",
                false => "",
            };
            lines.push(format!("  {key}  {}{advised}", what.answer(is_on)));
        }
        lines.push("  Or just write your prompt. Then it stays off.".into());
        Some((what, lines))
    }

    /// What should be on or off if this line, which was complete `at` this time, is an answer.
    pub fn read(&self, line: &str, at: Instant) -> Result<Option<(What, bool)>> {
        let Some((what, since)) = self.open else {
            return Ok(None);
        };
        let is_on = match read_answer(line) {
            Some(Ok(())) => true,
            Some(Err(None)) => false,
            // With a reason, it's rather a prompt.
            Some(Err(Some(_))) | None => return Ok(None),
        };
        match at.duration_since(since) > TOO_SOON {
            true => Ok(Some((what, is_on))),
            false => Err(
                "The question has only just come, so your answer doesn't count. Please \
                          answer again."
                    .into(),
            ),
        }
    }

    /// The answer counts now.
    pub fn go_on(&mut self) {
        self.open = None;
    }

    pub fn end(&mut self) {
        self.open = None;
        self.is_over = true;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use sepulkit_link::choices::NotCopied;

    use super::*;

    fn choices(import_all: Choice, keep_cache: Choice) -> Choices {
        let cost = |nanos| {
            let cost = serde_json::json!({ "nanos": nanos, "unit": "copilot_ai_credit" });
            serde_json::from_value(cost).unwrap()
        };
        Choices {
            import_all,
            not_copied: Some(NotCopied {
                sessions: 3,
                bytes: 90_000_000,
            }),
            keep_cache,
            keeping: Some(sepulkit_link::choices::Keeping {
                model: "Claude".into(),
                tokens: 200_000,
                cost: cost(4_000_000_000_u64),
                saved: cost(156_000_000_000),
            }),
        }
    }

    #[test]
    fn one_question_comes_after_the_other() {
        let new = choices(Choice::Open, Choice::Open);
        let mut asking = Asking::default();
        let (what, lines) = asking.next(&new, "").unwrap();
        assert_eq!(what, What::ImportAll);
        assert_eq!(lines[0], "Copy all sessions of Copilot?");
        assert_eq!(
            lines[2..],
            [
                "  n  Only what I open (recommended)",
                "  y  Copy all",
                "  Or just write your prompt. Then it stays off.",
            ]
        );
        assert_eq!(asking.next(&new, ""), None, "it's still open");

        let now = Instant::now();
        assert!(asking.read("y", now).is_err(), "nobody reads that fast");
        let later = now + TOO_SOON + Duration::from_millis(10);
        let answer = |line| asking.read(line, later).unwrap();
        assert_eq!(answer("y"), Some((What::ImportAll, true)));
        assert_eq!(answer("No"), Some((What::ImportAll, false)));
        for prompt in ["no idea why this fails", "yes, but later", "Fix it"] {
            assert_eq!(answer(prompt), None, "{prompt}");
        }

        asking.go_on();
        // The host may not have heard yet that the user knows the first one.
        let (what, lines) = asking.next(&new, "").unwrap();
        assert_eq!(what, What::KeepCache);
        assert_eq!(lines[2], "  y  Keep them ready (recommended)");
        asking.go_on();
        assert_eq!(asking.next(&new, ""), None);
        assert_eq!(asking.read("y", later), Ok(None), "that's a prompt");
    }

    #[test]
    fn nobody_is_asked_twice_or_while_they_work() {
        let known = choices(Choice::Asked, Choice::Off);
        assert_eq!(Asking::default().next(&known, ""), None);

        let new = choices(Choice::Open, Choice::Open);
        let mut asking = Asking::default();
        asking.next(&new, "").unwrap();
        asking.end();
        assert_eq!(asking.next(&new, ""), None);
        let later = Instant::now() + TOO_SOON * 2;
        assert_eq!(asking.read("y", later), Ok(None));
    }

    #[test]
    fn a_setting_can_be_shown_or_changed() {
        assert_eq!(read(""), Ok((None, None)));
        assert_eq!(read("keep-cache"), Ok((Some(What::KeepCache), None)));
        assert_eq!(
            read(" Import-All  ON "),
            Ok((Some(What::ImportAll), Some(true)))
        );
        for wrong in ["keep", "keep-cache maybe", "on", "keep-cache on off"] {
            let problem = read(wrong).unwrap_err();
            assert!(problem.contains("import-all and keep-cache"), "{problem}");
        }
    }
}
