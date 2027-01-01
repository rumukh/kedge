//! The arguments of a call.

use ahp_types::state::ToolInput;
use sepulkit_highlight::Language;
use serde_json::{Map, Value};

use super::Tool;
use crate::contents::{Content, Contents};

/// The tool that uses those of extensions.
pub const EXTENSION: &str = "ext";

pub enum Arguments {
    Named(Map<String, Value>),
    /// They aren't what they should be.
    Raw(String),
    Coming,
    Failed(String),
    /// The host doesn't say.
    Hidden,
}

impl Arguments {
    pub fn read(input: Option<&ToolInput>, contents: &mut Contents) -> Self {
        let text = match input {
            Some(ToolInput::Inline(text)) => text,
            Some(ToolInput::ContentRef(input)) => {
                match contents.get(&input.uri, input.nonce.as_deref(), input.size_hint) {
                    Content::Text(text, None) => text,
                    Content::Coming => return Self::Coming,
                    Content::Failed(problem) => return Self::Failed(problem.clone()),
                    Content::Text(_, Some(_)) | Content::Other(_) => return Self::Hidden,
                }
            }
            None => return Self::Hidden,
        };
        match serde_json::from_str(text) {
            Ok(Value::Object(values)) => Self::Named(values),
            _ => Self::Raw(text.clone()),
        }
    }

    /// Models use the tools of extensions through Sepulkit's tool `ext`. That gets the name of the
    /// tool, and its arguments, usually as JSON in a text. Nobody could read that well.
    ///
    /// `called` is the one that it's about in the words of the host. For an MCP server, that's a tool of the
    /// server, and the model uses it through the tool `call` of the extension, in the same way again.
    pub fn unfold(&mut self, called: Option<&str>) {
        let Self::Named(values) = self else { return };
        let Some(mut inner) = given(values) else {
            return;
        };
        let of_server = of_server(values, &inner);
        if let Some((tool, given)) = of_server.filter(|(tool, _)| Some(&**tool) == called) {
            values.insert("tool".into(), tool.into());
            inner = given;
        }
        if inner.keys().any(|name| values.contains_key(name)) {
            values.insert("arguments".into(), Value::Object(inner));
        } else {
            values.remove("arguments");
            values.extend(inner);
        }
    }

    fn get(&self, name: &str) -> Option<&Value> {
        match self {
            Self::Named(values) => values.get(name),
            _ => None,
        }
    }

    pub fn text(&self, name: &str) -> Option<&str> {
        self.get(name)?.as_str()
    }

    /// All texts in there, also the names.
    pub fn texts(&self) -> Vec<&str> {
        let mut texts = Vec::new();
        match self {
            Self::Named(values) => add_object(values, &mut texts),
            Self::Raw(text) => texts.push(text),
            Self::Coming | Self::Failed(_) | Self::Hidden => {}
        }
        texts
    }

    pub fn number(&self, name: &str) -> Option<u32> {
        let number = self.get(name)?;
        // Models also write `10.0`.
        let number = number.as_u64().or(number.as_f64().map(|it| it as u64))?;
        u32::try_from(number).ok()
    }
}

fn given(values: &Map<String, Value>) -> Option<Map<String, Value>> {
    match values.get("arguments")? {
        Value::String(text) => serde_json::from_str(text).ok(),
        Value::Object(given) => Some(given.clone()),
        _ => None,
    }
}

/// The tool of a server and what it gets. `None` if there's anything else in there, because then, somebody has
/// to show it as it is.
fn of_server(
    values: &Map<String, Value>,
    inner: &Map<String, Value>,
) -> Option<(String, Map<String, Value>)> {
    let server = values.get("tool")?.as_str()?.strip_suffix(".call")?;
    let tool = inner.get("tool")?.as_str()?;
    let known = ["tool", "arguments", "answers"];
    if !inner.keys().all(|name| known.contains(&&**name)) {
        return None;
    }
    let mut all = match inner.contains_key("arguments") {
        true => given(inner)?,
        false => Map::new(),
    };
    // What the user has said when the server wanted to know something.
    if let Some(answers) = inner.get("answers")
        && all.insert("answers".into(), answers.clone()).is_some()
    {
        return None;
    }
    Some((format!("{server}.{tool}"), all))
}

/// One of several changes that a model wants to make at once.
pub struct Edit<'a> {
    pub path: &'a str,
    pub old: &'a str,
    pub new: &'a str,
    /// It's about every place in the file where the old text is.
    pub is_everywhere: bool,
}

impl<'a> Edit<'a> {
    /// All of them, or nothing if there's anything in there that isn't known. Then somebody has to show it as it
    /// is, or the user would allow something that they haven't seen.
    pub fn read_all(changes: &'a Value) -> Option<Vec<Self>> {
        let changes = changes.as_array().filter(|changes| !changes.is_empty())?;
        changes.iter().map(Self::read).collect()
    }

    fn read(change: &'a Value) -> Option<Self> {
        let values = change.as_object()?;
        let text = |name: &str| values.get(name)?.as_str();
        let known = ["path", "old_text", "new_text", "all"];
        let is_everywhere = match values.get("all") {
            None => false,
            Some(all) => all.as_bool()?,
        };
        let is_known = values.keys().all(|name| known.contains(&&**name));
        is_known.then_some(Self {
            path: text("path")?,
            old: text("old_text")?,
            new: text("new_text")?,
            is_everywhere,
        })
    }
}

fn add_object<'a>(values: &'a Map<String, Value>, texts: &mut Vec<&'a str>) {
    for (name, value) in values {
        texts.push(name);
        add_value(value, texts);
    }
}

fn add_value<'a>(value: &'a Value, texts: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => texts.push(text),
        Value::Array(values) => values.iter().for_each(|value| add_value(value, texts)),
        Value::Object(values) => add_object(values, texts),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// What a call will be about. The host only says it when the model has written all arguments, and
/// for a long file, that takes a while.
pub fn title(tool: Tool, name: &str, partial: &str) -> String {
    let (verb, argument) = match (tool, name) {
        (Tool::Command, _) => ("Run", "command"),
        (Tool::Edit, "write") => ("Write", "path"),
        (Tool::Edit, _) => ("Edit", "path"),
        (Tool::Read, _) => ("Read", "path"),
        (Tool::Other, EXTENSION) => ("Use", "tool"),
        (Tool::Other, _) => return name.to_owned(),
    };
    match first_line(partial, argument) {
        Some(object) => format!("{verb} {object}"),
        None => name.to_owned(),
    }
}

/// The first line of a text in JSON that isn't complete.
fn first_line(json: &str, name: &str) -> Option<String> {
    let name = format!("\"{name}\"");
    let after = &json[json.find(&name)? + name.len()..];
    let text = after.trim_start().strip_prefix(':')?;
    let text = text.trim_start().strip_prefix('"')?;
    let mut line = String::new();
    let mut chars = text.chars();
    while let Some(char) = chars.next() {
        match char {
            '"' => break,
            '\\' => match chars.next()? {
                'n' | 'r' => break,
                't' => line.push(' '),
                'u' => {
                    let code: String = chars.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&code, 16).ok()?;
                    line.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                }
                other => line.push(other),
            },
            other => line.push(other),
        }
    }
    Some(line).filter(|line| !line.trim().is_empty())
}

/// The language of a command, because the host doesn't say which shell it has.
pub fn shell(command: &str, folder: Option<&str>) -> Language {
    let is_windows = match folder {
        Some(folder) => folder.contains('\\'),
        None => command.contains("$env:") || has_cmdlet(command),
    };
    match is_windows {
        true => Language::PowerShell,
        false => Language::Bash,
    }
}

/// Whether there's something in it like `Get-ChildItem`.
fn has_cmdlet(command: &str) -> bool {
    let words = command.split(|char: char| !char.is_alphanumeric() && char != '-');
    let mut pairs = words.filter_map(|word| word.split_once('-'));
    pairs.any(|(verb, noun)| {
        let is_name = |name: &str| {
            name.starts_with(|char: char| char.is_ascii_uppercase())
                && name.contains(|char: char| char.is_ascii_lowercase())
        };
        is_name(verb) && is_name(noun)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_there_before_the_arguments_are_complete() {
        for (tool, name, partial, expected) in [
            (
                Tool::Command,
                "shell",
                r#"{"command": "cargo te"#,
                "Run cargo te",
            ),
            (
                Tool::Command,
                "shell",
                r#"{"command":"a \"b\"\nc"}"#,
                "Run a \"b\"",
            ),
            (
                Tool::Edit,
                "write",
                r#"{"path":"C:\\a\\ü.rs","content":"x"#,
                "Write C:\\a\\ü.rs",
            ),
            (Tool::Edit, "edit", r#"{"path":"\u00fc","#, "Edit ü"),
            (Tool::Read, "read", r#"{"pa"#, "read"),
            (Tool::Read, "read", r#"{"path":"a\"#, "read"),
            (Tool::Other, "search", r#"{"path":"a"}"#, "search"),
            (
                Tool::Other,
                "ext",
                r#"{"tool":"todo.add","arg"#,
                "Use todo.add",
            ),
        ] {
            assert_eq!(title(tool, name, partial), expected);
        }
    }

    #[test]
    fn commands_have_a_language() {
        for (command, folder, expected) in [
            ("ls -la", None, Language::Bash),
            (
                "Get-ChildItem . | Select-Object Name",
                None,
                Language::PowerShell,
            ),
            ("$env:A = 1", None, Language::PowerShell),
            ("git log --Since-Then", None, Language::Bash),
            ("ls", Some(r"C:\work"), Language::PowerShell),
            ("echo Not-Here", Some("/work"), Language::Bash),
        ] {
            assert_eq!(shell(command, folder), expected, "{command}");
        }
    }
}
