//! What an extension wants to be allowed. An agent publishes it, and the user decides.

use std::collections::HashSet;

use kedge_highlight::Language;
use kedge_link::extension;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Body, Detail, LONGEST_REASON, Section, Status};
use crate::{diff, rich::Rich, safe};

/// The host adds this to the call as `question`, and it stays there after the answer.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Privileges {
    extension: String,
    /// What it's for, in the author's words.
    description: String,
    version: u32,
    /// What the version before didn't have, and what the user has to agree to each time.
    wants: Vec<Want>,
    /// What else is different from the version before. Kedge says that.
    changes: Vec<String>,
    /// The same for its code, as a diff. Missing if it's too long.
    diff: Option<String>,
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
        // In that text, a quote has apostrophes instead of quotation marks.
        let plain = |line: &str| line.trim_end().replace('"', "'");
        let mut known = HashSet::from([
            format!("The extension {} wants to:", self.extension),
            "What's different from the version before:".to_owned(),
            format!("This is version {} ({}).", self.version, self.fingerprint),
        ]);
        let wants = self.wants.iter();
        known.extend(wants.map(|want| {
            let line = format!("- {}. Its author says: \"{}\"", want.title, want.why);
            plain(&line)
        }));
        let changes = self.changes.iter();
        known.extend(changes.map(|change| plain(&format!("- {change}."))));
        known.extend(self.means.iter().map(|sentence| plain(sentence)));
        let lines = asked.lines().map(str::trim_end);
        let others = lines.filter(|line| !line.is_empty() && !known.contains(&plain(line)));
        others.collect::<Vec<_>>().join("\n")
    }

    /// What the author has chosen in there, such as names, which could look like others.
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        let titles = self.wants.iter().map(|want| &want.title);
        let texts = titles.chain(&self.changes).chain(&self.diff);
        texts.map(String::as_str)
    }

    /// `shows_code` says whether the user wants to see what's different in its code.
    pub(super) fn show(&self, status: Status, shows_code: bool, body: &mut Body) {
        let own = Section::Privileges;
        // The author has chosen the names in there, so they're between backticks.
        let text = |text: &str| Rich::sentence(&safe::code_line(&safe::ends(text, LONGEST_REASON)));
        // Who says it, for the first one.
        let mut author = "Its author says: ";
        let mut quote = |words: &str| {
            let words = safe::line(&safe::ends(words, LONGEST_REASON));
            (!words.is_empty()).then(|| {
                let who = std::mem::take(&mut author);
                let words = without_quotation_marks(&words);
                Detail::Quote(Rich::title(&format!("{who}“{words}”")))
            })
        };
        if let Some(quote) = quote(&self.description) {
            body.add(own, quote);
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
        body.add(own, Detail::Caption(Rich::title(caption)));
        for want in &self.wants {
            body.add(own, Detail::Want(want.kind, text(&want.title)));
            if let Some(quote) = quote(&want.why) {
                body.add(own, quote);
            }
        }
        if !self.changes.is_empty() {
            let caption = "What's different from the version before";
            body.add(own, Detail::Caption(Rich::title(caption)));
        }
        for change in &self.changes {
            body.add(own, Detail::Change(text(change)));
        }
        if let Some(diff) = self.diff.as_ref().filter(|diff| !diff.is_empty()) {
            show_code(diff, status, shows_code, body);
        }
        let means = self.means.iter().filter(|text| !text.trim().is_empty());
        for sentence in means {
            body.add(own, Detail::Means(text(sentence)));
        }
        let version = format!(
            "This is version {} ({}).",
            self.version,
            safe::title(&self.fingerprint)
        );
        body.add(own, Detail::Note(Rich::title(&version)));
    }
}

/// Most people can't read code, so only those who want to see it do.
fn show_code(diff: &str, status: Status, is_open: bool, body: &mut Body) {
    let text = match is_open {
        true => "Hide what's different in its code",
        false => "Show what's different in its code",
    };
    let text = text.to_owned();
    body.add(Section::Code, Detail::Toggle { text, is_open });
    if is_open {
        let language = (status != Status::Asks).then_some(Language::TypeScript);
        body.add_diff(Section::Code, diff::read(diff, language));
    }
}
/// With some of them in there, it would look as if the quote around it ended early. An apostrophe
/// can stay, but two of them look like a quotation mark.
fn without_quotation_marks(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut was_mark = false;
    for char in text.chars() {
        let is_apostrophe = matches!(
            char,
            '\'' | '`' | '´' | '\u{2018}'..='\u{201B}' | '′' | '＇'
        );
        let is_mark = is_apostrophe || is_quotation_mark(char);
        if !is_mark {
            plain.push(char);
        } else if !was_mark {
            plain.push(if is_apostrophe { char } else { '\'' });
        }
        was_mark = is_mark;
    }
    plain
}

fn is_quotation_mark(char: char) -> bool {
    matches!(char,
        '"' | '«' | '»' | '‹' | '›' | '＂'
        | '\u{201C}'..='\u{201F}'
        | '\u{2033}'..='\u{2037}'
        | '\u{275B}'..='\u{275E}'
        | '\u{276E}'..='\u{276F}'
        | '\u{300C}'..='\u{300F}'
        | '\u{301D}'..='\u{301F}')
}
