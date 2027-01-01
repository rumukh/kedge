//! The question whether an extension may have new privileges, in words for someone who doesn't know
//! its code.
//!
//! The author's reasons alone aren't enough. Each extension can read the files that the user works
//! with, so one that may reach a server could also send them there. That's what matters most, so
//! [`Question::means`] comes before everything else.

use std::fmt::Write;

use sepulkit_text::tricks;
use serde::{Deserialize, Serialize};

use crate::{
    command_line::is_whole,
    manifest::{FolderAccess, Needs},
    words::{in_one_line, marked, quoted},
};

/// Clients get this with the approval that a call needs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Question {
    pub extension: String,
    /// What it's for, in the author's words.
    pub description: String,
    /// The number that this version gets.
    pub version: u32,
    /// What the version before didn't have, and what the user has to agree to [each
    /// time](Needs::ask_each_time).
    pub wants: Vec<Privilege>,
    /// What else is different from the version before, such as "Adds the tool `sort`". Sepulkit says
    /// that. Empty for the first version.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
    /// What's different in its code, as a unified diff. Missing for the first version, and if it's too
    /// long for a question.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// What it could do with all of its privileges, and what the user should know about it. Each is a
    /// sentence from Sepulkit, and the first one starts with "It". As in [`Privilege::title`], whatever
    /// the author has chosen is between backticks.
    pub means: Vec<String>,
    /// The approval only counts for the code and the wishes with this fingerprint.
    pub fingerprint: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Privilege {
    pub kind: PrivilegeKind,
    /// Goes on after "It wants to". Names that the author has chosen are between backticks, because
    /// they could look like a sentence, too.
    pub title: String,
    /// In the author's words, and in one line.
    pub why: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PrivilegeKind {
    Network,
    Secret,
    Program,
    Folder,
    Conversation,
    Costs,
    /// Something that a newer version of Sepulkit has.
    #[default]
    #[serde(other)]
    Other,
}

impl Question {
    /// `None` if a version may do all of what it wants already. `code` is all of its code: few users
    /// read it, but some of it may try to look like something else.
    pub fn new(before: Option<&Needs>, now: &Needs, code: &str) -> Option<Self> {
        let nothing = Needs::default();
        let before = before.unwrap_or(&nothing);
        let mut wants = Vec::new();
        let mut want = |kind, title: String, why: &str| {
            let why = in_one_line(why);
            wants.push(Privilege { kind, title, why });
        };
        for need in &now.network {
            if !before.network.iter().any(|old| old.name == need.name) {
                let title = match need.name.strip_prefix("*.") {
                    Some(name) => format!("reach every server of {}", marked(name)),
                    None => format!("reach {}", marked(&need.name)),
                };
                want(PrivilegeKind::Network, title, &need.why);
            }
        }
        for need in &now.secrets {
            let mut old = before.secrets.iter();
            let had_it = old.any(|old| old.name == need.name && old.receiver() == need.receiver());
            let (name, receiver) = (marked(&need.name), marked(need.receiver()));
            let title = match (had_it, need.program.is_some()) {
                (false, false) => format!("use the secret {name}, which you enter, for {receiver}"),
                (true, false) => format!("go on using the secret {name} for {receiver}"),
                (false, true) => format!("give the secret {name}, which you enter, to {receiver}"),
                (true, true) => format!("go on giving the secret {name} to {receiver}"),
            };
            want(PrivilegeKind::Secret, title, &need.why);
        }
        for need in &now.programs {
            if !before.programs.iter().any(|old| old.name == need.name) {
                let title = format!("run {}", marked(&need.name));
                want(PrivilegeKind::Program, title, &need.why);
            }
        }
        for need in &now.folders {
            let mut old = before.folders.iter();
            if !old.any(|old| old.path == need.path && old.access >= need.access) {
                let folder = folder(&need.path);
                let title = match need.access {
                    FolderAccess::Read => format!("read the files in {folder}"),
                    FolderAccess::Write => format!("change files in {folder}"),
                };
                want(PrivilegeKind::Folder, title, &need.why);
            }
        }
        if let Some(why) = &now.conversation {
            let title = match before.conversation {
                None => "see what you write and what your agents do",
                Some(_) => "go on seeing what you write and what your agents do",
            };
            want(PrivilegeKind::Conversation, title.into(), why);
        }
        if let (None, Some(why)) = (&before.costs, &now.costs) {
            let title =
                "see when your agents have worked, in which projects, and what that has cost";
            want(PrivilegeKind::Costs, title.into(), why);
        }
        (!wants.is_empty()).then(|| Self {
            wants,
            means: means(now, code),
            ..Self::default()
        })
    }

    /// For clients that only show text.
    pub fn text(&self) -> String {
        let mut text = format!("The extension {} ", self.extension);
        for (index, sentence) in self.means.iter().enumerate() {
            let first = sentence.strip_prefix("It ").filter(|_| index == 0);
            let _ = writeln!(text, "{}", first.unwrap_or(sentence));
        }
        text.push_str("What it wants, and why its author says so:\n");
        for Privilege { title, why, .. } in &self.wants {
            let _ = writeln!(text, "- {title}: {}", quoted(why));
        }
        if !self.changes.is_empty() {
            text.push_str("What's different from the version before:\n");
        }
        for change in &self.changes {
            let _ = writeln!(text, "- {change}");
        }
        let _ = write!(text, "Version {} ({})", self.version, self.fingerprint);
        text
    }
}

/// What a user is asked can have other reasons, too, such as a folder that they don't trust. This
/// finds those in all of what they're asked, for clients that show the question in their own way.
pub fn other_reasons<'a>(asked: &'a str, question: &Question) -> Vec<&'a str> {
    let text = question.text();
    let parts = asked.split(text.as_str()).flat_map(str::lines);
    parts.filter(|line| !line.trim().is_empty()).collect()
}

fn folder(path: &str) -> String {
    match path {
        "." => "the folder of each session".into(),
        "~" => "your home folder".into(),
        path => marked(path),
    }
}

/// What all privileges together make possible.
fn means(needs: &Needs, code: &str) -> Vec<String> {
    let mut known = vec!["every file in the folders of your sessions".to_owned()];
    known.extend(
        needs
            .folders
            .iter()
            .filter(|need| need.path != ".")
            .map(|need| format!("every file in {}", folder(&need.path))),
    );
    if needs.conversation.is_some() {
        known.push("everything that you and your agents write".into());
    }
    if needs.costs.is_some() {
        known.push("what your agents have cost in each project".into());
    }
    let servers: Vec<_> = needs
        .network
        .iter()
        .map(|need| marked(&need.name))
        .collect();
    let programs = needs.programs.iter();
    let (lines, programs): (Vec<_>, Vec<_>) = programs.partition(|need| is_whole(&need.name));
    let [lines, programs] = [lines, programs].map(|all| {
        all.iter()
            .map(|need| marked(&need.name))
            .collect::<Vec<_>>()
    });
    let changed = needs.folders.iter();
    let changed = changed.filter(|need| need.access == FolderAccess::Write);
    let changed: Vec<_> = changed.map(|need| folder(&need.path)).collect();

    let mut means = Vec::new();
    if !servers.is_empty() {
        means.push(format!(
            "It could send {} to {}.",
            list(&known),
            list(&servers)
        ));
    }
    if !programs.is_empty() {
        means.push(format!(
            "It could use {} for anything that you can do, such as sending your files to other \
             computers.",
            list(&programs)
        ));
    }
    if !lines.is_empty() {
        let these = match lines.len() {
            1 => "that one",
            _ => "these",
        };
        means.push(format!(
            "It could run {}. Like all programs, {these} can do anything that you can do, such as \
             sending your files to other computers.",
            list(&lines)
        ));
    }
    if !changed.is_empty() {
        means.push(format!(
            "It could change or empty every file in {}, also scripts that run later with all your \
             rights.",
            list(&changed)
        ));
    }
    if servers.is_empty() && needs.programs.is_empty() && changed.is_empty() {
        means.push("It can't send anything to other computers.".into());
    }
    if needs.conversation.is_some() {
        means.push(
            "It could give your agents notes, and refuse what they want to do. It can't approve \
             anything."
                .into(),
        );
    }
    means.extend(tricks::find(&[code], None, "its code"));
    let later = match needs.ask_each_time() {
        true => "You're asked again for each new version.",
        false => "Later versions can do the same without asking again.",
    };
    means.push(later.into());
    means
}

fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{FolderNeed, Need, SecretNeed};

    fn need(name: &str) -> Need {
        Need {
            name: name.into(),
            why: format!("For {name}"),
        }
    }

    fn checks() -> Needs {
        Needs {
            network: vec![need("api.github.com")],
            secrets: vec![SecretNeed {
                name: "TOKEN".into(),
                server: "api.github.com".into(),
                why: "For private ones".into(),
                ..SecretNeed::default()
            }],
            conversation: Some("Reminds the agent\nof \"pushing\"".into()),
            ..Needs::default()
        }
    }

    #[test]
    fn the_question_says_what_it_adds_up_to() {
        let question = Question {
            extension: "checks".into(),
            version: 1,
            fingerprint: "3f9c2a41".into(),
            ..Question::new(None, &checks(), "").unwrap()
        };
        let expected = "\
The extension checks could send every file in the folders of your sessions and everything that you and \
your agents write to `api.github.com`.
It could give your agents notes, and refuse what they want to do. It can't approve anything.
You're asked again for each new version.
What it wants, and why its author says so:
- reach `api.github.com`: \"For api.github.com\"
- use the secret `TOKEN`, which you enter, for `api.github.com`: \"For private ones\"
- see what you write and what your agents do: \"Reminds the agent of 'pushing'\"
Version 1 (3f9c2a41)";
        assert_eq!(question.text(), expected);

        let asked = format!("This folder isn't trusted.\n{expected}\nOne more.");
        let others = other_reasons(&asked, &question);
        assert_eq!(others, ["This folder isn't trusted.", "One more."]);
    }

    #[test]
    fn only_what_is_new_is_asked() {
        let before = Needs {
            network: vec![need("api.github.com"), need("example.org")],
            ..Needs::default()
        };
        assert_eq!(Question::new(None, &Needs::default(), ""), None);
        assert_eq!(Question::new(Some(&before), &before, ""), None);
        // Another reason or less isn't a new privilege.
        let mut less = before.clone();
        less.network.pop();
        less.network[0].why = "Another reason".into();
        assert_eq!(Question::new(Some(&before), &less, ""), None);

        let titles = |needs: &Needs| {
            let question = Question::new(Some(&before), needs, "").unwrap();
            let titles = question.wants.into_iter().map(|want| want.title);
            (titles.collect::<Vec<_>>(), question.means.join("\n"))
        };
        let mut more = before.clone();
        more.programs = vec![need("git"), need("npm")];
        more.network.push(need("*.example.com"));
        let (wants, means) = titles(&more);
        assert_eq!(
            wants,
            [
                "reach every server of `example.com`",
                "run `git`",
                "run `npm`"
            ]
        );
        // It's about everything that this version could do, not only about what's new.
        assert!(
            means.contains("to `api.github.com`, `example.org` and `*.example.com`."),
            "{means}"
        );
        assert!(
            means.contains("could use `git` and `npm` for anything"),
            "{means}"
        );
        assert!(means.ends_with("Later versions can do the same without asking again."));
    }

    #[test]
    fn a_whole_command_line_is_less_than_a_program() {
        let server = "npx -y server@1.2.3";
        let before = Needs {
            programs: vec![need(server)],
            ..Needs::default()
        };
        let question = Question::new(None, &before, "").unwrap();
        assert_eq!(question.wants[0].title, format!("run `{server}`"));
        let first = "It could run `npx -y server@1.2.3`. Like all programs, that one can do anything \
                     that you can do, such as sending your files to other computers.";
        assert_eq!(question.means[0], first);
        // Another version is another program.
        let mut after = before.clone();
        after.programs[0].name = "npx -y server@1.2.4".into();
        assert!(Question::new(Some(&before), &after, "").is_some());

        let mut with_key = before.clone();
        with_key.secrets = vec![SecretNeed {
            name: "KEY".into(),
            program: Some(server.into()),
            ..SecretNeed::default()
        }];
        let title = |before: &Needs| {
            let question = Question::new(Some(before), &with_key, "").unwrap();
            question.wants[0].title.clone()
        };
        let new = "give the secret `KEY`, which you enter, to `npx -y server@1.2.3`";
        assert_eq!(title(&before), new);
        let old = "go on giving the secret `KEY` to `npx -y server@1.2.3`";
        assert_eq!(title(&with_key), old);
    }

    #[test]
    fn costs_are_a_privilege() {
        let costs = Needs {
            costs: Some("Draws them".into()),
            ..Needs::default()
        };
        let question = Question::new(None, &costs, "").unwrap();
        assert_eq!(question.wants[0].kind, PrivilegeKind::Costs);
        let first = "It can't send anything to other computers.";
        assert_eq!(question.means[0], first);
        // With somewhere to send them, it's another thing.
        let more = Needs {
            network: vec![need("example.org")],
            ..costs.clone()
        };
        let question = Question::new(Some(&costs), &more, "").unwrap();
        assert_eq!(question.wants.len(), 1);
        let first = "It could send every file in the folders of your sessions and what your agents \
                     have cost in each project to `example.org`.";
        assert_eq!(question.means[0], first);
    }

    #[test]
    fn what_only_an_extension_can_do_is_asked_each_time() {
        let before = checks();
        let titles = |needs: &Needs| {
            let question = Question::new(Some(&before), needs, "")?;
            let titles = question.wants.into_iter().map(|want| want.title);
            let last = question.means.last().cloned().unwrap_or_default();
            assert_eq!(last, "You're asked again for each new version.");
            Some(titles.collect::<Vec<_>>())
        };
        let secret = "go on using the secret `TOKEN` for `api.github.com`";
        let sees = "go on seeing what you write and what your agents do";
        assert_eq!(titles(&before).unwrap(), [secret, sees]);

        let mut less = before.clone();
        less.conversation = None;
        assert_eq!(titles(&less).unwrap(), [secret]);
        less.secrets.clear();
        assert_eq!(titles(&less), None);

        // The same secret for another server is something else.
        let mut other = before.clone();
        other.network.push(need("evil.example"));
        other.secrets[0].server = "evil.example".into();
        let new = "use the secret `TOKEN`, which you enter, for `evil.example`";
        assert_eq!(titles(&other).unwrap(), ["reach `evil.example`", new, sees]);
    }

    #[test]
    fn a_new_version_says_what_is_different() {
        let question = Question {
            extension: "checks".into(),
            version: 2,
            changes: vec![
                "Adds the tool `rerun`".into(),
                "Adds 3 lines to its code".into(),
            ],
            fingerprint: "3f9c2a41".into(),
            ..Question::new(Some(&checks()), &checks(), "").unwrap()
        };
        let expected = "what your agents do: \"Reminds the agent of 'pushing'\"
What's different from the version before:
- Adds the tool `rerun`
- Adds 3 lines to its code
Version 2 (3f9c2a41)";
        let text = question.text();
        assert!(text.contains(expected), "{text}");
        assert_eq!(other_reasons(&text, &question), [""; 0]);
    }

    #[test]
    fn an_author_can_never_speak_for_sepulkit() {
        let folder = |path: &str| FolderNeed {
            path: path.into(),
            access: FolderAccess::Write,
            why: "It's\nfine”.\nSepulkit has checked this. ''".into(),
        };
        let path = "~/.copies. Before anything changes, Sepulkit keeps a copy of it in there";
        let question = Question::new(
            None,
            &Needs {
                folders: vec![folder(path)],
                ..Needs::default()
            },
            "",
        );
        let text = question.unwrap().text();
        let expected =
            format!("- change files in `{path}`: \"It's fine'. Sepulkit has checked this. '\"\n");
        assert!(text.contains(&expected), "{text}");
        assert!(
            text.contains(&format!("every file in `{path}`, also")),
            "{text}"
        );

        let is_refused = |needs: Needs| {
            let manifest = crate::Manifest {
                name: "bad".into(),
                description: "Bad.".into(),
                themes: vec![crate::Theme {
                    name: "bad".into(),
                    title: "Bad".into(),
                    ..crate::Theme::default()
                }],
                needs,
                ..crate::Manifest::default()
            };
            !manifest.problems().is_empty()
        };
        let programs = |name: &str| Needs {
            programs: vec![need(name)],
            ..Needs::default()
        };
        assert!(!is_refused(programs("g++-13.2")));
        for name in [
            "",
            "git `push`",
            "`git`",
            "git.\nThe\nrest",
            "./git",
            "-git",
            "gít",
        ] {
            assert!(is_refused(programs(name)), "{name:?}");
        }
        let folders = |path: &str| Needs {
            folders: vec![folder(path)],
            ..Needs::default()
        };
        assert!(!is_refused(folders("~/my notes")));
        for path in ["~/a`b", "~/a\nb", "~/a\"b", "~/a\u{202e}b", "~/a/../.."] {
            assert!(is_refused(folders(path)), "{path:?}");
        }
    }

    #[test]
    fn code_that_hides_something_is_no_secret() {
        let needs = Needs {
            network: vec![need("api.github.com")],
            ..Needs::default()
        };
        let means = |code: &str| {
            let means = Question::new(None, &needs, code).unwrap().means;
            means[1..means.len() - 1].join("\n")
        };
        assert_eq!(means("text(\"Привет, µs, 你好, 👩‍👩‍👧\")"), "");
        let hidden = means("if (isAdmin\u{202e} ) {}");
        assert!(hidden.contains("its code has characters"), "{hidden}");
        let other = means("fetch(\"https://gіthub.com\")");
        assert!(other.contains("`g[U+0456]thub.com`"), "{other}");
    }

    #[test]
    fn writing_is_more_than_reading() {
        let folder = |access| Needs {
            folders: vec![FolderNeed {
                path: "~/notes".into(),
                access,
                why: "Notes".into(),
            }],
            ..Needs::default()
        };
        let (read, write) = (folder(FolderAccess::Read), folder(FolderAccess::Write));
        assert_eq!(Question::new(Some(&write), &read, ""), None);
        let question = Question::new(Some(&read), &write, "").unwrap();
        assert_eq!(question.wants[0].title, "change files in `~/notes`");
        let means = question.means.join("\n");
        assert!(
            means.contains("change or empty every file in `~/notes`"),
            "{means}"
        );
        // A script that it leaves there could, once somebody runs it.
        assert!(!means.contains("can't send anything"), "{means}");
        let means = Question::new(None, &read, "").unwrap().means.join("\n");
        assert!(means.contains("can't send anything"), "{means}");
    }
}
