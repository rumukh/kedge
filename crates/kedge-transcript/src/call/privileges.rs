//! What an extension wants to be allowed. An agent publishes it, and the user decides.

use std::collections::HashSet;

use kedge_link::extension;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Body, Detail, LONGEST_REASON, Section, Status};
use crate::{rich::Rich, safe};

/// The host adds this to the call as `question`, and it stays there after the answer.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Privileges {
    extension: String,
    /// What it's for, in the author's words.
    description: String,
    version: u32,
    /// What the version before didn't have.
    wants: Vec<Want>,
    /// What it could do with all of its privileges. Kedge says that.
    means: Vec<String>,
    /// The answer only counts for the code with this fingerprint.
    fingerprint: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Want {
    kind: Privilege,
    /// Goes on after "It wants to".
    title: String,
    /// In the author's words.
    why: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Privilege {
    Network,
    Secret,
    Program,
    Folder,
    Conversation,
    /// Something that a newer host knows.
    #[default]
    #[serde(other)]
    Other,
}

impl Privileges {
    /// `None` if this isn't about privileges, or if it's something that only a newer version could
    /// show. Then the reasons of the question have to say it all.
    pub fn read(meta: Option<&Map<String, Value>>) -> Option<Self> {
        #[derive(Deserialize)]
        struct Extra {
            question: Privileges,
        }
        let Extra { question } = extension::from_meta(meta)?;
        let is_empty = |text: &str| text.trim().is_empty();
        let says_nothing = question.wants.is_empty()
            || question.wants.iter().any(|want| is_empty(&want.title))
            || is_empty(&question.extension);
        (!says_nothing).then_some(question)
    }

    /// What the agent wants to do.
    pub fn wish(&self) -> String {
        let name = safe::title(&self.extension);
        match self.version {
            0 | 1 => format!("The agent wants to add the extension {name}"),
            version => {
                format!("The agent wants to publish version {version} of the extension {name}")
            }
        }
    }

    /// Why else the user is asked. The host says all reasons in one text, and for clients that don't
    /// know privileges, that has everything about them, too.
    pub fn other_reasons(&self, asked: &str) -> String {
        let mut known = HashSet::from([
            format!("The extension {} wants to:", self.extension),
            format!(
                "If you allow it, that counts for this version only ({}).",
                self.fingerprint
            ),
        ]);
        known.extend(
            self.wants
                .iter()
                .map(|Want { title, why, .. }| format!("- {title}. Its author says: \"{why}\"")),
        );
        known.extend(self.means.iter().cloned());
        let lines = asked.lines().map(str::trim_end);
        let others = lines.filter(|line| !line.is_empty() && !known.contains(*line));
        others.collect::<Vec<_>>().join("\n")
    }

    /// The names in there, which could look like others.
    pub fn titles(&self) -> impl Iterator<Item = &str> {
        self.wants.iter().map(|want| want.title.as_str())
    }

    pub(super) fn show(&self, status: Status, body: &mut Body) {
        let mut add = |detail| body.add(Section::Privileges, detail);
        let text = |text: &str| Rich::title(&safe::code_line(&safe::ends(text, LONGEST_REASON)));
        // Who says it, for the first one.
        let mut author = "Its author says: ";
        let mut quote = |words: &str| {
            let words = safe::line(&safe::ends(words, LONGEST_REASON));
            (!words.is_empty()).then(|| {
                let who = std::mem::take(&mut author);
                // With one of those in there, it would look as if the quote ended early.
                let words = words.replace(is_quotation_mark, "'");
                Detail::Quote(Rich::title(&format!("{who}“{words}”")))
            })
        };
        if let Some(quote) = quote(&self.description) {
            add(quote);
        }
        let caption = match status {
            Status::Denied | Status::Skipped | Status::NotRun => "It wanted to",
            Status::Running(_)
            | Status::Done
            | Status::Failed
            | Status::Cancelled
            | Status::Lost
            | Status::Unfinished => "You've allowed it to",
            Status::Writing | Status::Asks | Status::NeedsSignIn | Status::Unknown => "It wants to",
        };
        add(Detail::Caption(Rich::title(caption)));
        for want in &self.wants {
            add(Detail::Want(want.kind, text(&want.title)));
            if let Some(quote) = quote(&want.why) {
                add(quote);
            }
        }
        let means = self.means.iter().filter(|text| !text.trim().is_empty());
        for sentence in means {
            add(Detail::Means(text(sentence)));
        }
        let start = match status {
            Status::Asks => "If you allow it, that counts",
            _ => "That counts",
        };
        let limits = format!(
            "{start} for version {} only ({}).",
            self.version,
            safe::title(&self.fingerprint)
        );
        add(Detail::Note(Rich::title(&limits)));
    }
}

fn is_quotation_mark(char: char) -> bool {
    matches!(
        char,
        '"' | '«' | '»' | '\u{201C}'..='\u{201F}' | '\u{300C}'..='\u{300F}' | '\u{301D}'..='\u{301F}' | '\u{FF02}'
    )
}
