//! What an extension wants to be allowed. An agent publishes it, and the user decides.

use kedge_highlight::Language;
pub use kedge_link::extensions::PrivilegeKind as Privilege;
use kedge_link::{
    extension::{self, CallExtra},
    extensions::{Question, other_reasons},
};
use serde_json::{Map, Value};

use super::{Body, Detail, LONGEST_REASON, Section, Status};
use crate::{diff, rich::Rich, safe, sentence};

/// The host adds this to the call, and it stays there after the answer.
#[derive(Clone, Debug)]
pub struct Privileges(Box<Question>);

impl Privileges {
    /// `None` if this isn't about privileges, or if it's something that only a newer version could
    /// show. Then the reasons of the question have to say it all.
    pub fn read(meta: Option<&Map<String, Value>>) -> Option<Self> {
        let question = extension::from_meta::<CallExtra>(meta)?.question?;
        let is_empty = |text: &str| text.trim().is_empty();
        let says_nothing = question.wants.is_empty()
            || question.wants.iter().any(|want| is_empty(&want.title))
            || is_empty(&question.extension);
        (!says_nothing).then_some(Self(question))
    }

    /// What the agent wants to do.
    pub fn wish(&self) -> String {
        let name = safe::title(&self.0.extension);
        match self.0.version {
            0 | 1 => format!("The agent wants to add the extension {name}"),
            version => {
                format!("The agent wants to publish version {version} of the extension {name}")
            }
        }
    }

    /// Why else the user is asked. The host says all reasons in one text, and for clients that don't
    /// know privileges, that has everything about them, too.
    pub fn other_reasons(&self, asked: &str) -> String {
        other_reasons(asked, &self.0).join("\n")
    }

    /// What the author has chosen in there, such as names, which could look like others.
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        let titles = self.0.wants.iter().map(|want| &want.title);
        titles.chain(&self.0.changes).map(String::as_str)
    }

    /// What it could do comes first. Everything after that only says why. `shows_code` says whether
    /// the user wants to see what's different in its code.
    pub(super) fn show(&self, status: Status, shows_code: bool, body: &mut Body) {
        let own = Section::Privileges;
        // The author has chosen the names in there, so they're between backticks.
        let text = |text: &str| {
            let text = sentence::with_clear_quotes(&safe::ends(text, LONGEST_REASON));
            Rich::sentence(&safe::code_line(&text))
        };
        let quote = |words: &str| {
            let words = sentence::quote(&safe::ends(words, LONGEST_REASON));
            (!words.is_empty()).then_some(words)
        };
        let means = self.0.means.iter().filter(|text| !text.trim().is_empty());
        for sentence in means {
            body.add(own, Detail::Means(text(sentence)));
        }
        if let Some(words) = quote(&self.0.description) {
            let words = format!("Its author says: “{words}”");
            body.add(own, Detail::Quote(Rich::title(&words)));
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
        for want in &self.0.wants {
            body.add(own, Detail::Want(want.kind, text(&want.title)));
            if let Some(words) = quote(&want.why) {
                body.add(own, Detail::Quote(Rich::title(&format!("“{words}”"))));
            }
        }
        if !self.0.changes.is_empty() {
            let caption = "What's different from the version before";
            body.add(own, Detail::Caption(Rich::title(caption)));
        }
        for change in &self.0.changes {
            body.add(own, Detail::Change(text(change)));
        }
        if let Some(diff) = self.0.diff.as_ref().filter(|diff| !diff.is_empty()) {
            show_code(diff, status, shows_code, body);
        }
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
