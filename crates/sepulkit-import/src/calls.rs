//! What Copilot's tools do, in one line for the user, and what the user has answered them.

use sepulkit_core::message::ToolCall;
use serde_json::Value;

use crate::{copilot::plain, published::PUBLISH};

/// The longest title, in characters.
const LONGEST: usize = 120;

/// One line about a call, in the same style as for Sepulkit's own tools. `hint` is what Copilot says
/// about it, and `folder` the one of the session.
pub(crate) fn describe(tool: &str, arguments: &Value, hint: Option<&str>, folder: &str) -> String {
    let argument = |names: &[&str]| {
        let mut values = names.iter().filter_map(|name| arguments[*name].as_str());
        let value = values.find(|value| !value.trim().is_empty())?;
        Some(first_line(value))
    };
    let path = || argument(&["path", "file_path", "filePath"]).map(|path| short(&path, folder));
    let title = match tool {
        "powershell" | "bash" | "shell" | "local_shell" => argument(&["description"])
            .or_else(|| argument(&["command"]).map(|command| format!("Run {command}"))),
        "view" | "read" => path().map(|path| format!("Read {path}")),
        "edit" | "str_replace_editor" => path().map(|path| format!("Edit {path}")),
        "create" | "write" => path().map(|path| format!("Create {path}")),
        "apply_patch" => patched(arguments, folder),
        "grep" | "rg" => argument(&["pattern"]).map(|text| format!("Search for {text}")),
        "glob" => argument(&["pattern"]).map(|text| format!("Find {text}")),
        "web_fetch" => argument(&["url"]).map(|url| format!("Open {url}")),
        "web_search" => argument(&["query"]).map(|text| format!("Search the web for {text}")),
        "task" => argument(&["description", "name"]).map(|text| format!("Start an agent: {text}")),
        "skill" => argument(&["skill"]).map(|name| format!("Use the skill {name}")),
        "ask_user" => argument(&["question", "message"]).map(|text| format!("Ask: {text}")),
        "task_complete" => Some("Finish the task".into()),
        // Its message is right before it.
        PUBLISH => Some("Publish it".into()),
        _ => None,
    };
    let title = title.or_else(|| hint.map(first_line).filter(|hint| !hint.is_empty()));
    let title = title.unwrap_or_else(|| {
        // Nobody here knows this tool. One of these probably says the most.
        let about = [
            "description",
            "title",
            "name",
            "message",
            "query",
            "url",
            "path",
        ];
        let name = in_words(tool);
        argument(&about).map_or_else(|| name.clone(), |about| format!("{name}: {about}"))
    });
    match title.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", title[..end].trim_end()),
        None => title,
    }
}

/// Makes `Send message` of `send_message`.
fn in_words(tool: &str) -> String {
    let words = tool.replace(['_', '-'], " ");
    let mut letters = words.chars();
    let first = letters
        .next()
        .map(|letter| letter.to_uppercase().to_string());
    first.unwrap_or_default() + letters.as_str()
}

/// The files that a patch changes. It's a text of its own format, not JSON.
fn patched(arguments: &Value, folder: &str) -> Option<String> {
    let patch = arguments
        .as_str()
        .or_else(|| arguments["patch"].as_str())
        .or_else(|| arguments["input"].as_str())?;
    let mut files = patch.lines().filter_map(|line| {
        ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
            .iter()
            .find_map(|start| line.strip_prefix(start))
    });
    let first = short(files.next()?.trim(), folder);
    Some(match files.count() {
        0 => format!("Edit {first}"),
        1 => format!("Edit {first} and another file"),
        more => format!("Edit {first} and {more} other files"),
    })
}

/// Whether what the tool showed to the user is a change of a file.
pub(crate) fn is_diff(tool: &str, text: &str) -> bool {
    // This one shows files as if all of their lines were unchanged.
    if tool == "view" {
        return false;
    }
    let text = text.trim_start();
    let starts = ["diff --git ", "--- ", "@@ ", "Index: "];
    starts.iter().any(|start| text.starts_with(start))
}

/// Whether a tool changes nothing. Copilot only says it for some calls.
pub(crate) fn is_read_only(tool: &str) -> bool {
    matches!(
        tool,
        "view"
            | "read"
            | "grep"
            | "rg"
            | "glob"
            | "web_fetch"
            | "web_search"
            | "read_powershell"
            | "read_bash"
            | "list_powershell"
            | "list_bash"
            | "read_agent"
            | "list_agents"
    )
}

/// Whether Copilot asks the user something in this call.
pub fn is_question(call: &ToolCall) -> bool {
    call.name == "ask_user"
}

/// What Copilot has asked the user in this call, with everything there was to choose from, and what
/// they've answered.
pub fn answered(call: &ToolCall, result: &str) -> Option<(String, String)> {
    if !is_question(call) {
        return None;
    }
    let mut starts = ["User selected:", "User responded:"].iter();
    let answer = starts.find_map(|start| result.strip_prefix(start))?.trim();
    // Copilot says that by itself while it works alone.
    if answer.is_empty() || answer.starts_with("The user is not available") {
        return None;
    }
    let arguments = serde_json::from_str(&call.arguments).unwrap_or_default();
    let question = question(&arguments).unwrap_or_else(|| call.arguments.clone());
    Some((question, answer.to_owned()))
}

/// It's either a question with some choices, or a form with one or more fields.
fn question(arguments: &Value) -> Option<String> {
    let mut names = ["question", "message"].iter();
    let text = names.find_map(|name| arguments[*name].as_str())?;
    let mut lines = vec![text.trim().to_owned()];
    lines.extend(choices(&arguments["choices"]));
    let fields = arguments["requestedSchema"]["properties"].as_object();
    for (name, field) in fields.into_iter().flatten() {
        let about = ["title", "description"].iter();
        let about: Vec<&str> = about.filter_map(|it| field[*it].as_str()).collect();
        lines.push(format!("{name}: {}", about.join(". ")));
        let items = &field["items"];
        let lists = [
            &field["enum"],
            &field["oneOf"],
            &items["enum"],
            &items["anyOf"],
        ];
        lines.extend(lists.into_iter().flat_map(choices));
    }
    Some(lines.join("\n"))
}

/// A line for each. Some of them have a value, which is what the answer says then.
fn choices(list: &Value) -> Vec<String> {
    let line = |choice: &Value| match (choice.as_str(), &choice["const"], &choice["title"]) {
        (Some(name), ..) => Some(format!("- {name}")),
        (None, Value::String(value), Value::String(title)) => Some(format!("- {value}: {title}")),
        _ => None,
    };
    let choices = list.as_array().into_iter().flatten();
    choices.filter_map(line).collect()
}

fn first_line(text: &str) -> String {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or_default().to_owned();
    match lines.next() {
        Some(_) => first + " ...",
        None => first,
    }
}

/// Relative to the folder if it's in there.
fn short(path: &str, folder: &str) -> String {
    let path = plain(path);
    let is_separator = |c| c == '/' || c == '\\';
    let folder = folder.trim_end_matches(is_separator);
    // Windows doesn't distinguish between large and small letters, and Copilot doesn't either.
    let start = path.get(..folder.len());
    let is_inside = !folder.is_empty()
        && start.is_some_and(|start| start.eq_ignore_ascii_case(folder))
        && path[folder.len()..].starts_with(is_separator);
    match is_inside {
        true => path[folder.len()..]
            .trim_start_matches(is_separator)
            .to_owned(),
        false => path,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn titles() {
        let title = |tool: &str, arguments: Value| {
            describe(tool, &arguments, Some("do\nit"), r"C:\work\app")
        };
        for (tool, arguments, expected) in [
            (
                "powershell",
                json!({"command": "ls\nps", "description": "List"}),
                "List",
            ),
            ("bash", json!({"command": "\n ls \n ps"}), "Run ls ..."),
            (
                "view",
                json!({"path": r"c:\Work\app\src\main.rs"}),
                r"Read src\main.rs",
            ),
            (
                "view",
                json!({"path": r"\\?\C:\work\app\a.rs"}),
                "Read a.rs",
            ),
            (
                "view",
                json!({"path": r"C:\work\apple\a"}),
                r"Read C:\work\apple\a",
            ),
            ("edit", json!({"path": "a.txt"}), "Edit a.txt"),
            ("create", json!({"file_path": "/tmp/a"}), "Create /tmp/a"),
            ("rg", json!({"pattern": "fn main"}), "Search for fn main"),
            ("task_complete", json!({}), "Finish the task"),
            ("unknown", json!({"a": 1}), "do ..."),
            ("view", json!([1]), "do ..."),
            (
                "apply_patch",
                json!("*** Begin Patch\n*** Update File: a.rs\n@@\n*** Add File: b.rs\n+x"),
                "Edit a.rs and another file",
            ),
        ] {
            assert_eq!(title(tool, arguments), expected);
        }
        for (arguments, expected) in [
            (
                json!({"id": "1", "message": "Hi.\nHow are you?"}),
                "Send message: Hi. ...",
            ),
            (json!({"id": "1", "message": 2}), "Send message"),
            (Value::Null, "Send message"),
        ] {
            assert_eq!(describe("send_message", &arguments, None, ""), expected);
        }
        let long = title("bash", json!({"command": "é".repeat(500)}));
        assert_eq!(long.chars().count(), LONGEST + 1);
    }

    #[test]
    fn only_edits_have_diffs() {
        let diff = "\ndiff --git a/x b/x\n@@ -1 +1 @@\n-a\n+b";
        assert!(is_diff("edit", diff) && is_diff("anything", "--- a\n+++ b"));
        assert!(!is_diff("view", diff) && !is_diff("edit", "File created"));
    }
}
