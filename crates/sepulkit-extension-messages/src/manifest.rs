//! What an extension adds, as it says itself.
//!
//! Sepulkit keeps this with each version. So it knows the tools and panels of an extension without
//! running it. These types are saved and sent to clients, so they may only grow.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

use crate::{command_line, is_false, keys::is_key, words::is_hidden};

/// In characters. The user reads these.
const LONGEST_TITLE: usize = 80;
const LONGEST_DESCRIPTION: usize = 300;
const LONGEST_REASON: usize = 200;
const LONGEST_FOLDER: usize = 200;
/// Agents get this one each time they ask which tools there are.
const LONGEST_TOOL_DESCRIPTION: usize = 2_000;

const MOST_OF_A_KIND: usize = 50;
const DEEPEST_PARAMETER: usize = 5;

/// It's enough for a clock. The computer has to work each time, as long as somebody sees the panel.
const SHORTEST_REFRESH: f64 = 1.0;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Manifest {
    pub name: String,
    pub description: String,
    pub needs: Needs,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolSpec>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CommandSpec>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub panels: Vec<PanelSpec>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<HookName>,
    /// The languages of code blocks that it draws.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub renderers: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub themes: Vec<Theme>,
    /// How many tests it has.
    pub tests: usize,
    /// It's an MCP server, so most of its code is Sepulkit's own.
    #[serde(skip_serializing_if = "is_false")]
    pub mcp: bool,
}

/// What it may do beyond keeping its own state. The user has to agree.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Needs {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub network: Vec<Need>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<SecretNeed>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub programs: Vec<Need>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<FolderNeed>,
    /// Why it wants to see what the user writes and what agents do.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
    /// Why it wants to know what agents have cost.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub costs: Option<String>,
}

/// A server or a program.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Need {
    /// For a program, this can also be a whole [command line](crate::command_line).
    pub name: String,
    pub why: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretNeed {
    pub name: String,
    /// It's only sent to this one. Empty if it's for a program.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub server: String,
    /// It gets the secret as an environment variable. In the same words as in [`Needs::programs`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    pub why: String,
}

impl SecretNeed {
    /// The server or the program that gets it.
    pub fn receiver(&self) -> &str {
        self.program.as_deref().unwrap_or(&self.server)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderNeed {
    /// `.` for the one of the session. `~` stands for the home folder.
    pub path: String,
    pub access: FolderAccess,
    pub why: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FolderAccess {
    Read,
    Write,
}

impl Needs {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Leaves out what every extension may do anyway, so that nobody is asked about it.
    pub fn without_what_is_free(mut self) -> Self {
        let is_free = |it: &FolderNeed| it.path == "." && it.access == FolderAccess::Read;
        self.folders.retain(|it| !is_free(it));
        self
    }

    /// Whether the user has to agree to each version, and not only to what's new. An agent could
    /// reach servers or change files without an extension, too. But only an extension can use a
    /// secret, or see and answer what happens in all sessions. So an agent that somebody has misled
    /// must not get there without the user noticing.
    pub fn ask_each_time(&self) -> bool {
        !self.secrets.is_empty() || self.conversation.is_some()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: Vec<Parameter>,
    pub read_only: bool,
    /// Whether it may want the user to be asked before a call.
    pub confirms: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Parameter {
    /// Empty for the items of an array.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub r#type: ParameterType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub optional: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub r#enum: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximum: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<Parameter>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<Parameter>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ParameterType {
    #[default]
    String,
    Number,
    Integer,
    Boolean,
    Array,
    Object,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CommandSpec {
    pub name: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// What the user is asked first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PanelSpec {
    pub name: String,
    pub title: String,
    /// Shows it and goes there, and hides it the next time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// How often it gets new data, in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh: Option<f64>,
    /// It wants to know which keys the user presses in it.
    #[serde(skip_serializing_if = "is_false")]
    pub keys: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HookName {
    BeforePrompt,
    BeforeCall,
    AfterCall,
    BeforeEnd,
}

impl HookName {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BeforePrompt => "beforePrompt",
            Self::BeforeCall => "beforeCall",
            Self::AfterCall => "afterCall",
            Self::BeforeEnd => "beforeEnd",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Theme {
    pub name: String,
    pub title: String,
    pub dark: bool,
    /// Such as `#1e1e2e`, by what they are for. What's missing comes from Sepulkit's own theme.
    pub colors: Map<String, Value>,
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub syntax: Map<String, Value>,
}

/// Whether an extension can have this name.
pub fn is_name(name: &str) -> bool {
    let is_fine = |char: char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '-';
    name.starts_with(|char: char| char.is_ascii_lowercase())
        && name.len() <= 40
        && name.chars().all(is_fine)
}

/// The same for what's in it, such as a tool.
fn is_inner_name(name: &str) -> bool {
    let is_fine = |char: char| char.is_ascii_alphanumeric() || matches!(char, '-' | '_');
    name.starts_with(|char: char| char.is_ascii_alphabetic())
        && name.len() <= 60
        && name.chars().all(is_fine)
}

/// `api.github.com`, `localhost:8080` or `*.example.com`.
fn is_server(name: &str) -> bool {
    let name = name.strip_prefix("*.").unwrap_or(name);
    let (host, port) = name.split_once(':').unwrap_or((name, "1"));
    let is_fine = |part: &str| {
        let is_fine =
            |char: char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '-';
        !part.is_empty() && part.chars().all(is_fine)
    };
    port.parse::<u16>().is_ok_and(|port| port > 0) && host.split('.').all(is_fine)
}

/// `~/notes` or `C:/notes`. The user reads this, so it can't be another folder than it looks like.
fn is_folder(path: &str) -> bool {
    let inside = match path.as_bytes() {
        b"." | b"~" => return true,
        [b'~', b'/', ..] | [b'/', b'/', ..] => &path[2..],
        [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic() => &path[3..],
        [b'/', ..] => &path[1..],
        _ => return false,
    };
    // A drive in the middle would count instead of everything before it. Windows leaves out dots and
    // spaces at the end of a name, so `...` would be the folder above it.
    let is_name = |name: &str| {
        !name.is_empty()
            && !name.ends_with(['.', ' '])
            && !name.contains(['`', '"', ':', '?', '*', '<', '>', '|'])
    };
    let inside = inside.strip_suffix(['/', '\\']).unwrap_or(inside);
    inside.split(['/', '\\']).all(is_name)
        && !is_hidden(path)
        && path.chars().count() <= LONGEST_FOLDER
}

fn is_color(value: &Value) -> bool {
    let Some(digits) = value.as_str().and_then(|value| value.strip_prefix('#')) else {
        return false;
    };
    matches!(digits.len(), 3 | 6 | 8) && digits.chars().all(|char| char.is_ascii_hexdigit())
}

/// Collects what's wrong, in words for the author.
struct Check(Vec<String>);

impl Check {
    fn that(&mut self, is_fine: bool, problem: impl FnOnce() -> String) {
        if !is_fine {
            self.0.push(problem());
        }
    }

    fn text(&mut self, what: &str, text: &str, longest: usize) {
        self.that(!text.trim().is_empty(), || format!("{what} is empty."));
        self.that(text.chars().count() <= longest, || {
            format!("{what} is too long. The limit is {longest} characters.")
        });
    }

    fn names<'a>(&mut self, kind: &str, names: impl Iterator<Item = &'a str>) {
        let mut count = 0;
        for name in names {
            count += 1;
            self.that(is_inner_name(name), || {
                format!(
                    "`{name}` can't be the name of a {kind}. Names start with a letter, and have \
                     only letters, digits, - and _."
                )
            });
        }
        self.that(count <= MOST_OF_A_KIND, || {
            format!("There are too many {kind}s. The limit is {MOST_OF_A_KIND}.")
        });
    }

    fn parameter(&mut self, path: &str, parameter: &Parameter, depth: usize) {
        if depth > DEEPEST_PARAMETER {
            return self.0.push(format!("{path} has too many levels."));
        }
        let is_whole = parameter.r#type == ParameterType::Array;
        self.that(is_whole == parameter.items.is_some(), || {
            format!("{path}: an array needs `items`, and nothing else has them.")
        });
        if let Some(items) = &parameter.items {
            self.parameter(&format!("{path}[]"), items, depth + 1);
        }
        for property in &parameter.properties {
            self.parameter(&format!("{path}.{}", property.name), property, depth + 1);
        }
    }

    fn needs(&mut self, needs: &Needs) {
        let reasons = needs
            .network
            .iter()
            .map(|need| (format!("needs.network[\"{}\"]", need.name), &need.why))
            .chain(
                needs
                    .programs
                    .iter()
                    .map(|need| (format!("needs.programs[\"{}\"]", need.name), &need.why)),
            )
            .chain(
                needs
                    .secrets
                    .iter()
                    .map(|need| (format!("needs.secrets.{}.why", need.name), &need.why)),
            )
            .chain(
                needs
                    .folders
                    .iter()
                    .map(|need| (format!("needs.folders[\"{}\"].why", need.path), &need.why)),
            )
            .chain(
                needs
                    .conversation
                    .iter()
                    .map(|why| ("needs.conversation".to_owned(), why)),
            )
            .chain(
                needs
                    .costs
                    .iter()
                    .map(|why| ("needs.costs".to_owned(), why)),
            );
        for (place, why) in reasons {
            self.text(&format!("The reason in `{place}`"), why, LONGEST_REASON);
        }
        for Need { name, .. } in &needs.network {
            self.that(is_server(name), || {
                format!(
                    "`{name}` in `needs.network` isn't the name of a server. Write only that, such \
                     as `api.github.com`, without `https://` and without a path."
                )
            });
        }
        for SecretNeed {
            name,
            server,
            program,
            ..
        } in &needs.secrets
        {
            let is_fine =
                |char: char| char.is_ascii_uppercase() || char.is_ascii_digit() || char == '_';
            // Those of Sepulkit tell its programs who asks them for something.
            let is_name = name.starts_with(|char: char| char.is_ascii_uppercase())
                && !name.starts_with("SEPULKIT_")
                && name.len() <= 60
                && name.chars().all(is_fine);
            self.that(is_name, || {
                format!("The secret `{name}` needs a name such as `GITHUB_TOKEN`.")
            });
            match program {
                None => {
                    let is_known = needs.network.iter().any(|need| need.name == *server);
                    self.that(is_known, || {
                        format!(
                            "The secret `{name}` is for {server}. Add that to `needs.network`, too."
                        )
                    });
                }
                Some(program) => {
                    self.that(server.is_empty(), || {
                        format!("The secret `{name}` can't be for a server and for a program.")
                    });
                    let is_known = needs.programs.iter().any(|need| need.name == *program);
                    self.that(is_known, || {
                        format!(
                            "The secret `{name}` is for `{program}`. Add that to `needs.programs`, \
                             too, in the same words."
                        )
                    });
                }
            }
        }
        let programs = needs.programs.iter();
        self.0
            .extend(programs.filter_map(|need| command_line::problem(&need.name)));
        for FolderNeed { path, .. } in &needs.folders {
            self.that(is_folder(path), || {
                format!(
                    "`{path}` in `needs.folders` has to be `.` for the folder of the session, or a \
                     whole path such as `~/notes`."
                )
            });
        }
    }
}

/// Leaves out what this version of Sepulkit doesn't know.
fn keep_known<T: DeserializeOwned>(all: &mut Map<String, Value>, name: &str) {
    if let Some(Value::Array(items)) = all.get_mut(name) {
        items.retain(|item| T::deserialize(item).is_ok());
    }
}

impl Manifest {
    /// Reads one that Sepulkit has saved or sent. If a newer version of Sepulkit has done that, there can
    /// be something in it that this one doesn't know. Then only that is missing.
    pub fn read(json: Value) -> Self {
        if let Ok(manifest) = Self::deserialize(&json) {
            return manifest;
        }
        let Value::Object(mut all) = json else {
            return Self::default();
        };
        keep_known::<ToolSpec>(&mut all, "tools");
        keep_known::<CommandSpec>(&mut all, "commands");
        keep_known::<PanelSpec>(&mut all, "panels");
        keep_known::<HookName>(&mut all, "hooks");
        keep_known::<Theme>(&mut all, "themes");
        if let Some(Value::Object(needs)) = all.get_mut("needs") {
            keep_known::<Need>(needs, "network");
            keep_known::<SecretNeed>(needs, "secrets");
            keep_known::<Need>(needs, "programs");
            keep_known::<FolderNeed>(needs, "folders");
        }
        serde_json::from_value(Value::Object(all)).unwrap_or_default()
    }

    /// The keys that it wants, and for what, in words for the author.
    pub fn keys(&self) -> impl Iterator<Item = (String, &str)> {
        let commands = self.commands.iter();
        let commands = commands.map(|it| (format!("the command `{}`", it.name), &it.key));
        let panels = self.panels.iter();
        let panels = panels.map(|it| (format!("the panel `{}`", it.name), &it.key));
        let all = commands.chain(panels);
        all.filter_map(|(what, key)| Some((what, key.as_deref()?)))
    }

    /// What's wrong with it, in words for the author. The type checker has already found the rest.
    pub fn problems(&self) -> Vec<String> {
        let mut check = Check(Vec::new());
        let name = &self.name;
        check.that(is_name(name) && name != "sepulkit", || {
            format!(
                "`{name}` can't be the name of an extension. Names have only lower-case letters, \
                 digits and dashes, such as `todo-list`. `sepulkit` is taken."
            )
        });
        check.text("`description`", &self.description, LONGEST_DESCRIPTION);

        check.names("tool", self.tools.iter().map(|it| it.name.as_str()));
        for tool in &self.tools {
            let name = &tool.name;
            let what = format!("The description of the tool `{name}`");
            check.text(&what, &tool.description, LONGEST_TOOL_DESCRIPTION);
            for parameter in &tool.parameters {
                let path = format!("The parameter `{}` of the tool `{name}`", parameter.name);
                check.parameter(&path, parameter, 0);
            }
        }
        check.names("command", self.commands.iter().map(|it| it.name.as_str()));
        for command in &self.commands {
            let name = &command.name;
            let what = format!("The title of the command `{name}`");
            check.text(&what, &command.title, LONGEST_TITLE);
            if let Some(confirm) = &command.confirm {
                let what = format!("`confirm` of the command `{name}`");
                check.text(&what, confirm, LONGEST_DESCRIPTION);
            }
        }
        check.names("panel", self.panels.iter().map(|it| it.name.as_str()));
        for panel in &self.panels {
            let name = &panel.name;
            let what = format!("The title of the panel `{name}`");
            check.text(&what, &panel.title, LONGEST_TITLE);
            let is_fine = |seconds: f64| seconds >= SHORTEST_REFRESH;
            check.that(panel.refresh.is_none_or(is_fine), || {
                format!("The panel `{name}` gets new data too often. Once a second is the most.")
            });
        }
        for (what, key) in self.keys() {
            check.that(is_key(key), || {
                format!(
                    "`{key}` can't be the key of {what}. Write it like `ctrl-shift-t`: ctrl or \
                     alt, maybe shift, and then a key. Not ctrl with alt, because on many \
                     keyboards that types a character."
                )
            });
        }
        let has_reason = self.needs.conversation.is_some();
        check.that(has_reason || self.hooks.is_empty(), || {
            "Hooks hear from all sessions, and what they say reaches the agents there. Say in \
             `needs.conversation` why this extension needs that. The user reads it."
                .into()
        });
        for language in &self.renderers {
            let is_one_word = !language.is_empty() && !language.contains(char::is_whitespace);
            check.that(is_one_word && *language == language.to_lowercase(), || {
                format!(
                    "`{language}` in `renderers` isn't the name of a language in lower case, such as \
                     `csv`. It counts for all ways to write it."
                )
            });
        }
        check.names("theme", self.themes.iter().map(|it| it.name.as_str()));
        for theme in &self.themes {
            let name = &theme.name;
            let what = format!("The title of the theme `{name}`");
            check.text(&what, &theme.title, LONGEST_TITLE);
            for (key, value) in theme.colors.iter().chain(&theme.syntax) {
                check.that(is_color(value), || {
                    format!("`{key}` of the theme `{name}` has to be a colour such as `#1e1e2e`.")
                });
            }
        }
        check.needs(&self.needs);

        let adds_something = !self.tools.is_empty()
            || !self.commands.is_empty()
            || !self.panels.is_empty()
            || !self.hooks.is_empty()
            || !self.renderers.is_empty()
            || !self.themes.is_empty();
        check.that(adds_something, || {
            "The extension adds nothing. Give it tools, commands, panels, hooks, renderers or \
             themes."
                .into()
        });
        check.0
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::listed::{Listed, ListedStatus};

    fn todo() -> Manifest {
        Manifest {
            name: "todo".into(),
            description: "A list.".into(),
            renderers: vec!["csv".into()],
            ..Manifest::default()
        }
    }

    #[test]
    fn a_manifest_that_is_fine_has_no_problems() {
        let mut manifest = todo();
        manifest.commands.push(CommandSpec {
            name: "tidyUp".into(),
            title: "Tidy up".into(),
            key: Some("ctrl-shift-f5".into()),
            confirm: None,
        });
        manifest.needs = Needs {
            network: vec![Need {
                name: "api.github.com".into(),
                why: "Reads the checks".into(),
            }],
            secrets: vec![
                SecretNeed {
                    name: "GITHUB_TOKEN".into(),
                    server: "api.github.com".into(),
                    why: "For private repositories".into(),
                    ..SecretNeed::default()
                },
                SecretNeed {
                    name: "DATABASE_KEY".into(),
                    program: Some("node server.js".into()),
                    why: "Opens the database".into(),
                    ..SecretNeed::default()
                },
            ],
            programs: vec![Need {
                name: "node server.js".into(),
                why: "Starts the server".into(),
            }],
            folders: vec![FolderNeed {
                path: "~/notes".into(),
                access: FolderAccess::Write,
                why: "Keeps the notes".into(),
            }],
            ..Needs::default()
        };
        assert_eq!(manifest.problems(), [""; 0]);
    }

    #[test]
    fn all_problems_are_found_at_once() {
        let mut manifest = todo();
        manifest.name = "Todo list".into();
        manifest.description = " ".into();
        manifest.hooks = vec![HookName::BeforeEnd];
        manifest.tools.push(ToolSpec {
            name: "add todo".into(),
            description: "Adds one.".into(),
            ..ToolSpec::default()
        });
        manifest.needs.network.push(Need {
            name: "https://example.com/a".into(),
            why: String::new(),
        });
        manifest.needs.programs.push(Need {
            name: "./server".into(),
            why: "Starts it".into(),
        });
        manifest.needs.secrets.push(SecretNeed {
            name: "SEPULKIT_KEY".into(),
            program: Some("server".into()),
            why: "Opens it".into(),
            ..SecretNeed::default()
        });
        let problems = manifest.problems().join("\n");
        for expected in [
            "`Todo list` can't be the name of an extension",
            "`description` is empty",
            "`add todo` can't be the name of a tool",
            "Hooks hear from all sessions, and what they say reaches the agents there",
            "`https://example.com/a` in `needs.network` isn't the name of a server",
            "The reason in `needs.network[\"https://example.com/a\"]` is empty",
            "`./server` in `needs.programs` isn't the name of a program",
            "The secret `SEPULKIT_KEY` needs a name such as",
            "The secret `SEPULKIT_KEY` is for `server`. Add that to `needs.programs`",
        ] {
            assert!(problems.contains(expected), "{expected}\n---\n{problems}");
        }
        assert_eq!(problems.lines().count(), 9, "{problems}");
    }

    #[test]
    fn what_a_newer_sepulkit_has_added_is_only_left_out() {
        let json = json!({
            "name": "todo",
            "hooks": ["beforeDream", "beforeEnd"],
            "panels": [{ "name": "main", "title": "Todos", "refresh": 60 }],
            "tools": [
                { "name": "paint", "parameters": [{ "name": "color", "type": "color" }] },
                { "name": "list", "readOnly": true },
            ],
            "needs": {
                "folders": [
                    { "path": "~/a", "access": "watch", "why": "Looks" },
                    { "path": "~/b", "access": "read", "why": "Reads" },
                ],
                "camera": "Smile",
            },
            "sounds": [1],
        });
        let manifest = Manifest::read(json);
        assert_eq!(manifest.name, "todo");
        assert_eq!(manifest.hooks, [HookName::BeforeEnd]);
        assert_eq!(manifest.panels[0].refresh, Some(60.0));
        let tools: Vec<_> = manifest.tools.iter().map(|it| it.name.as_str()).collect();
        assert_eq!(tools, ["list"]);
        let folders: Vec<_> = manifest
            .needs
            .folders
            .iter()
            .map(|it| it.path.as_str())
            .collect();
        assert_eq!(folders, ["~/b"]);

        let list: Vec<Listed> = serde_json::from_value(json!([
            { "manifest": { "name": "a", "hooks": ["beforeDream"] }, "status": "dreaming" },
        ]))
        .unwrap();
        assert_eq!(list[0].manifest.name, "a");
        assert_eq!(list[0].status, ListedStatus::Other);
    }

    #[test]
    fn a_folder_is_what_it_looks_like() {
        for path in [
            ".",
            "~",
            "~/my notes/",
            "~/.config",
            "/srv/data",
            "C:/notes",
            r"D:\notes\2026",
            "//nas/photos",
        ] {
            assert!(is_folder(path), "{path}");
        }
        for path in [
            "",
            "notes",
            "~notes",
            "~/",
            "~/C:/",
            "~/C:/notes",
            "~//nas/photos",
            r"~/\\nas\photos",
            "~/...",
            "~/notes/. /",
            "~/a/../..",
            "/",
            "//",
            "/./.",
            "C:/",
            "C:/.",
            "C:notes",
            "//?/C:/",
            "//./C:/",
        ] {
            assert!(!is_folder(path), "{path}");
        }
    }

    #[test]
    fn servers_have_no_address() {
        for server in [
            "localhost:8080",
            "*.example.com",
            "api.github.com",
            "127.0.0.1",
        ] {
            assert!(is_server(server), "{server}");
        }
        for server in [
            "",
            "*",
            "a b",
            "example.com/x",
            "Example.com",
            "a..b",
            "a:0",
            "a:b",
        ] {
            assert!(!is_server(server), "{server}");
        }
    }
}
