//! What an extension wants to be allowed. An agent publishes it, and the user decides.

use kedge_highlight::Language;
use kedge_link::extensions::{self, Privilege, Question};

use super::{Body, Detail, LONGEST_REASON, Section, Status};
use crate::{
    diff::{self, Maker},
    rich::Rich,
    safe, sentence,
};

/// It stays with the call after the answer, so everybody can still see what was decided.
#[derive(Clone, Debug)]
pub struct Privileges(Box<Question>);

impl Privileges {
    /// `None` if it's something that only a newer version could show. Then the reasons of the
    /// question have to say it all.
    pub fn new(question: Box<Question>) -> Option<Self> {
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
        extensions::other_reasons(asked, &self.0).join("\n")
    }

    /// What the author has chosen in there, such as names, which could look like others.
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        let titles = self.0.wants.iter().map(|want| &want.title);
        titles.chain(&self.0.changes).map(String::as_str)
    }

    /// The code of this version, as far as it's known: what's new in it, and the lines around that.
    pub fn code(&self) -> String {
        let lines = self.0.diff.iter();
        let lines = lines.flat_map(|diff| diff::lines(diff, Maker::Host));
        // If one goes on after a lone carriage return, nobody knows what the rest is.
        let is_gone = |line: &&str| line.starts_with('-') && !line.trim_end().contains('\r');
        let lines = lines.filter(|line| !is_gone(line));
        lines.collect::<Vec<_>>().join("\n")
    }

    /// `shows_code` says whether the user wants to see what's different in its code.
    pub(super) fn show(&self, status: Status, shows_code: bool, body: &mut Body) {
        let own = Section::Privileges;
        let question = &self.0;
        // The author has chosen the names in there, so they're between backticks.
        let text = |text: &str| {
            let text = sentence::with_clear_quotes(&safe::ends(text, LONGEST_REASON));
            Rich::sentence(&safe::code_line(&text))
        };
        // Who says it, for the first one.
        let mut author = "Its author says: ";
        let mut quote = |words: &str| {
            let words = sentence::quote(&safe::ends(words, LONGEST_REASON));
            (!words.is_empty()).then(|| {
                let who = std::mem::take(&mut author);
                Detail::Quote(Rich::title(&format!("{who}“{words}”")))
            })
        };
        if let Some(quote) = quote(&question.description) {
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
        for Privilege { kind, title, why } in &question.wants {
            body.add(own, Detail::Want(*kind, text(title)));
            if let Some(quote) = quote(why) {
                body.add(own, quote);
            }
        }
        if !question.changes.is_empty() {
            let caption = "What's different from the version before";
            body.add(own, Detail::Caption(Rich::title(caption)));
        }
        for change in &question.changes {
            body.add(own, Detail::Change(text(change)));
        }
        match &question.diff {
            Some(diff) if !diff.is_empty() => show_code(diff, status, shows_code, body),
            None if !question.changes.is_empty() => {
                body.add(own, Detail::Means(text(CODE_IS_TOO_LONG)))
            }
            _ => {}
        }
        let means = question.means.iter().filter(|text| !text.trim().is_empty());
        for sentence in means {
            body.add(own, Detail::Means(text(sentence)));
        }
        let version = format!(
            "This is version {} ({}).",
            question.version,
            safe::title(&question.fingerprint)
        );
        body.add(own, Detail::Note(Rich::title(&version)));
    }
}

/// The host leaves it out then.
const CODE_IS_TOO_LONG: &str = "What's different in its code is too long to show it here, and \
                                Kedge hasn't checked it for characters that hide something.";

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
        body.add_diff(Section::Code, diff::read(diff, Maker::Host, language));
    }
}
