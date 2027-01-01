//! The calls of a session, and what they have returned to its agent.

use std::collections::HashSet;

use ahp_types::{
    commands::ResourceReadResult,
    common::ROOT_RESOURCE_URI,
    errors::{ahp_error_codes::SESSION_NOT_FOUND, json_rpc_error_codes::METHOD_NOT_FOUND},
    state::{ResponsePart, ToolCallState, ToolInput, ToolResultContent},
};
use sepulkit_link::extension::{FIND_CALLS, FindCalls, FoundCall, FoundCalls};
use sepulkit_text::safe;
use serde_json::{Value, json};

use crate::{
    attach, images,
    link::{Link, Result, Talk, is_word},
    transcript::{self, call_id, title},
    work::{SHORT_ID, SHORTEST_PART, end_of_id},
};

/// So many calls come at once.
const PAGE: u32 = 200;

/// If an ID fits several calls, so many of them are shown.
const MOST_FITTING: u32 = 10;

/// In characters. A command can be a single line that's very long.
const LONGEST_TITLE: usize = 200;

/// How the host names a recording in an output. The start of its ID follows.
const RECORDING: &str = "[recording ";

/// A call and what it has returned to its agent.
#[derive(Debug, PartialEq, Eq)]
pub struct Output {
    /// The title of the call, whatever else it was, and then everything that it has returned. Images and
    /// recordings are only named.
    pub text: String,
    /// Only what was called: a command as it was, or the arguments as JSON. `None` if the host can't say that,
    /// mostly because it's an older version.
    pub call: Option<String>,
    /// The first image, by the start of its ID.
    pub image: Option<String>,
    /// The same for a recording.
    pub recording: Option<String>,
}

impl Output {
    fn new(title: &str, input: Option<&str>) -> Self {
        let rest = input.map(|input| transcript::describe_rest(title, input));
        let rest = rest.filter(|lines| !lines.is_empty());
        let rest = rest.map(|lines| lines.join("\n") + "\n\n");
        Self {
            text: format!("{title}\n\n{}", rest.unwrap_or_default()),
            call: input.map(as_it_was),
            image: None,
            recording: None,
        }
    }

    fn add(&mut self, text: &str) {
        for line in text.split_inclusive('\n') {
            if let Some(image) = images::in_line(line) {
                self.add_image(image);
                continue;
            }
            self.text.push_str(line);
            let recording = line.trim_end().strip_prefix(RECORDING);
            let id = recording.and_then(|rest| rest.strip_suffix(']'));
            if let Some(id) = id.filter(|id| id.chars().all(|it| it.is_ascii_hexdigit())) {
                self.recording.get_or_insert_with(|| id.to_owned());
            }
        }
        if !self.text.ends_with('\n') {
            self.text.push('\n');
        }
    }

    fn add_image(&mut self, id: &str) {
        self.text.push_str(&format!("[image {id}]\n"));
        self.image.get_or_insert_with(|| id.to_owned());
    }
}

/// A command can go into a file like this, and run again.
fn as_it_was(input: &str) -> String {
    let arguments: Value = serde_json::from_str(input).unwrap_or_default();
    match (arguments["command"].as_str(), &arguments) {
        (Some(command), _) => command.to_owned(),
        // Nobody could read it.
        (None, Value::Null) => input.to_owned(),
        (None, arguments) => format!("{arguments:#}"),
    }
}

/// Whether this could be how the ID of a call ends. That's all an agent sees of it where an old
/// output was cleared from its conversation.
pub fn is_end_of_id(text: &str) -> bool {
    let is_fine = |c: char| c.is_ascii_hexdigit() || c == '-';
    text.len() >= SHORTEST_PART && text.chars().all(is_fine)
}

/// The calls that have ended and whose ID ends like this, the latest first. `None` if the host can't
/// say that, because it's an older version or doesn't have the session.
async fn fitting(link: &mut Link, talk: &Talk, end: &str) -> Result<Option<Vec<FoundCall>>> {
    let params = FindCalls {
        channel: talk.chat.clone(),
        id_ends_with: Some(end.to_owned()),
        before: None,
        most: MOST_FITTING,
    };
    match link.try_to::<FoundCalls>(FIND_CALLS, params).await? {
        Ok(found) => Ok(Some(found.calls)),
        Err(failure) if matches!(failure.code(), Some(METHOD_NOT_FOUND | SESSION_NOT_FOUND)) => {
            Ok(None)
        }
        Err(failure) => Err(failure.to_string()),
    }
}

/// If several fit, only whoever wants to see one can know which.
fn the_only(calls: Vec<FoundCall>, end: &str) -> Result<Option<FoundCall>> {
    if calls.len() < 2 {
        return Ok(calls.into_iter().next());
    }
    let latest = match calls.len() < MOST_FITTING as usize {
        true => ":",
        false => ". These are the latest:",
    };
    let lines = describe(&calls);
    Err(format!(
        "\"{end}\" fits several calls{latest}\n{}",
        lines.trim_end()
    ))
}

/// What a call has returned that has ended. `None` if there's none whose ID ends like this.
pub async fn find_output(link: &mut Link, talk: &Talk, end: &str) -> Result<Option<Output>> {
    let calls = fitting(link, talk, end).await?.unwrap_or_default();
    match the_only(calls, end)? {
        Some(call) => read(link, &call).await.map(Some),
        None => Ok(None),
    }
}

async fn read(link: &mut Link, call: &FoundCall) -> Result<Output> {
    let input = match &call.input {
        // What it has returned is still worth something without this.
        Some(uri) => content(link, uri).await.ok(),
        None => None,
    };
    let mut output = Output::new(&call.title, input.as_deref());
    output.add(&content(link, &call.output).await?);
    Ok(output)
}

async fn content(link: &mut Link, uri: &str) -> Result<String> {
    let params = json!({ "channel": ROOT_RESOURCE_URI, "uri": uri });
    let read = link.request::<ResourceReadResult>("resourceRead", params);
    read.await.map(|read| read.data)
}

/// The same for a call of an open session, also if it's still running. Without a name, it's the
/// last one.
pub async fn output(link: &mut Link, talk: &Talk, name: Option<&str>) -> Result<Output> {
    let ended = match name {
        Some(name) => fitting(link, talk, name).await?,
        None => None,
    };
    let knows_ended = ended.is_some();
    let end = name.unwrap_or_default();
    if let Some(call) = the_only(ended.unwrap_or_default(), end)? {
        return read(link, &call).await;
    }
    let call = loop {
        let chat = link.chat(talk)?;
        let active = chat.active_turn.iter().map(|turn| &turn.response_parts);
        let ended = chat.turns.iter().rev().map(|turn| &turn.response_parts);
        let parts = active.chain(ended).flat_map(|parts| parts.iter().rev());
        let mut calls = parts.filter_map(|part| match part {
            ResponsePart::ToolCall(part) => Some(&part.tool_call),
            _ => None,
        });
        let has_output = |call: &&ToolCallState| {
            matches!(
                call,
                ToolCallState::Completed(_) | ToolCallState::Running(_)
            )
        };
        if let Some(call) = calls.find(|it| call_id(it).ends_with(end) && has_output(it)) {
            break call.clone();
        }
        if knows_ended || !link.load_more(talk).await? {
            return Err(match name {
                Some(name) => format!(
                    "This session has no call \"{name}\". `{} output {} --list` shows all that \
                     have ended.",
                    link.program(),
                    in_command(talk)
                ),
                None => "No call of this session has returned anything yet.".into(),
            });
        }
    };
    let (parts, input) = match &call {
        ToolCallState::Completed(call) => (call.content.as_deref(), &call.tool_input),
        ToolCallState::Running(call) => (call.content.as_deref(), &call.tool_input),
        _ => (None, &None),
    };
    let input = match input {
        Some(ToolInput::Inline(input)) => Some(input.clone()),
        Some(ToolInput::ContentRef(input)) => content(link, &input.uri).await.ok(),
        _ => None,
    };
    let mut output = Output::new(title(&call), input.as_deref());
    for part in parts.unwrap_or_default() {
        match part {
            ToolResultContent::Text(part) => output.add(&part.text),
            ToolResultContent::Resource(part) => {
                let kind = part.content_type.as_deref().unwrap_or_default();
                if kind.starts_with("image/") {
                    output.add_image(images::short_id(&part.uri).unwrap_or("that's gone"));
                    continue;
                }
                if kind.starts_with("audio/") {
                    let id = attach::short_id(&part.uri).unwrap_or("that's gone");
                    output.add(&format!("{RECORDING}{id}]"));
                    continue;
                }
                // All of it was too large, so this has the names of the images, too.
                output.add(&content(link, &part.uri).await?);
                break;
            }
            _ => {}
        }
    }
    Ok(output)
}

/// How a hint names this session.
pub fn in_command(talk: &Talk) -> &str {
    match is_word(talk.id()) {
        true => talk.id(),
        false => "SESSION",
    }
}

/// The latest calls that have ended, or the latest ones before this one. In the end, there are none.
pub async fn page(
    link: &mut Link,
    talk: &Talk,
    before: Option<&FoundCall>,
) -> Result<Vec<FoundCall>> {
    let params = FindCalls {
        channel: talk.chat.clone(),
        id_ends_with: None,
        before: before.map(|call| call.id.clone()),
        most: PAGE,
    };
    let found = link.request::<FoundCalls>(FIND_CALLS, params).await?;
    Ok(found.calls)
}

/// A line for each: the end of its ID, when it ended, and what it was. Everything is in the line, so
/// that `rg` finds it.
pub fn describe(calls: &[FoundCall]) -> String {
    let longest = calls.iter().map(|call| call.id.len()).max().unwrap_or(0);
    let length = (SHORT_ID..longest).find(|length| {
        let mut seen = HashSet::new();
        let mut ends = calls.iter().map(|call| end_of_id(&call.id, *length));
        ends.all(|end| seen.insert(end))
    });
    let lines = calls.iter().map(|call| {
        let id = end_of_id(&call.id, length.unwrap_or(longest));
        let words: Vec<&str> = call.title.split_whitespace().collect();
        let title = words.join(" ");
        let title = safe::short(&title, LONGEST_TITLE);
        format!("{id}  {}  {title}\n", moment(&call.ended_at))
    });
    lines.collect()
}

/// As the clock on the wall shows it, but always with the day.
pub fn moment(time: &str) -> String {
    let Ok(at) = time.parse::<jiff::Timestamp>() else {
        return time.to_owned();
    };
    let at = at.to_zoned(jiff::tz::TimeZone::system());
    at.strftime("%Y-%m-%d %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use sepulkit_link::extension::BLOB;

    use super::*;

    fn call(id: &str, title: &str) -> FoundCall {
        FoundCall {
            id: id.into(),
            title: title.into(),
            ended_at: "2026-12-30T12:00:00.000Z".into(),
            output: String::new(),
            input: None,
        }
    }

    fn ends(calls: &[FoundCall]) -> Vec<String> {
        let lines = describe(calls);
        let ends = lines.lines().map(|line| line.split("  ").next().unwrap());
        ends.map(str::to_owned).collect()
    }

    #[test]
    fn a_list_tells_all_calls_apart() {
        let first = "0198c2de-0000-7000-8000-00012b68b7aa";
        let other = "0198c2de-0000-7000-8000-00992b68b7aa";
        assert_eq!(ends(&[call(first, "a")]), ["2b68b7aa"]);
        assert_eq!(
            ends(&[call(first, "a"), call(other, "b")]),
            ["12b68b7aa", "92b68b7aa"]
        );
        // Nobody knows what another device says.
        assert_eq!(ends(&[call("é", "a"), call("é", "b")]), ["é", "é"]);
        assert_eq!(ends(&[call("", "a")]), [""]);
    }

    #[test]
    fn each_call_is_one_line() {
        let long = format!("Run  a\r\n\tb {}", "é".repeat(300));
        let line = describe(&[call("0198c2de-0000-7000-8000-00012b68b7aa", &long)]);
        assert_eq!(line.matches('\n').count(), 1);
        let (_, title) = line.trim_end().rsplit_once("  ").unwrap();
        assert!(title.starts_with("Run a b é"), "{title}");
        assert_eq!(title.chars().count(), LONGEST_TITLE + 1);
        assert_eq!(moment("yesterday"), "yesterday");
    }

    #[test]
    fn what_the_title_leaves_out_is_shown() {
        let script = "cd sub\n  npm test > \"a b\"\n";
        for (title, input, rest, call) in [
            (
                "Run npm test",
                json!({ "command": "npm test" }),
                "",
                "npm test",
            ),
            (
                "Run cd sub ...",
                json!({ "command": script, "timeout": 60 }),
                "command:\n  cd sub\n    npm test > \"a b\"\ntimeout: 60\n\n",
                script,
            ),
            (
                "Edit src/a.rs",
                json!({ "path": "src/a.rs", "old_text": "a", "new_text": "" }),
                "old_text: a\nnew_text: \n\n",
                "{\n  \"path\": \"src/a.rs\",\n  \"old_text\": \"a\",\n  \"new_text\": \"\"\n}",
            ),
            // The model was cut off here.
            (
                "shell",
                json!("{\"command\": \"np"),
                "{\"command\": \"np\n\n",
                "{\"command\": \"np",
            ),
        ] {
            let input = input
                .as_str()
                .map_or_else(|| input.to_string(), str::to_owned);
            let output = Output::new(title, Some(&input));
            assert_eq!(output.text, format!("{title}\n\n{rest}"));
            assert_eq!(output.call.as_deref(), Some(call));
        }
    }

    #[test]
    fn images_are_named_where_they_were() {
        let (cat, dog) = ("0a".repeat(32), "1b".repeat(32));
        let mut output = Output::new("Look", None);
        output.add(&format!(
            "one\n[{BLOB}{cat}]\n[{BLOB}{dog}]\nsee [{BLOB}{cat}]\n[{BLOB}HASH]\n\
             [recording of a cat]\n[recording 6fa1b2c3d4e5]\n[recording 2c]"
        ));
        let expected = format!(
            "Look\n\none\n[image 0a0a0a0a]\n[image 1b1b1b1b]\nsee [{BLOB}{cat}]\n[{BLOB}HASH]\n\
             [recording of a cat]\n[recording 6fa1b2c3d4e5]\n[recording 2c]\n"
        );
        assert_eq!(output.text, expected);
        assert_eq!(output.image.as_deref(), Some("0a0a0a0a"));
        assert_eq!(output.recording.as_deref(), Some("6fa1b2c3d4e5"));
    }

    #[test]
    fn only_what_an_agent_sees_of_an_id_is_one() {
        for end in ["2b68b7", "2B68B7", "0198c2de-0000-7000-8000-00012b68b7aa"] {
            assert!(is_end_of_id(end), "{end}");
        }
        for name in ["add", "last", "Session 1", "", "2b68b7 "] {
            assert!(!is_end_of_id(name), "{name}");
        }
    }
}
