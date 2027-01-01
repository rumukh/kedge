//! What a version changes, in a few words. The author says so, too, but might forget something.

use std::time::Duration;

use sepulkit_extension_messages::{FolderAccess, Manifest, Needs, marked, quoted};
use similar::{ChangeTag, TextDiff};

/// In bytes. Nobody reads more than that before they answer a question.
const LONGEST_DIFF: usize = 20_000;

/// Very different files can take long. After this time, a diff that isn't the shortest one will do.
pub const PATIENCE: Duration = Duration::from_millis(500);

pub fn describe_changes(before: Option<&Manifest>, now: &Manifest) -> Vec<String> {
    let old = before.map(|before| privileges(&before.needs));
    let old = old.unwrap_or_default();
    let mut changes = other_changes(before, now);
    let new = privileges(&now.needs).into_iter();
    let new = new.filter(|privilege| !old.contains(privilege));
    changes.extend(new.map(|privilege| format!("May now {privilege}")));
    changes
}

/// The same without new privileges.
pub fn other_changes(before: Option<&Manifest>, now: &Manifest) -> Vec<String> {
    let nothing = Manifest::default();
    let old = before.unwrap_or(&nothing);
    let mut changes = Vec::new();
    if before.is_some() && old.description != now.description {
        changes.push(format!(
            "Now says about itself: {}",
            quoted(&now.description)
        ));
    }
    compare(&mut changes, "tool", &old.tools, &now.tools, |it| &it.name);
    compare(
        &mut changes,
        "command",
        &old.commands,
        &now.commands,
        |it| &it.name,
    );
    compare(&mut changes, "panel", &old.panels, &now.panels, |it| {
        &it.name
    });
    let hooks = |manifest: &Manifest| -> Vec<String> {
        let hooks = manifest.hooks.iter();
        hooks.map(|hook| hook.as_str().to_owned()).collect()
    };
    compare(&mut changes, "hook", &hooks(old), &hooks(now), |it| it);
    let kind = "drawing of code in";
    compare(&mut changes, kind, &old.renderers, &now.renderers, |it| it);
    compare(&mut changes, "theme", &old.themes, &now.themes, |it| {
        &it.name
    });
    let now = privileges(&now.needs);
    let gone = privileges(&old.needs).into_iter();
    let gone = gone.filter(|privilege| !now.contains(privilege));
    changes.extend(gone.map(|privilege| format!("Doesn't need to {privilege} any more")));
    changes
}

/// How much of its code is different, in words and as a diff.
pub fn compare_code(old: &str, new: &str) -> (String, Option<String>) {
    let mut config = TextDiff::configure();
    let diff = config.timeout(PATIENCE).diff_lines(old, new);
    let count = |tag| {
        let changes = diff.iter_all_changes();
        changes.filter(|change| change.tag() == tag).count()
    };
    let lines = |count| match count {
        1 => "1 line".to_owned(),
        count => format!("{count} lines"),
    };
    let text = match (count(ChangeTag::Insert), count(ChangeTag::Delete)) {
        (new, 0) => format!("Adds {} to its code", lines(new)),
        (0, gone) => format!("Removes {} of its code", lines(gone)),
        (new, gone) => format!("Adds {} to its code and removes {gone}", lines(new)),
    };
    let diff = diff.unified_diff().context_radius(3).to_string();
    (text, Some(diff).filter(|diff| diff.len() <= LONGEST_DIFF))
}

fn compare<T: PartialEq>(
    changes: &mut Vec<String>,
    kind: &str,
    old: &[T],
    new: &[T],
    name: impl Fn(&T) -> &String,
) {
    let find = |all: &[T], one: &T| all.iter().position(|other| name(other) == name(one));
    for one in new {
        match find(old, one) {
            None => changes.push(format!("Adds the {kind} {}", marked(name(one)))),
            Some(at) if old[at] != *one => {
                changes.push(format!("Changes the {kind} {}", marked(name(one))));
            }
            Some(_) => {}
        }
    }
    for one in old.iter().filter(|one| find(new, one).is_none()) {
        changes.push(format!("Removes the {kind} {}", marked(name(one))));
    }
}

fn privileges(needs: &Needs) -> Vec<String> {
    let network = needs.network.iter();
    let network = network.map(|it| format!("reach {}", marked(&it.name)));
    let secrets = needs.secrets.iter();
    let secrets = secrets.map(|it| {
        let (name, receiver) = (marked(&it.name), marked(it.receiver()));
        match it.program {
            None => format!("use the secret {name} for {receiver}"),
            Some(_) => format!("give the secret {name} to {receiver}"),
        }
    });
    let programs = needs.programs.iter();
    let programs = programs.map(|it| format!("run {}", marked(&it.name)));
    let folders = needs.folders.iter().map(|it| match it.access {
        FolderAccess::Read => format!("read files in {}", marked(&it.path)),
        FolderAccess::Write => format!("change files in {}", marked(&it.path)),
    });
    let conversation = needs.conversation.iter();
    let conversation = conversation.map(|_| "see what the user and the agents write".to_owned());
    let costs = needs.costs.iter();
    let costs = costs.map(|_| "see what agents have cost".to_owned());
    network
        .chain(secrets)
        .chain(programs)
        .chain(folders)
        .chain(conversation)
        .chain(costs)
        .collect()
}

#[cfg(test)]
mod tests {
    use sepulkit_extension_messages::{HookName, Need, PanelSpec, ToolSpec};

    use super::*;

    #[test]
    fn changes_are_named() {
        let tool = |name: &str, description: &str| ToolSpec {
            name: name.into(),
            description: description.into(),
            ..ToolSpec::default()
        };
        let old = Manifest {
            description: "A list".into(),
            tools: vec![tool("add", "Adds"), tool("done", "Ends"), tool("same", "")],
            hooks: vec![HookName::BeforeEnd],
            ..Manifest::default()
        };
        let mut new = old.clone();
        new.description = "A better list".into();
        new.tools = vec![tool("add", "Adds one"), tool("sort", ""), tool("same", "")];
        new.panels.push(PanelSpec {
            name: "main".into(),
            ..PanelSpec::default()
        });
        new.needs.network.push(Need {
            name: "a.example".into(),
            why: String::new(),
        });
        assert_eq!(
            describe_changes(Some(&old), &new),
            [
                "Now says about itself: \"A better list\"",
                "Changes the tool `add`",
                "Adds the tool `sort`",
                "Removes the tool `done`",
                "Adds the panel `main`",
                "May now reach `a.example`",
            ]
        );
        assert_eq!(describe_changes(Some(&old), &old), [""; 0]);
        assert_eq!(describe_changes(None, &old).len(), 4);
        // The user is asked about new privileges anyway.
        assert_eq!(other_changes(Some(&old), &new).len(), 5);
    }

    #[test]
    fn code_is_compared() {
        let words = |old: &str, new: &str| compare_code(old, new).0;
        assert_eq!(words("a\n", "a\nb\n"), "Adds 1 line to its code");
        assert_eq!(words("a\nb\nc\n", "c\n"), "Removes 2 lines of its code");
        let (words, diff) = compare_code("a\nb\nc\n", "a\nx\ny\nc\n");
        assert_eq!(words, "Adds 2 lines to its code and removes 1");
        assert_eq!(diff.unwrap(), "@@ -1,3 +1,4 @@\n a\n-b\n+x\n+y\n c\n");
        let long = "line\n".repeat(LONGEST_DIFF / 5);
        assert_eq!(compare_code("", &long).1, None);
    }
}
