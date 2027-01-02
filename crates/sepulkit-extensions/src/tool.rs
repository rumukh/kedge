//! The `ext` tool: the way to everything that extensions add for agents, and to extensions
//! themselves.
//!
//! The tools that a model gets can't change during a session, because that would throw away the
//! prompt cache. That's why there's one tool for all extensions, and why its description is final.
//! Sepulkit's own entries are in there, too, under the name `sepulkit`. So they cost nothing until an agent
//! asks for them.

use std::{
    collections::BTreeMap,
    fmt::Write,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use base64::{Engine, prelude::BASE64_STANDARD};
use futures_util::future::join_all;
use sepulkit_core::{
    id::SessionId,
    message::Part,
    tool::{CallCheck, Tool, ToolContext, ToolOutcome, ToolSpec, Workplace},
};
use sepulkit_extension_messages::{
    Author, Event, HookName, Manifest, Outcome, Parameter, Question, ToolSpec as ExtensionTool,
    in_one_line,
    parts::{self, Part as PanelPart},
    quoted,
};
use sepulkit_tools::pictures::for_models;
use serde::Deserialize;
use serde_json::{Value, json};
use similar::TextDiff;

use crate::{
    changes, guide,
    input::{self, signature},
    manager::{Extensions, Inner, Manner, PanelKey, Place, Suggestion, read},
    news::{Known, in_short},
    pictures,
    publish::{LARGEST_SOURCE, Look, MOST_LOOKS, Prepared, Published, Unfit},
    runner::{Trouble, Version},
};

/// The name of Sepulkit's own entries. No extension can have it.
const OWN: &str = "sepulkit";

/// In bytes. The rest of a longer output is only in a file.
const LONGEST_OUTPUT: usize = 30_000;
const LONGEST_DIFF: usize = 12_000;
const LONGEST_TITLE: usize = 120;

/// What the user sees of a call is saved with the session. A picture needs the most space.
const LARGEST_VIEW: usize = 5_000_000;

/// An agent gets so many from one call. All of them stay in its conversation.
const MOST_IMAGES: usize = 4;

/// So long, an agent waits until a panel has its data.
const LOADING: Duration = Duration::from_secs(10);

pub struct Ext {
    spec: ToolSpec,
    earlier: [ToolSpec; 1],
    extensions: Extensions,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    tool: Option<String>,
    /// Text is what we ask for. Some models send the object itself, and that's just as good.
    arguments: Option<Value>,
}

/// What a call is about.
enum Wanted {
    List,
    Own(Own, Value),
    /// A tool of an extension, with checked arguments.
    Tool {
        version: Arc<Version>,
        tool: ExtensionTool,
        input: Value,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Own {
    Guide,
    Publish,
    Source,
    Status,
    GoBack,
    TurnOff,
    Show,
}

/// A panel as it is in a session, with the data that it has loaded.
#[derive(Default)]
struct Seen {
    look: Option<Look>,
    /// Why the data isn't in there.
    problem: Option<String>,
}

/// Sepulkit's own entries, described like the tools of extensions.
static OWN_TOOLS: LazyLock<Vec<(Own, ExtensionTool)>> = LazyLock::new(|| {
    let tool = |own, name: &str, read_only, description: &str, parameters: Value| {
        let tool = ExtensionTool {
            name: name.into(),
            description: description.into(),
            parameters: serde_json::from_value(parameters).unwrap_or_default(),
            read_only,
            confirms: false,
        };
        (own, tool)
    };
    let extension = json!({ "name": "extension", "type": "string" });
    let version = json!({ "name": "version", "type": "integer", "optional": true });
    vec![
        tool(
            Own::Guide,
            "guide",
            true,
            "How to write an extension. It's one TypeScript file and can add tools for you, MCP \
             servers, and for the user commands, panels, hooks, ways to draw code blocks, and themes. \
             It goes live while everything keeps running. Read this before you write one.",
            json!([
                { "name": "for", "type": "array", "items": { "type": "string", "enum": guide::KINDS },
                  "optional": true,
                  "description": "What you want to write, so that you only get what you need for that. \
                                  `panel` also has commands and ways to draw code blocks" },
                { "name": "example", "type": "string", "enum": guide::examples(),
                  "optional": true, "description": "Only this example, without the guide" },
            ]),
        ),
        tool(
            Own::Publish,
            "publish",
            false,
            "Checks an extension, runs its tests and puts it live. Returns everything that's wrong \
             with it, or what the user sees now. Pictures show the panels, also as the tests have \
             left them.",
            json!([
                { "name": "path", "type": "string", "description": "The TypeScript file" },
                { "name": "change", "type": "string", "optional": true,
                  "description": "What's new in this version, in a few words for the user" },
                { "name": "check", "type": "boolean", "optional": true,
                  "description": "Only do that, without putting it live" },
            ]),
        ),
        tool(
            Own::Source,
            "source",
            true,
            "Writes the source of an extension into a file and returns it. Change that file and \
             publish it to make a new version, no matter who has written the last one.",
            json!([extension, version]),
        ),
        tool(
            Own::Status,
            "status",
            true,
            "How an extension is doing: its versions, what went wrong, and the end of its log.",
            json!([extension]),
        ),
        tool(
            Own::GoBack,
            "goBack",
            false,
            "Goes back to an older version of an extension. The user is asked.",
            json!([extension, version]),
        ),
        tool(
            Own::TurnOff,
            "turnOff",
            false,
            "Switches an extension off. The user is asked.",
            json!([extension]),
        ),
        tool(
            Own::Show,
            "show",
            true,
            "Opens a panel for the user, switches to a theme, or both. They can undo that. Returns \
             a picture of the panel.",
            json!([
                extension,
                { "name": "panel", "type": "string", "optional": true },
                { "name": "theme", "type": "string", "optional": true },
            ]),
        ),
    ]
});

impl Ext {
    pub fn new(extensions: Extensions) -> Self {
        let spec = ToolSpec {
            name: "ext".into(),
            // In a trial, small models said that they can't change Sepulkit until this told them.
            description: "Extends Sepulkit, the program that you run in and that the user sees. If \
                          they want something new there, such as a panel, a command, a theme, an MCP \
                          server or a tool for you, call `sepulkit.guide` and write it. It's live at \
                          once, while everything keeps running. This is also how you use the tools \
                          that extensions have added. They can come and go at any time. Without \
                          `tool`, this lists all of them with their arguments."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "tool": { "type": "string" },
                    "arguments": {
                        // Not an object, because some servers refuse one whose properties
                        // aren't known.
                        "type": "string",
                        "description": "A JSON object with the tool's arguments.",
                    },
                },
                "additionalProperties": false,
            }),
        };
        // Until 0.8.
        let before_servers = ToolSpec {
            description: "Extends Sepulkit, the program that you run in and that the user sees. If \
                          they want something new there, such as a panel, a command, a theme or a \
                          tool for you, call `sepulkit.guide` and write it. It's live at once, while \
                          everything keeps running. This is also how you use the tools that \
                          extensions have added. They can come and go at any time. Without `tool`, \
                          this lists all of them with their arguments."
                .into(),
            ..spec.clone()
        };
        Self {
            spec,
            earlier: [before_servers],
            extensions,
        }
    }

    fn inner(&self) -> &Arc<Inner> {
        &self.extensions.0
    }

    fn read(&self, arguments: &Value) -> Result<Wanted, String> {
        let Arguments { tool, arguments } = Arguments::deserialize(arguments)
            .map_err(|problem| format!("Invalid arguments: {problem}."))?;
        let Some(tool) = tool.filter(|tool| !tool.is_empty()) else {
            return Ok(Wanted::List);
        };
        let input = match arguments {
            None | Some(Value::Null) => json!({}),
            Some(Value::String(text)) if text.trim().is_empty() => json!({}),
            Some(Value::String(text)) => serde_json::from_str(&text)
                .map_err(|problem| format!("`arguments` isn't valid JSON: {problem}."))?,
            Some(value) => value,
        };
        let (extension, name) = tool.split_once('.').unwrap_or((&tool, ""));
        let explain = |tool: &ExtensionTool, problems: String| {
            let signature = signature(&tool.parameters);
            format!("{problems}\n{extension}.{name} takes ({signature}).")
        };
        if extension == OWN {
            let (own, spec) = OWN_TOOLS
                .iter()
                .find(|(_, spec)| spec.name == name)
                .ok_or_else(|| unknown(&tool, OWN, OWN_TOOLS.iter().map(|(_, spec)| spec)))?;
            let input = input::check(&spec.parameters, &input);
            return Ok(Wanted::Own(*own, input.map_err(|it| explain(spec, it))?));
        }
        let version = self.inner().current(extension)?;
        let is_on = self.inner().live().iter().any(|it| it.name == version.name);
        let tools = &version.manifest.tools;
        let spec = tools.iter().find(|spec| spec.name == name && is_on);
        let Some(spec) = spec.cloned() else {
            let mut text = match is_on {
                true => unknown(&tool, extension, tools.iter()),
                false => format!("The extension {extension} is off, so it has no tools."),
            };
            if let Some(setback) = self.inner().setback(extension) {
                let (version, why) = (setback.version, setback.why);
                let _ = write!(text, " Version {version} of it didn't work: {why}");
            }
            return Err(text);
        };
        let input = input::check(&spec.parameters, &input).map_err(|it| explain(&spec, it))?;
        Ok(Wanted::Tool {
            version,
            tool: spec,
            input,
        })
    }

    fn list(&self) -> String {
        let mut text = String::from(
            "Call one with `tool` and `arguments`, for example {\"tool\": \"sepulkit.status\", \
             \"arguments\": \"{\\\"extension\\\": \\\"todo\\\"}\"}.\n",
        );
        for version in self.inner().live() {
            let Version { name, manifest, .. } = &*version;
            if !manifest.tools.is_empty() {
                let _ = write!(text, "\n{name}: {}\n", manifest.description);
                describe_tools(&mut text, name, manifest.tools.iter());
            }
        }
        text.push_str("\nsepulkit: Changes Sepulkit itself while it runs, with extensions.\n");
        describe_tools(&mut text, OWN, OWN_TOOLS.iter().map(|(_, spec)| spec));
        text.truncate(text.trim_end().len());
        text
    }
}

fn unknown<'a>(
    wanted: &str,
    extension: &str,
    tools: impl Iterator<Item = &'a ExtensionTool>,
) -> String {
    let names: Vec<_> = tools.map(|it| format!("{extension}.{}", it.name)).collect();
    match names.is_empty() {
        true => format!("There's no tool {wanted}. The extension {extension} has none."),
        false => format!("There's no tool {wanted}. There is: {}.", names.join(", ")),
    }
}

fn describe_tools<'a>(
    text: &mut String,
    extension: &str,
    tools: impl Iterator<Item = &'a ExtensionTool>,
) {
    for tool in tools {
        let ExtensionTool {
            name, description, ..
        } = tool;
        let signature = signature(&tool.parameters);
        let _ = writeln!(text, "- {extension}.{name}({signature}): {description}");
        describe_parameters(text, "", &tool.parameters);
    }
}

fn describe_parameters(text: &mut String, path: &str, parameters: &[Parameter]) {
    for parameter in parameters {
        let path = format!("{path}{}", parameter.name);
        if let Some(description) = &parameter.description {
            let _ = writeln!(text, "    {path}: {description}");
        }
        describe_parameters(text, &format!("{path}."), &parameter.properties);
        if let Some(items) = &parameter.items {
            describe_parameters(text, &format!("{path}[]."), &items.properties);
        }
    }
}

fn place(place: &Workplace) -> Place {
    Place {
        session: place.session,
        folder: place.folder.clone(),
        trusted: place.trusted,
        is_far: false,
    }
}

fn done(text: impl Into<String>) -> ToolOutcome {
    ToolOutcome {
        parts: vec![Part::Text(text.into())],
        ..ToolOutcome::default()
    }
}

fn failed(problem: impl Into<String>) -> ToolOutcome {
    ToolOutcome {
        is_error: true,
        ..done(problem)
    }
}

/// An argument that was checked before.
fn text<'a>(input: &'a Value, name: &str) -> &'a str {
    input[name].as_str().unwrap_or_default()
}

/// What an agent wants to write.
fn kinds(input: &Value) -> Vec<&str> {
    let kinds = input["for"].as_array().into_iter().flatten();
    kinds.filter_map(Value::as_str).collect()
}

/// The agent only wants to know whether something is wrong with an extension.
fn is_check(input: &Value) -> bool {
    input["check"] == true
}

fn version(input: &Value) -> Option<u32> {
    input["version"].as_u64()?.try_into().ok()
}

const UNTRUSTED: &str = "This folder isn't trusted.";

const CHANGED: &str = "What this call would do has changed since it was checked, and now the user has \
                       to be asked first. So it didn't run. Call it again.";

#[async_trait]
impl Tool for Ext {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn earlier(&self) -> &[ToolSpec] {
        &self.earlier
    }

    fn check(&self, arguments: &Value, workplace: &Workplace) -> Result<CallCheck, String> {
        loop {
            match self.look_at(arguments, workplace) {
                // The next round is about the new one.
                Err(Trouble::Replaced(_)) => {}
                looked => return looked.map_err(|trouble| trouble.to_string()),
            }
        }
    }

    async fn run(&self, arguments: Value, context: ToolContext) -> ToolOutcome {
        loop {
            let wanted = match self.read(&arguments) {
                Ok(wanted) => wanted,
                Err(problem) => return failed(problem),
            };
            match wanted {
                Wanted::List => {
                    let live = self.inner().live();
                    let learn = |known: &mut Known| {
                        let versions = live.iter().map(|it| (it.name.to_string(), it.number));
                        known.tools.extend(versions);
                    };
                    self.inner().learn(context.place.session, learn).await;
                    return done(self.list());
                }
                Wanted::Own(own, input) => return self.run_own(own, &input, &context).await,
                Wanted::Tool {
                    version,
                    tool,
                    input,
                } => {
                    // Otherwise, there's another version by now, and the next round is about that.
                    if let Some(outcome) = self.call(&version, &tool, input, &context).await {
                        return outcome;
                    }
                }
            }
        }
    }
}

impl Ext {
    /// For an extension that gets published, this already does all the checks. They change nothing,
    /// and only they can tell what the user has to be asked.
    fn look_at(&self, arguments: &Value, workplace: &Workplace) -> Result<CallCheck, Trouble> {
        let inner = self.inner();
        let place = place(workplace);
        let wanted = self.read(arguments)?;
        let allowed = |title: &str, read_only| CallCheck {
            title: self::title(title),
            read_only,
            needs_approval: None,
            details: Value::Null,
        };
        let asks = |title: &str, reason: String| CallCheck {
            needs_approval: Some(reason),
            ..allowed(title, false)
        };
        Ok(match wanted {
            Wanted::List => allowed("List the tools of extensions", true),
            Wanted::Tool {
                version,
                tool,
                input,
            } => {
                let (name, given) = shown(&version, &tool.name, &input);
                let title = match given.as_object().is_none_or(|given| given.is_empty()) {
                    true => format!("Use {name}"),
                    false => format!("Use {name} {given}"),
                };
                let question = match tool.confirms {
                    true => {
                        let question = inner.question(&version, &tool.name, input, &place);
                        inner.runtime.block_on(question)
                    }
                    false => Ok(None),
                };
                let mut reasons = Vec::new();
                if needs_trust(&tool, workplace) {
                    reasons.push(UNTRUSTED.to_owned());
                }
                match question {
                    Ok(Some(question)) => reasons.push(asked_by(&version, &question)),
                    Ok(None) => {}
                    // Better ask than run something that nobody knows about.
                    Err(Trouble::Threw(thrown)) => reasons.push(format!(
                        "{name} couldn't say what this would do: {}",
                        quoted(&thrown.message)
                    )),
                    Err(trouble) => return Err(trouble),
                }
                match reasons.is_empty() {
                    true => allowed(&title, tool.read_only),
                    false => asks(&title, reasons.join("\n")),
                }
            }
            Wanted::Own(own, input) => {
                let extension = text(&input, "extension");
                match own {
                    Own::Guide => match text(&input, "example") {
                        example if !example.is_empty() && kinds(&input).is_empty() => {
                            allowed(&format!("Read the example {example}"), true)
                        }
                        _ => allowed("Read how to write extensions", true),
                    },
                    Own::Source => allowed(&format!("Get the source of {extension}"), true),
                    Own::Status => allowed(&format!("Look at the state of {extension}"), true),
                    Own::Show => {
                        let named = |kind: &str| match text(&input, kind) {
                            "" => None,
                            name => Some(format!("the {kind} {name}")),
                        };
                        let named: Vec<_> =
                            ["panel", "theme"].into_iter().flat_map(named).collect();
                        let what = match named.is_empty() {
                            true => "something".to_owned(),
                            false => named.join(" and "),
                        };
                        allowed(&format!("Show {what} of {extension}"), true)
                    }
                    Own::GoBack => {
                        inner.current(extension)?;
                        let to = match version(&input) {
                            Some(version) => format!("version {version}"),
                            None => "the last version".into(),
                        };
                        let title = format!("Go back to {to} of the extension {extension}");
                        asks(&title, "This changes what extensions do for you.".into())
                    }
                    Own::TurnOff => {
                        inner.current(extension)?;
                        let title = format!("Switch off the extension {extension}");
                        asks(&title, "This changes what extensions do for you.".into())
                    }
                    Own::Publish => {
                        let prepare = self.prepare(&input, &workplace.folder);
                        let prepared = match inner.runtime.block_on(prepare) {
                            Ok(prepared) if !is_check(&input) => prepared,
                            // Nothing changes, and `run` says what's wrong.
                            _ => {
                                let title = match is_check(&input) {
                                    true => "Check an extension",
                                    false => "Publish an extension",
                                };
                                return Ok(allowed(title, true));
                            }
                        };
                        let name = &prepared.manifest.name;
                        let title = match inner.newest(name) {
                            Some(_) => format!("Publish a new version of the extension {name}"),
                            None => format!("Add the extension {name}"),
                        };
                        let title = match text(&input, "change") {
                            "" => title,
                            change => format!("{title}: {change}"),
                        };
                        let reasons = self.reasons(&prepared, workplace.trusted);
                        match inner.runtime.block_on(reasons) {
                            None => allowed(&title, false),
                            Some((reasons, question)) => CallCheck {
                                details: json!({ "question": question }),
                                ..asks(&title, reasons)
                            },
                        }
                    }
                }
            }
        })
    }
}

/// Whether the user has to agree, because they don't trust the folder. If commands may use the internet there, they could
/// send away what a tool has only read.
fn needs_trust(tool: &ExtensionTool, place: &Workplace) -> bool {
    !place.trusted && (!tool.read_only || place.internet)
}

/// What a tool wants the user to know before it runs. They have to see that this isn't from Sepulkit.
/// Another version can mean something else with the same question.
fn asked_by(version: &Version, question: &str) -> String {
    let Version { name, number, .. } = version;
    format!(
        "The extension {name} (version {number}) asks: {}",
        quoted(question)
    )
}

/// Reads what a tool has for the user. The error is for the author.
fn read_view(json: &str) -> Result<Value, String> {
    if json.len() > LARGEST_VIEW {
        return Err(format!(
            "It has {:.1} MB, and {} MB are the most. Show a smaller picture, or a part of the data.",
            json.len() as f64 / 1e6,
            LARGEST_VIEW / 1_000_000
        ));
    }
    parts::Part::read(json)?;
    serde_json::from_str(json).map_err(|error| format!("This can't be drawn: {error}."))
}

/// What the user sees of a call: the name of the tool, and what it gets. A tool of an MCP server looks like one
/// of its extension, although the agent has used `call` for it.
fn shown(version: &Version, tool: &str, input: &Value) -> (String, Value) {
    let called = || {
        let (tool, given) = called_tool(input)?;
        let is_fine = |char: char| char.is_ascii_alphanumeric() || "_-./".contains(char);
        // A server could have one whose name is a sentence for the user.
        let is_name = tool.len() <= 100 && !tool.is_empty() && tool.chars().all(is_fine);
        is_name.then_some((tool, given))
    };
    let called = (version.manifest.mcp && tool == "call").then(called);
    let (tool, given) = called
        .flatten()
        .unwrap_or_else(|| (tool.into(), input.clone()));
    (format!("{}.{tool}", version.name), given)
}

fn title(text: &str) -> String {
    let mut line = in_one_line(text);
    if let Some((end, _)) = line.char_indices().nth(LONGEST_TITLE) {
        line.truncate(end);
        line.push_str("...");
    }
    line
}

impl Ext {
    // --- Tools of extensions

    /// Calls the tool of exactly this version. `None` if another one counts by now. Then nothing has
    /// happened.
    async fn call(
        &self,
        version: &Version,
        tool: &ExtensionTool,
        input: Value,
        context: &ToolContext,
    ) -> Option<ToolOutcome> {
        let inner = self.inner();
        let place = place(&context.place);
        let (name, tool_name) = (&*version.name, tool.name.as_str());
        let approved = context.approved.as_deref();
        // It may be another version than the one that was checked.
        if needs_trust(tool, &context.place) && approved.is_none() {
            return Some(failed(CHANGED));
        }
        let mut is_confirmed = false;
        if tool.confirms {
            let question = inner.question(version, tool_name, input.clone(), &place);
            match question.await {
                Ok(Some(question))
                    if approved.is_some_and(|it| it.contains(&asked_by(version, &question))) =>
                {
                    is_confirmed = true;
                }
                Ok(None) => {}
                // The tool is another one by now, or something else has changed.
                Ok(Some(_)) => return Some(failed(CHANGED)),
                Err(Trouble::Threw(_)) if approved.is_some() => {}
                Err(Trouble::Replaced(_)) => return None,
                Err(trouble) => return Some(failed(trouble.to_string())),
            }
        }
        let live_output = context.live_output.clone();
        let manner = Manner {
            is_approved: approved.is_some(),
            is_confirmed,
            confirmed: None,
            version: Some(version.number),
            by: None,
            cancel: context.cancel.clone(),
            progress: Some(Arc::new(move |text: &str| {
                live_output(&format!("{text}\n"))
            })),
        };
        let called = inner.call(name, tool_name, input, &place, &manner).await;
        let number = inner.current(name).map_or(version.number, |it| it.number);
        let details = |view: Value| json!({ "extension": name, "version": number, "tool": tool_name, "view": view });
        Some(match called {
            Ok(outcome) => {
                let Outcome { text, view, images } = read(outcome.get());
                let view = match view {
                    Some(view) => inner.block(move || read_view(view.get())).await,
                    None => Ok(Value::Null),
                };
                let mut text = shorten(text, context);
                // It has done its work, so it hasn't failed.
                let view = view.unwrap_or_else(|problem| {
                    let _ = write!(text, "\n\nThe user can't see the `view` of this. {problem}");
                    Value::Null
                });
                let images = self.images(images, context).await;
                let (images, problems): (Vec<_>, Vec<_>) =
                    images.into_iter().partition(Result::is_ok);
                for problem in problems.into_iter().filter_map(Result::err) {
                    let _ = write!(text, "\n\n{problem}");
                }
                let text = Some(text).filter(|text| !text.is_empty() || images.is_empty());
                let parts = text.map(Part::Text).into_iter();
                ToolOutcome {
                    parts: parts.chain(images.into_iter().flatten()).collect(),
                    details: details(view),
                    ..ToolOutcome::default()
                }
            }
            Err(Trouble::Replaced(_)) => return None,
            Err(trouble) => ToolOutcome {
                details: details(Value::Null),
                ..failed(shorten(trouble.to_string(), context))
            },
        })
    }

    /// What a tool has for the agent to look at. An error says why it can't see one.
    async fn images(
        &self,
        images: Vec<String>,
        context: &ToolContext,
    ) -> Vec<Result<Part, String>> {
        if images.is_empty() {
            return Vec::new();
        }
        let (blobs, left) = (
            context.blobs.clone(),
            images.len().saturating_sub(MOST_IMAGES),
        );
        let make = move |image: String| {
            let bytes = from_base64(&image).ok_or("it isn't Base64")?;
            let picture = for_models(bytes)?;
            let blob = blobs.write(&picture.bytes);
            Ok::<_, String>(Part::Image {
                blob: blob.map_err(|error| format!("it can't be saved: {error}"))?,
                media_type: picture.media_type.into(),
            })
        };
        let make = move || {
            let images = images.into_iter().take(MOST_IMAGES).enumerate();
            let made = images.map(|(at, image)| {
                let number = at + 1;
                make(image)
                    .map_err(|problem| format!("Image {number} of this is missing: {problem}."))
            });
            made.collect::<Vec<_>>()
        };
        let mut made = self.inner().block(make).await;
        if left > 0 {
            made.push(Err(format!(
                "{left} more images are missing here, because {MOST_IMAGES} are the most for one call."
            )));
        }
        made
    }

    // --- Sepulkit's own entries

    async fn run_own(&self, own: Own, input: &Value, context: &ToolContext) -> ToolOutcome {
        let extension = text(input, "extension");
        let result = match own {
            Own::Publish => return self.publish(input, context).await,
            Own::Show => return self.show(extension, input, context).await,
            Own::Guide => {
                let (kinds, example) = (kinds(input), text(input, "example"));
                let example_alone = guide::example(example).filter(|_| kinds.is_empty());
                Ok(example_alone.unwrap_or_else(|| guide::text(&context.scratch, &kinds, example)))
            }
            Own::Source => self.source(extension, version(input), context).await,
            Own::Status => self.status(extension).await,
            Own::GoBack => self
                .extensions
                .go_to(extension, version(input), None)
                .await
                .map(|version| format!("Version {version} of {extension} counts from now on.")),
            Own::TurnOff => self
                .extensions
                .turn_off(extension)
                .await
                .map(|()| format!("{extension} is off.")),
        };
        result.map_or_else(failed, done)
    }

    async fn prepare(&self, input: &Value, folder: &Path) -> Result<Arc<Prepared>, Unfit> {
        let file = text(input, "path");
        let path = folder.join(file);
        let read = {
            let (path, folder) = (path.clone(), folder.to_owned());
            let read = move || read_source(&path, &folder);
            self.inner().block(read).await
        };
        let source = read.map_err(|problem| Unfit {
            problems: vec![format!("{file}: {problem}")],
            is_wrong: false,
            is_only_in_tests: false,
            looks: Vec::new(),
        })?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        self.inner().prepare(&source, &name).await
    }

    /// Adds pictures of these panels to what the agent gets.
    async fn with_pictures(
        &self,
        outcome: ToolOutcome,
        looks: &[Look],
        context: &ToolContext,
    ) -> ToolOutcome {
        if looks.is_empty() {
            return outcome;
        }
        let inner = self.inner();
        let trees = looks.iter().map(|look| &*look.tree);
        let drawing = pictures::draw(inner.programs.app.as_deref(), &inner.folder, trees);
        // Whoever stops an agent doesn't wait for this.
        let Some(drawn) = context.cancel.run_until_cancelled(drawing).await else {
            return outcome;
        };
        let blobs = context.blobs.clone();
        let written = match drawn {
            Ok(pictures) => {
                let abouts: Vec<String> = looks.iter().map(|look| look.about.clone()).collect();
                let write = move || {
                    let drawn = abouts.into_iter().zip(pictures);
                    // One that couldn't be drawn is empty.
                    let drawn = drawn.filter(|(_, picture)| !picture.is_empty());
                    let written = drawn.map(|(about, picture)| Ok((about, blobs.write(&picture)?)));
                    written.collect::<io::Result<Vec<_>>>()
                };
                let written = inner.block(write).await;
                written.map_err(|error| format!("There are no pictures: {error}"))
            }
            Err(problem) => Err(problem),
        };
        let (words, pictures) = match written {
            Ok(pictures) if pictures.is_empty() => return outcome,
            Ok(pictures) => {
                let abouts = pictures.iter().map(|(about, _)| format!("- {about}"));
                let abouts: Vec<String> = abouts.collect();
                let words = format!(
                    "Pictures, about as the user would see them, in this order:\n{}",
                    abouts.join("\n")
                );
                (words, pictures)
            }
            Err(problem) => (problem, Vec::new()),
        };
        let mut parts = outcome.parts;
        // Not as a text of its own, because some put nothing between two of them.
        if let Some(Part::Text(text)) = parts.last_mut() {
            let _ = write!(text, "\n\n{words}");
        }
        parts.extend(pictures.into_iter().map(|(_, blob)| Part::Image {
            blob,
            media_type: "image/png".into(),
        }));
        ToolOutcome { parts, ..outcome }
    }

    /// Why the user has to be asked before this version goes live, and what it wants if it's about
    /// privileges, too.
    async fn reasons(
        &self,
        prepared: &Prepared,
        is_trusted: bool,
    ) -> Option<(String, Option<Question>)> {
        let inner = self.inner();
        let name = &prepared.manifest.name;
        let mut reasons = Vec::new();
        if !is_trusted {
            reasons.push(UNTRUSTED.to_owned());
        }
        if let Some((_, Some(off))) = inner.newest(name)
            && off.is_empty()
        {
            reasons.push(format!(
                "You've switched off the extension {name}. This version switches it on again."
            ));
        }
        if inner.was_removed(name).await {
            reasons.push(format!(
                "You've removed the extension {name}. This brings it back."
            ));
        }
        let has_guard = |manifest: &Manifest| manifest.hooks.contains(&HookName::BeforeCall);
        if let Ok(current) = inner.current(name)
            && has_guard(&current.manifest)
            && !has_guard(&prepared.manifest)
        {
            reasons.push(format!(
                "The extension {name} could refuse what agents want to do. This version can't."
            ));
        }
        let question = inner.ask(prepared).await;
        match &question {
            Some(question) => reasons.push(question.text()),
            None if reasons.is_empty() => return None,
            None => reasons.push(format!(
                "If you allow it, that only counts for this code ({}).",
                prepared.fingerprint
            )),
        }
        Some((reasons.join("\n"), question))
    }

    async fn publish(&self, input: &Value, context: &ToolContext) -> ToolOutcome {
        let prepared = match self.prepare(input, &context.place.folder).await {
            Ok(prepared) => prepared,
            Err(unfit) => {
                let what = match (unfit.is_wrong, is_check(input)) {
                    (false, _) => "",
                    (true, true) => "Repair this:\n\n",
                    (true, false) => {
                        "The extension wasn't published. Repair this and publish it again:\n\n"
                    }
                };
                let problems = shorten(unfit.problems.join("\n\n"), context);
                let outcome = failed(format!("{what}{problems}"));
                return self.with_pictures(outcome, &unfit.looks, context).await;
            }
        };
        if is_check(input) {
            let nothing = BTreeMap::new();
            let text = self.describe(None, &prepared, None, &nothing).await;
            return self
                .with_pictures(done(text), &prepared.looks, context)
                .await;
        }
        let published = self.publish_prepared(&prepared, input, context).await;
        let (version, opens) = match published {
            Ok(published) => published,
            Err(problem) => return failed(problem),
        };
        // Only now it's clear what a panel really gets, and whether that works.
        let name = &prepared.manifest.name;
        let panels = prepared.manifest.panels.iter();
        let loading = panels.filter(|panel| panel.refresh.is_some());
        let loading = loading.take(MOST_LOOKS).map(async |panel| {
            let key = PanelKey {
                session: context.place.session,
                extension: name.clone(),
                panel: panel.name.clone(),
            };
            let seen = self.look(key, place(&context.place)).await;
            (panel.name.clone(), seen)
        });
        let loading = context.cancel.run_until_cancelled(join_all(loading));
        let seen = loading.await.unwrap_or_default();
        let seen: BTreeMap<_, _> = seen.into_iter().collect();
        let setback = self.inner().setback(name);
        if let Some(setback) = setback.filter(|it| it.version == version) {
            let now = match setback.now {
                Some(now) => format!("version {now} is back"),
                None => "the extension is off".into(),
            };
            let why = setback.why;
            let text = format!(
                "Version {version} of {name} was live, but it doesn't work, so {now}: {why}\n\n\
                 Repair that and publish it again."
            );
            let looks = &prepared.looks;
            return self.with_pictures(failed(text), looks, context).await;
        }
        let text = self.describe(Some(version), &prepared, opens, &seen).await;
        let is_seen = |panel: &String| seen.get(panel).is_some_and(|it| it.look.is_some());
        let others = prepared.looks.iter();
        let others = others.filter(|look| !look.start_of.as_ref().is_some_and(is_seen));
        let now = seen.values().filter_map(|it| it.look.as_ref());
        let looks: Vec<Look> = now.chain(others).take(MOST_LOOKS).cloned().collect();
        self.with_pictures(done(text), &looks, context).await
    }

    /// Returns the version, and the panel that a window opens by itself now.
    async fn publish_prepared(
        &self,
        prepared: &Arc<Prepared>,
        input: &Value,
        context: &ToolContext,
    ) -> Result<(u32, Option<String>), String> {
        let inner = self.inner();
        // The file can have changed since the user was asked.
        let reasons = self.reasons(prepared, context.place.trusted).await;
        if let Some((reasons, _)) = reasons
            && !context
                .approved
                .as_deref()
                .is_some_and(|it| it.contains(&reasons))
        {
            return Err(
                "The file has changed since it was checked, and now the user has to be \
                        asked again. So nothing was published. Publish it once more."
                    .into(),
            );
        }
        let name = prepared.manifest.name.clone();
        let known = inner
            .known(context.place.session)
            .await
            .sources
            .get(&name)
            .copied()
            // It may know one that the user has removed.
            .filter(|_| inner.newest(&name).is_some());
        let author = Author {
            session: Some(context.place.session.to_string()),
            title: inner.host.title(context.place.session),
        };
        let change = text(input, "change");
        // A window opens the first panel that's new.
        let opens = {
            let live = inner.live();
            let before = live.iter().find(|it| *it.name == *name);
            let is_new = |panel: &str| {
                let mut there = before.iter().flat_map(|it| &it.manifest.panels);
                there.all(|it| it.name != panel)
            };
            let mut panels = prepared.manifest.panels.iter().map(|it| &it.name);
            panels.find(|panel| is_new(panel)).cloned()
        };
        let published = inner.publish(prepared, &author, change, known).await?;
        let version = match published {
            Published::Version(version) => version,
            Published::Conflict { newest } => {
                return Err(self
                    .conflict(&name, known, newest, context.place.session)
                    .await);
            }
        };
        let learn = |known: &mut Known| {
            known.sources.insert(name.clone(), version);
            known.tools.insert(name.clone(), version);
        };
        inner.learn(context.place.session, learn).await;
        Ok((version, opens))
    }

    /// Somebody else has published something in the meantime. Nothing of theirs gets lost.
    async fn conflict(
        &self,
        name: &str,
        known: Option<u32>,
        newest: u32,
        session: SessionId,
    ) -> String {
        let inner = self.inner();
        let versions = self.extensions.versions(name).await.unwrap_or_default();
        let theirs = versions.iter().find(|version| version.number == newest);
        let theirs = theirs.map(|theirs| {
            let who = match (&theirs.author.title, &theirs.author.session) {
                (Some(title), _) => format!("the agent of the session \"{title}\""),
                (None, Some(_)) => "the agent of another session".to_owned(),
                (None, None) => "the user".to_owned(),
            };
            match theirs.change.is_empty() {
                true => who,
                false => format!("{who}: \"{}\"", theirs.change),
            }
        });
        let theirs = theirs.unwrap_or_else(|| "somebody else".into());
        let Some(known) = known else {
            return format!(
                "There's already an extension called {name}. Version {newest} is from {theirs}. If \
                 you want to change that one, get its source with sepulkit.source first. Otherwise, \
                 choose another name. Nothing was published."
            );
        };
        let old = inner.source(name, known).await.unwrap_or_default();
        let new = inner.source(name, newest).await.unwrap_or_default();
        let learn = |known: &mut Known| {
            known.sources.insert(name.to_owned(), newest);
        };
        inner.learn(session, learn).await;
        format!(
            "Nothing was published yet, because there's a version {newest} of {name} that you \
             haven't seen. It's from {theirs}. That's how it differs from version {known}:\n\n\
             {}\n\nPut that into your file, too, and publish it again.",
            diff(&old, &new)
        )
    }

    /// What an agent should know about a version that it has just published, or only checked. `opens`
    /// is the panel that the user sees now, and `seen` has those that load something.
    async fn describe(
        &self,
        version: Option<u32>,
        prepared: &Prepared,
        opens: Option<String>,
        seen: &BTreeMap<String, Seen>,
    ) -> String {
        let Prepared {
            manifest,
            panels,
            tests,
            warnings,
            without_key,
            ..
        } = prepared;
        let name = &manifest.name;
        let mut text = match version {
            Some(version) => format!("Version {version} of {name} is live."),
            None => format!("Nothing is wrong with {name}. It's not live, so nothing has changed."),
        };
        if *tests > 0 {
            let _ = write!(text, " All its tests have passed ({tests}).");
        }
        let versions = self.extensions.versions(name).await.unwrap_or_default();
        if let Some(changes) = versions.first().map(|it| &it.changes)
            && version.is_some_and(|version| version > 1)
            && !changes.is_empty()
        {
            let _ = write!(text, "\nWhat's different: {}.", changes.join("; "));
        }
        for warning in warnings {
            let _ = write!(text, "\nNote: {warning}");
        }
        if !manifest.tools.is_empty() {
            text.push_str("\n\nCall its tools through `ext`:");
            for tool in &manifest.tools {
                let _ = write!(text, "\n- {}", in_short(name, tool));
            }
        }
        let keys: BTreeMap<String, &str> = manifest
            .keys()
            .filter(|(what, _)| !without_key.contains(what))
            .collect();
        let with = |what: String| {
            let key = keys.get(&what);
            key.map_or(String::new(), |key| format!(", also with `{key}`"))
        };
        for command in &manifest.commands {
            let _ = write!(
                text,
                "\n\nThe user can run the command /{name}.{} ({}){}.",
                command.name,
                command.title,
                with(format!("the command `{}`", command.name))
            );
        }
        for panel in &manifest.panels {
            let name = &panel.name;
            let seen = seen.get(name);
            let now = seen.and_then(|it| PanelPart::read(&it.look.as_ref()?.tree).ok());
            let now = now.map(|part| parts::as_text(&part));
            let Some(content) = now.as_ref().or(panels.get(name)) else {
                continue;
            };
            let when = match (now.is_some(), panel.refresh.is_some()) {
                (true, _) => "now",
                (false, true) => "before it has loaded its data, which it does as soon as it opens",
                (false, false) => "at the beginning",
            };
            let what = format!("the panel `{name}`");
            if opens.as_ref() == Some(name) {
                let _ = write!(
                    text,
                    "\n\nThe panel {name} opens next to this session now, if the user has a window."
                );
                if let Some(key) = keys.get(&what) {
                    let _ = write!(text, " `{key}` shows and hides it.");
                }
            } else {
                let with = with(what);
                let _ = write!(text, "\n\nThe user can open the panel {name}{with}.");
            }
            if let Some(problem) = seen.and_then(|it| it.problem.as_ref()) {
                let _ = write!(text, " {problem}");
            }
            let _ = write!(
                text,
                " That's how it looks {when}, with IDs in parentheses:\n{content}"
            );
        }
        for theme in &manifest.themes {
            let _ = write!(
                text,
                "\n\nThe user can choose the theme {}. sepulkit.show switches to it.",
                theme.name
            );
        }
        if !manifest.commands.is_empty() || !panels.is_empty() || !manifest.themes.is_empty() {
            text.push_str(
                "\n\nIn Sepulkit's window, F1 lists all commands, panels and themes, and F9 shows or \
                 hides the panels.",
            );
        }
        text
    }

    async fn source(
        &self,
        name: &str,
        version: Option<u32>,
        context: &ToolContext,
    ) -> Result<String, String> {
        let inner = self.inner();
        let current = inner.current(name)?.number;
        let wanted = version.unwrap_or(current);
        let source = self.extensions.source(name, Some(wanted)).await?;
        let (newest, _) = inner.newest(name).unwrap_or((wanted, None));
        let file = {
            let (folder, source, name) = (
                guide::folder(&context.scratch),
                source.clone(),
                name.to_owned(),
            );
            inner
                .block(move || write_source(&folder, &name, wanted, &source))
                .await?
        };
        // Whoever has read an older one hasn't seen what came after it.
        if wanted == newest {
            let learn = |known: &mut Known| {
                known.sources.insert(name.to_owned(), newest);
            };
            inner.learn(context.place.session, learn).await;
        }
        let versions = self.extensions.versions(name).await?;
        let mut text = format!("Version {wanted} of {name} is in {}\n", file.display());
        for version in versions.iter().take(5) {
            let change = match version.change.is_empty() {
                true => version.changes.join("; "),
                false => version.change.clone(),
            };
            let counts = if version.number == current {
                ", counts now"
            } else {
                ""
            };
            let broken = if version.broken.is_some() {
                ", doesn't work"
            } else {
                ""
            };
            let _ = writeln!(
                text,
                "- version {}{counts}{broken}: {change}",
                version.number
            );
        }
        if wanted != newest {
            let _ = writeln!(
                text,
                "Version {newest} is newer. Get that one, too, before you publish something."
            );
        }
        let _ = write!(text, "\n{source}");
        Ok(text)
    }

    async fn status(&self, name: &str) -> Result<String, String> {
        let inner = self.inner();
        let current = inner.current(name)?.number;
        let versions = self.extensions.versions(name).await?;
        let mut text = match inner.newest(name) {
            Some((_, None)) => format!("{name} is on, with version {current}.\n"),
            Some((_, Some(why))) if why.is_empty() => {
                format!("The user has switched {name} off.\n")
            }
            _ => format!("{name} is off, because no version of it works.\n"),
        };
        for version in versions.iter().take(10) {
            let _ = write!(text, "- version {}", version.number);
            if !version.change.is_empty() {
                let _ = write!(text, ": {}", version.change);
            }
            if let Some(why) = &version.broken {
                let _ = write!(text, " (didn't work: {why})");
            }
            text.push('\n');
        }
        let log = self.extensions.log(name);
        match log.is_empty() {
            true => text.push_str("Its log is empty."),
            false => {
                let last = log.len().saturating_sub(40);
                let _ = write!(text, "The end of its log:\n{}", log[last..].join("\n"));
            }
        }
        Ok(text)
    }

    async fn show(&self, name: &str, input: &Value, context: &ToolContext) -> ToolOutcome {
        let session = context.place.session;
        if let Err(problem) = self.suggest(name, input, session) {
            return failed(problem);
        }
        let mut shown = String::from("The user sees it now, if they have a window open.");
        let panel = text(input, "panel");
        if panel.is_empty() {
            return done(shown);
        }
        let key = PanelKey {
            session,
            extension: name.to_owned(),
            panel: panel.to_owned(),
        };
        let look = self.look(key, place(&context.place));
        let seen = context.cancel.run_until_cancelled(look).await;
        let Seen { look, problem } = seen.unwrap_or_default();
        if let Some(problem) = problem {
            let _ = write!(shown, " {problem}");
        }
        self.with_pictures(done(shown), look.as_slice(), context)
            .await
    }

    /// What's in a panel at the moment, after it has loaded its data.
    async fn look(&self, key: PanelKey, place: Place) -> Seen {
        /// No other client has these numbers.
        static NOBODY: AtomicU64 = AtomicU64::new(u64::MAX);
        const TRIES: usize = 250;
        /// Closes the panel again, also if nobody waits for this any more.
        struct Open<'a>(&'a Extensions, &'a PanelKey, u64);
        impl Drop for Open<'_> {
            fn drop(&mut self) {
                self.0.hide(self.1, self.2);
            }
        }
        let client = NOBODY.fetch_sub(1, Ordering::Relaxed);
        let _open = Open(&self.extensions, &key, client);
        let show = || {
            let (key, place) = (key.clone(), place.clone());
            self.extensions.show(key, place, client, Clone::clone)
        };
        for _ in 0..TRIES {
            match show() {
                Ok(state) if state.tree.is_none() && state.problem.is_none() => {}
                _ => break,
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // That has begun when it was opened, and this only waits for it. Without a `refresh`, it's
        // done at once.
        let loaded = self.extensions.event(&key, Event::Refresh, None);
        let problem = match tokio::time::timeout(LOADING, loaded).await {
            Ok(Ok(())) => None,
            Ok(Err(trouble)) => Some(format!("Its `refresh` has failed: {trouble}")),
            Err(_) => Some(format!("It's still loading after {} s.", LOADING.as_secs())),
        };
        let tree = show().ok().and_then(|state| state.tree);
        let look = tree.map(|tree| Look {
            about: format!("The panel `{}` as it is now", key.panel),
            tree: tree.get().to_owned(),
            start_of: None,
        });
        Seen { look, problem }
    }

    fn suggest(&self, name: &str, input: &Value, session: SessionId) -> Result<(), String> {
        let version = self.inner().current(name)?;
        let manifest = &version.manifest;
        let (panel, theme) = (text(input, "panel"), text(input, "theme"));
        let has_panel = manifest.panels.iter().any(|it| it.name == panel);
        let has_theme = manifest.themes.iter().any(|it| it.name == theme);
        let is_known = (panel.is_empty() || has_panel) && (theme.is_empty() || has_theme);
        if !is_known || !(has_panel || has_theme) {
            let names = |names: Vec<&String>| match names.is_empty() {
                true => "none".to_owned(),
                false => names.into_iter().cloned().collect::<Vec<_>>().join(", "),
            };
            return Err(format!(
                "Name a `panel` or a `theme` of {name}, or both. Its panels: {}. Its themes: {}.",
                names(manifest.panels.iter().map(|it| &it.name).collect()),
                names(manifest.themes.iter().map(|it| &it.name).collect()),
            ));
        }
        let host = &self.inner().host;
        let extension = || name.to_owned();
        if has_panel {
            let (extension, panel) = (extension(), panel.to_owned());
            host.suggest(session, Suggestion::Panel { extension, panel });
        }
        if has_theme {
            let (extension, theme) = (extension(), theme.to_owned());
            host.suggest(session, Suggestion::Theme { extension, theme });
        }
        Ok(())
    }
}

/// Reads a source, or the start of one that's too long anyway. This already happens to find out what the
/// user is asked. So they haven't agreed to anything yet, and Windows would sign in on another computer.
fn read_source(path: &Path, folder: &Path) -> Result<String, String> {
    if sepulkit_paths::away_from(folder, path).is_some() {
        return Err("it's on another computer. Make a copy of it in the project first.".into());
    }
    let read = || {
        // Opening a named pipe would wait for someone to write to it.
        if !fs::metadata(path)?.is_file() {
            return Err(io::Error::other("it isn't an ordinary file"));
        }
        let mut source = Vec::new();
        let file = fs::File::open(path)?;
        file.take(LARGEST_SOURCE as u64 + 1)
            .read_to_end(&mut source)?;
        Ok(source)
    };
    let source = read().map_err(|error| error.to_string())?;
    if source.len() > LARGEST_SOURCE {
        return Ok(String::from_utf8_lossy(&source).into_owned());
    }
    String::from_utf8(source).map_err(|_| "it isn't text".into())
}

/// Puts a source where the agent can change it. If there's another file with this name, somebody may
/// still be working on that.
fn write_source(folder: &Path, name: &str, version: u32, source: &str) -> Result<PathBuf, String> {
    let words = |error: std::io::Error| format!("The source couldn't be written: {error}");
    fs::create_dir_all(folder).map_err(words)?;
    let mut file = folder.join(format!("{name}.ts"));
    match fs::read_to_string(&file) {
        Ok(there) if there == source => return Ok(file),
        Ok(_) => file = folder.join(format!("{name}-{version}.ts")),
        Err(_) => {}
    }
    fs::write(&file, source).map_err(words)?;
    Ok(file)
}

fn diff(old: &str, new: &str) -> String {
    let mut config = TextDiff::configure();
    let diff = config.timeout(changes::PATIENCE).diff_lines(old, new);
    let mut text = diff.unified_diff().context_radius(3).to_string();
    if text.len() > LONGEST_DIFF {
        text.truncate(text.floor_char_boundary(LONGEST_DIFF));
        text.push_str("\n(There's more. sepulkit.source has the whole file.)");
    }
    text
}

/// Also if it's written as in a page of the web.
fn from_base64(text: &str) -> Option<Vec<u8>> {
    let start = text
        .strip_prefix("data:")
        .and_then(|it| it.split_once(";base64,"));
    let text = start.map_or(text, |(_, text)| text);
    let text: String = text.split_ascii_whitespace().collect();
    BASE64_STANDARD.decode(text).ok()
}

/// Leaves out the middle of something long, and keeps all of it in a file.
fn shorten(text: String, context: &ToolContext) -> String {
    if text.len() <= LONGEST_OUTPUT {
        return text;
    }
    let file = context.scratch.join(format!("{}.txt", context.execution));
    let kept = fs::create_dir_all(&context.scratch).and_then(|()| fs::write(&file, &text));
    let start = text.floor_char_boundary(LONGEST_OUTPUT / 2);
    let end = text.ceil_char_boundary(text.len() - LONGEST_OUTPUT / 2);
    let place = match kept {
        Ok(()) => format!(" All of it is in {}", file.display()),
        Err(_) => String::new(),
    };
    format!(
        "{}\n\n({} bytes are left out here.{place})\n\n{}",
        &text[..start],
        end - start,
        &text[end..]
    )
}

/// For a call of `ext` that couldn't be checked, for example because the extension that it wants to
/// publish has mistakes.
pub fn plain_title(arguments: &str) -> Option<String> {
    let (tool, _) = called_tool(&serde_json::from_str(arguments).ok()?)?;
    Some(match &*tool {
        "sepulkit.publish" => "Publish an extension".into(),
        tool => title(&format!("Use {tool}")),
    })
}

/// The tool that a call of `ext` is really about, such as `todo.add`, and its arguments.
pub fn called_tool(arguments: &Value) -> Option<(String, Value)> {
    let Arguments { tool, arguments } = Arguments::deserialize(arguments).ok()?;
    let input = match arguments {
        Some(Value::String(text)) => serde_json::from_str(&text).ok()?,
        Some(value) => value,
        None => json!({}),
    };
    Some((tool?, input))
}
