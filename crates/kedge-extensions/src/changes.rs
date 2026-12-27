//! What a version changes, in a few words. The author says so, too, but might forget something.

use kedge_extension_messages::{FolderAccess, Manifest, Needs};

pub fn describe_changes(before: Option<&Manifest>, now: &Manifest) -> Vec<String> {
    let nothing = Manifest::default();
    let old = before.unwrap_or(&nothing);
    let mut changes = Vec::new();
    if before.is_some() && old.description != now.description {
        changes.push(format!("Now says: {}", now.description));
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
    let (old, now) = (privileges(&old.needs), privileges(&now.needs));
    for privilege in now.iter().filter(|it| !old.contains(it)) {
        changes.push(format!("May now {privilege}"));
    }
    for privilege in old.iter().filter(|it| !now.contains(it)) {
        changes.push(format!("Doesn't need to {privilege} any more"));
    }
    changes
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
            None => changes.push(format!("Adds the {kind} `{}`", name(one))),
            Some(at) if old[at] != *one => {
                changes.push(format!("Changes the {kind} `{}`", name(one)));
            }
            Some(_) => {}
        }
    }
    for one in old.iter().filter(|one| find(new, one).is_none()) {
        changes.push(format!("Removes the {kind} `{}`", name(one)));
    }
}

fn privileges(needs: &Needs) -> Vec<String> {
    let network = needs.network.iter().map(|it| format!("reach {}", it.name));
    let secrets = needs.secrets.iter();
    let secrets = secrets.map(|it| format!("use the secret {} for {}", it.name, it.server));
    let programs = needs.programs.iter().map(|it| format!("run {}", it.name));
    let folders = needs.folders.iter().map(|it| match it.access {
        FolderAccess::Read => format!("read files in {}", it.path),
        FolderAccess::Write => format!("change files in {}", it.path),
    });
    let conversation = needs.conversation.iter();
    let conversation = conversation.map(|_| "see what the user and the agents write".to_owned());
    network
        .chain(secrets)
        .chain(programs)
        .chain(folders)
        .chain(conversation)
        .collect()
}

#[cfg(test)]
mod tests {
    use kedge_extension_messages::{HookName, Need, PanelSpec, ToolSpec};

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
                "Now says: A better list",
                "Changes the tool `add`",
                "Adds the tool `sort`",
                "Removes the tool `done`",
                "Adds the panel `main`",
                "May now reach a.example",
            ]
        );
        assert_eq!(describe_changes(Some(&old), &old), [""; 0]);
        assert_eq!(describe_changes(None, &old).len(), 4);
    }
}
