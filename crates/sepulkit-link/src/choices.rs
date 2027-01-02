//! What the host does by itself only if the user wants it, because it costs something: copying every
//! session of GitHub Copilot, and keeping long conversations in the cache of the model's server.
//!
//! Whoever is new to Sepulkit is asked. Until they've said yes, both are off. The words are here, too,
//! so that every client asks the same.

use ahp_types::common::Uri;
use serde::{Deserialize, Serialize};

use crate::extension::{Cost, dollars};

/// A request to [`HOST`](crate::extension::HOST) with [`Choose`]. It counts at once, and there's an
/// answer when it's saved.
pub const CHOOSE: &str = "x-sepulkit/choose";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Choose {
    pub channel: Uri,
    pub what: What,
    /// Nothing can be [open](Choice::Open) again.
    pub choice: Choice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum What {
    /// Copy all sessions of other programs, and not only those that somebody opens.
    ImportAll,
    /// While nobody asks anything, keep long conversations in the cache of the model's server.
    KeepCache,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Choice {
    /// The user hasn't said anything yet, so it's off.
    Open,
    /// The same, but they've seen the question in a terminal. There, it doesn't come again.
    Asked,
    Off,
    On,
}

impl Choice {
    pub fn is_on(self) -> bool {
        self == Self::On
    }

    /// Whether the user still has to say something.
    pub fn is_open(self) -> bool {
        matches!(self, Self::Open | Self::Asked)
    }
}

impl From<bool> for Choice {
    fn from(is_on: bool) -> Self {
        match is_on {
            true => Self::On,
            false => Self::Off,
        }
    }
}

/// What the user has chosen, and what they should know about it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Choices {
    pub import_all: Choice,
    /// Missing if Sepulkit has a copy of everything, or as long as it's still looking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_copied: Option<NotCopied>,
    pub keep_cache: Choice,
    /// Missing if no model has such a cache, or as long as nobody knows the models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keeping: Option<Keeping>,
}

/// The sessions of other programs that Sepulkit has no copy of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotCopied {
    pub sessions: u32,
    /// About how much disk space their copies would need.
    pub bytes: u64,
}

/// What it costs to keep a conversation, for example.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Keeping {
    /// The name of a model that the user can choose.
    pub model: String,
    /// How long the conversation is.
    pub tokens: u64,
    /// For another hour.
    pub cost: Cost,
    /// How much less the next prompt costs then.
    pub saved: Cost,
}

/// A question in words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub what: What,
    pub title: String,
    /// What it does and what it costs.
    pub text: String,
    /// What's better for most people.
    pub advice: bool,
}

impl What {
    pub const ALL: [Self; 2] = [Self::ImportAll, Self::KeepCache];

    /// On the command line.
    pub fn name(self) -> &'static str {
        match self {
            Self::ImportAll => "import-all",
            Self::KeepCache => "keep-cache",
        }
    }

    /// What the host does if it's on.
    pub fn title(self) -> &'static str {
        match self {
            Self::ImportAll => "Copy all sessions of Copilot",
            Self::KeepCache => "Keep long conversations ready",
        }
    }

    /// The user's answer to the question, in their words.
    pub fn answer(self, is_on: bool) -> &'static str {
        match (self, is_on) {
            (Self::ImportAll, true) => "Copy all",
            (Self::ImportAll, false) => "Only what I open",
            (Self::KeepCache, true) => "Keep them ready",
            (Self::KeepCache, false) => "Don't keep them ready",
        }
    }
}

impl Choices {
    pub fn of(&self, what: What) -> Choice {
        match what {
            What::ImportAll => self.import_all,
            What::KeepCache => self.keep_cache,
        }
    }

    /// What the user should be asked. There's no question about something that doesn't matter here,
    /// and none without numbers. `on` says where that is, such as ` on server`, or nothing for this
    /// computer.
    pub fn questions(&self, on: &str) -> Vec<Question> {
        let open = What::ALL.into_iter().filter(|it| self.of(*it).is_open());
        open.filter_map(|what| self.question(what, on)).collect()
    }

    fn question(&self, what: What, on: &str) -> Option<Question> {
        let (title, text, advice) = match what {
            What::ImportAll => {
                let NotCopied { sessions, bytes } = self.not_copied?;
                let (they, one, all) = match sessions {
                    1 => ("It's", "it", "it now".to_owned()),
                    all => ("They're all", "one", format!("all {all}")),
                };
                let text = format!(
                    "{they} in the list already, and Sepulkit copies {one} when you open it. \
                     Copying {all} needs about {} of disk space, and only helps if Copilot deletes \
                     its own.",
                    size(bytes)
                );
                let title = format!("Copy all sessions of Copilot{on}?");
                (title, text, false)
            }
            What::KeepCache => {
                let title = format!("Keep long conversations{on} ready while you're away?");
                (title, self.keeping.as_ref()?.forgotten(), true)
            }
        };
        Some(Question {
            what,
            title,
            text,
            advice,
        })
    }

    /// How it is at the moment, and what it costs.
    pub fn describe(&self, what: What) -> String {
        let is_on = self.of(what).is_on();
        match what {
            What::ImportAll => {
                let rest = self.not_copied.map(|it| (it.sessions, size(it.bytes)));
                match (is_on, rest) {
                    (true, None) => "Sepulkit has a copy of each, and gets what's new.".into(),
                    (true, Some((1, size))) => {
                        format!("Sepulkit copies each of them. One is left, with about {size}.")
                    }
                    (true, Some((count, size))) => format!(
                        "Sepulkit copies each of them. {count} are left, with about {size}."
                    ),
                    (false, None) => "Only those that you open are copied.".into(),
                    (false, Some((1, size))) => format!(
                        "Only those that you open are copied. A copy of the last one would need \
                         about {size}."
                    ),
                    (false, Some((count, size))) => format!(
                        "Only those that you open are copied. Copies of the other {count} would \
                         need about {size}."
                    ),
                }
            }
            What::KeepCache => match (is_on, &self.keeping) {
                (true, Some(keeping)) => keeping.kept(),
                (false, Some(keeping)) => keeping.forgotten(),
                (true, None) => {
                    "With Claude, they stay ready while you're away, for almost five hours.".into()
                }
                (false, None) => "Claude forgets a conversation after an hour, and then your next \
                                  prompt pays for all of it again."
                    .into(),
            },
        }
    }
}

impl Keeping {
    fn kept(&self) -> String {
        format!(
            "They stay ready while you're away, for almost five hours. With {} and {},000 tokens, \
             that costs about {} per hour, and saves about {} when you come back.",
            self.model,
            self.tokens / 1_000,
            with_unit(&self.cost),
            amount(&self.saved)
        )
    }

    fn forgotten(&self) -> String {
        format!(
            "{} forgets a conversation after an hour, and then your next prompt pays for all of it \
             again. Keeping one with {},000 tokens costs about {} per hour, for almost five hours, \
             and saves about {} when you come back.",
            self.model,
            self.tokens / 1_000,
            with_unit(&self.cost),
            amount(&self.saved)
        )
    }
}

/// A model is paid either in credits or in dollars.
fn amount(cost: &Cost) -> String {
    match cost.in_dollars {
        0 => about(cost.nanos as f64 / 1e9),
        in_dollars => dollars(in_dollars),
    }
}

fn with_unit(cost: &Cost) -> String {
    match &*amount(cost) {
        amount if cost.in_dollars > 0 => amount.to_owned(),
        "1" => "1 AI credit".into(),
        amount => format!("{amount} AI credits"),
    }
}

fn size(bytes: u64) -> String {
    let megabytes = bytes as f64 / 1e6;
    match megabytes < 1_000.0 {
        true => format!("{} MB", about(megabytes.max(1.0))),
        false => format!("{} GB", about(megabytes / 1e3)),
    }
}

/// With two digits that count, because nobody knows it any better: `9.4`, `160` or `0.45`.
fn about(amount: f64) -> String {
    if amount <= 0.0 {
        return "0".into();
    }
    // How many digits come after those two and before the point.
    let more = amount.log10().floor() as i32 - 1;
    if more >= 0 {
        let step = 10_f64.powi(more);
        return format!("{}", (amount / step).round() * step);
    }
    let text = format!("{amount:.0$}", more.unsigned_abs() as usize);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices(import_all: Choice, sessions: u32, keep_cache: Choice) -> Choices {
        let cost = |credits: f64| Cost::credits((credits * 1e9) as u64);
        Choices {
            import_all,
            not_copied: (sessions > 0).then_some(NotCopied {
                sessions,
                bytes: 31_100_000 * u64::from(sessions),
            }),
            keep_cache,
            keeping: Some(Keeping {
                model: "Claude Opus 5.6".into(),
                tokens: 200_000,
                cost: cost(4.0),
                saved: cost(156.0),
            }),
        }
    }

    #[test]
    fn only_what_matters_is_asked() {
        let ask = |choices: Choices| {
            let questions = choices.questions("").into_iter();
            questions.map(|it| it.what).collect::<Vec<_>>()
        };
        let (open, asked) = (Choice::Open, Choice::Asked);
        assert_eq!(ask(choices(open, 3, asked)), What::ALL);
        assert_eq!(ask(choices(Choice::Off, 3, open)), [What::KeepCache]);
        assert_eq!(ask(choices(open, 3, Choice::On)), [What::ImportAll]);
        assert_eq!(ask(choices(open, 0, open)), [What::KeepCache]);
        let nobody_knows = Choices {
            keeping: None,
            ..choices(open, 3, open)
        };
        assert_eq!(ask(nobody_knows), [What::ImportAll]);
    }

    #[test]
    fn questions_say_what_it_costs() {
        let of = |sessions| choices(Choice::Open, sessions, Choice::Open);
        let [import, cache] = &of(303).questions(" on server")[..] else {
            panic!("there are two questions");
        };
        assert_eq!(import.title, "Copy all sessions of Copilot on server?");
        assert_eq!(
            import.text,
            "They're all in the list already, and Sepulkit copies one when you open it. Copying all \
             303 needs about 9.4 GB of disk space, and only helps if Copilot deletes its own."
        );
        assert_eq!(
            cache.title,
            "Keep long conversations on server ready while you're away?"
        );
        assert_eq!(
            cache.text,
            "Claude Opus 5.6 forgets a conversation after an hour, and then your next prompt pays for \
             all of it again. Keeping one with 200,000 tokens costs about 4 AI credits per hour, for \
             almost five hours, and saves about 160 when you come back."
        );
        assert_eq!((import.advice, cache.advice), (false, true));
        // With a key, the same model is paid in dollars.
        let mut with_key = of(0);
        for cost in with_key
            .keeping
            .iter_mut()
            .flat_map(|it| [&mut it.cost, &mut it.saved])
        {
            cost.in_dollars = cost.nanos;
        }
        let text = &with_key.questions("")[0].text;
        let expected =
            "costs about $0.04 per hour, for almost five hours, and saves about $1.56 when";
        assert!(text.contains(expected), "{text}");
        let only = &of(1).questions("")[0].text;
        assert!(only.contains("Copying it now needs about 31 MB"), "{only}");
    }

    #[test]
    fn numbers_are_as_exact_as_they_can_be() {
        for (number, expected) in [
            (0.0, "0"),
            (0.0123, "0.012"),
            (0.45, "0.45"),
            (1.0, "1"),
            (1.84, "1.8"),
            (9.96, "10"),
            (14.6, "15"),
            (99.6, "100"),
            (156.0, "160"),
            (1_249_000.0, "1200000"),
        ] {
            assert_eq!(about(number), expected);
        }
        for (bytes, expected) in [
            (10, "1 MB"),
            (8_930_000, "8.9 MB"),
            (344_000_000, "340 MB"),
            (8_936_000_000, "8.9 GB"),
        ] {
            assert_eq!(size(bytes), expected);
        }
    }
}
