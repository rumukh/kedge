//! The events of Copilot that matter to an import, as far as they matter.
//!
//! They come from any version of Copilot, so nothing in here is certain. A field that's missing or
//! that isn't what it should be counts as empty, and nobody has to know all kinds of events. The
//! official types are in `session-events.ts` of the [SDK](https://github.com/github/copilot-sdk).

use std::{borrow::Cow, cell::Cell};

use memchr::{memchr, memmem};
use sepulkit_core::time::Timestamp;
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::{Value, value::RawValue};

thread_local! {
    /// How many values weren't what they should be.
    static SURPRISES: Cell<u64> = const { Cell::new(0) };
}

/// How many values weren't what they should be, so they count as empty. Only those that this
/// thread has read since the last call.
pub(crate) fn surprises() -> u64 {
    SURPRISES.take()
}

fn read_or_empty<'a, T: Deserialize<'a> + Default>(raw: &'a RawValue) -> T {
    match raw.get() {
        "null" => T::default(),
        json => serde_json::from_str(json).unwrap_or_else(|_| {
            SURPRISES.set(SURPRISES.get() + 1);
            T::default()
        }),
    }
}

/// Repairs texts with half a character.
///
/// JavaScript can cut a character in two when it shortens a text. It writes such a half as an
/// escape like `\ud83d`, but no text in Rust can have one. So each is replaced by the sign for
/// something unknown. Otherwise the whole text would be lost.
pub(crate) fn mend(line: &[u8]) -> Cow<'_, [u8]> {
    /// The length of `\ud83d`.
    const LENGTH: usize = 6;
    let code = |place: usize| {
        let digits = line.get(place..place + LENGTH)?.strip_prefix(br"\u")?;
        u16::from_str_radix(str::from_utf8(digits).ok()?, 16).ok()
    };

    let mut mended = Cow::Borrowed(line);
    // Whole characters have no escapes, so nearly all lines end here.
    if [br"\ud", br"\uD"]
        .iter()
        .all(|it| memmem::find(line, *it).is_none())
    {
        return mended;
    }
    let mut place = 0;
    while let Some(found) = memchr(b'\\', line.get(place..).unwrap_or_default()) {
        let start = place + found;
        let end = start + LENGTH;
        place = match (code(start), code(end)) {
            // Another escape, like `\n` or `\\`.
            (None, _) => start + 2,
            (Some(0xD800..=0xDBFF), Some(0xDC00..=0xDFFF)) => end + LENGTH,
            (Some(0xD800..=0xDFFF), _) => {
                mended.to_mut()[start..end].copy_from_slice(br"\ufffd");
                end
            }
            _ => end,
        };
    }
    mended
}

/// One line of a log.
pub(crate) struct Event<'a> {
    pub kind: Cow<'a, str>,
    pub id: Cow<'a, str>,
    pub at: Timestamp,
    /// The sub-agent that did it. `None` for the main one.
    pub agent: Option<Cow<'a, str>>,
    /// It only repeats an event of an older file.
    pub is_repeated: bool,
    pub data: &'a RawValue,
}

impl<'a> Event<'a> {
    pub fn read(line: &'a [u8]) -> serde_json::Result<Self> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Line<'a> {
            #[serde(borrow)]
            r#type: Cow<'a, str>,
            #[serde(borrow, default)]
            id: Cow<'a, str>,
            #[serde(borrow, default)]
            timestamp: Option<&'a RawValue>,
            /// If the event was only copied into this log later.
            #[serde(borrow, default)]
            occurred_at: Option<&'a RawValue>,
            #[serde(borrow, default)]
            agent_id: Option<Cow<'a, str>>,
            #[serde(default)]
            checkpoint: Option<bool>,
            #[serde(borrow, default)]
            data: Option<&'a RawValue>,
        }
        let line: Line = serde_json::from_slice(line)?;
        let time = |raw: Option<&RawValue>| parse_time(raw?.get().trim_matches('"'));
        Ok(Self {
            kind: line.r#type,
            id: line.id,
            at: time(line.occurred_at)
                .or_else(|| time(line.timestamp))
                .unwrap_or_default(),
            agent: line.agent_id.filter(|agent| !agent.is_empty()),
            is_repeated: line.checkpoint == Some(true),
            data: line.data.unwrap_or(RawValue::NULL),
        })
    }

    /// What it says. Whatever can't be understood is empty.
    pub fn data<T: Deserialize<'a> + Default>(&self) -> T {
        read_or_empty(self.data)
    }
}

/// Reads a time like `2026-12-26T23:15:31.829Z`.
pub(crate) fn parse_time(text: &str) -> Option<Timestamp> {
    let (date, time) = text.split_once(['T', ' '])?;
    let mut date = date.splitn(3, '-').map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (date.next()??, date.next()??, date.next()??);
    if !(1970..10_000).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let end = time.find(['Z', 'z', '+', '-']).unwrap_or(time.len());
    let (time, zone) = time.split_at(end);
    let mut time = time.splitn(3, ':');
    let hours = time.next()?.parse::<i64>().ok()?;
    let minutes = time.next()?.parse::<i64>().ok()?;
    let seconds = time.next().unwrap_or("0").parse::<f64>().ok()?;
    if !(0..=24).contains(&hours) || !(0..60).contains(&minutes) || !(0.0..61.0).contains(&seconds)
    {
        return None;
    }
    let zone = match zone.split_at_checked(1) {
        Some((sign @ ("+" | "-"), zone)) => {
            let (hours, minutes) = zone.split_once(':').unwrap_or((zone, "0"));
            // No zone is more than a day away.
            let zone = i64::from(hours.parse::<u8>().ok()?) * 60;
            let zone = zone + i64::from(minutes.parse::<u8>().ok()?);
            if sign == "+" { zone } else { -zone }
        }
        _ => 0,
    };

    // Counts the days as if each year began in March, so that leap days are always the last ones.
    let (year, month) = match month {
        1 | 2 => (year - 1, month + 9),
        _ => (year, month - 3),
    };
    let days =
        year * 365 + year / 4 - year / 100 + year / 400 + (month * 153 + 2) / 5 + day - 719_469;
    let minutes = (days * 24 + hours) * 60 + minutes - zone;
    let millis = minutes * 60_000 + (seconds * 1000.0).round() as i64;
    u64::try_from(millis).ok().map(Timestamp)
}

/// A field with something else in it than expected counts as empty.
fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(
    deserializer: D,
) -> Result<T, D::Error> {
    Ok(read_or_empty(<&RawValue>::deserialize(deserializer)?))
}

/// The same for lists. Only the elements that nobody can understand are missing then.
fn lenient_list<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    let list: Vec<&RawValue> = read_or_empty(<&RawValue>::deserialize(deserializer)?);
    let list = list.into_iter().map(read_or_empty::<Option<T>>);
    Ok(list.flatten().collect())
}

macro_rules! data {
    ($(#[$doc:meta])* $name:ident { $($(#[$field_doc:meta])* $field:ident: $type:ty,)* }) => {
        $(#[$doc])*
        #[derive(Clone, Debug, Default, Deserialize)]
        #[serde(rename_all = "camelCase", default)]
        pub(crate) struct $name {
            $($(#[$field_doc])* #[serde(deserialize_with = "lenient")] pub $field: $type,)*
        }
    };
}

data! {
    /// `session.start` and `session.resume`.
    Start {
        selected_model: Option<String>,
        reasoning_effort: Option<String>,
        /// `default` or `long_context`.
        context_tier: Option<String>,
        context: Context,
    }
}

data! {
    Context { cwd: Option<String>, }
}

data! {
    /// `session.model_change`
    ModelChange {
        new_model: Option<String>,
        reasoning_effort: Option<String>,
        /// See [`Start`].
        context_tier: Option<String>,
    }
}

/// `user.message`
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct UserMessage {
    /// As the user sees it, without what Copilot has added for the model.
    #[serde(deserialize_with = "lenient")]
    pub content: String,
    /// `None` if the user has written it, and otherwise something like `agent-…` or `autopilot`.
    #[serde(deserialize_with = "lenient")]
    pub source: Option<String>,
    /// `idle`, `queued` or `steering`.
    #[serde(deserialize_with = "lenient")]
    pub delivery: Option<String>,
    #[serde(deserialize_with = "lenient_list")]
    pub attachments: Vec<Attachment>,
    /// As the model got it.
    #[serde(deserialize_with = "lenient")]
    pub transformed_content: Option<String>,
}

impl UserMessage {
    /// What another session has sent looks like something from the user in older versions. Only the
    /// text for the model says where it came from.
    pub fn is_from_other_session(&self) -> bool {
        self.envelope().is_some()
    }

    /// The name of the other session.
    pub fn sender_name(&self) -> Option<String> {
        let mut lines = self.envelope()?.lines();
        let name = lines.find_map(|line| line.trim().strip_prefix("from_display_name:"))?;
        Some(name.trim().to_owned()).filter(|name| !name.is_empty())
    }

    fn envelope(&self) -> Option<&str> {
        let text = self.transformed_content.as_deref()?;
        let (_, text) = text.split_once("<cross_session_message>")?;
        Some(text.split_once("</cross_session_message>")?.0)
    }
}

data! {
    /// Many different things, so most fields are empty.
    Attachment {
        r#type: String,
        display_name: Option<String>,
        path: Option<String>,
        file_path: Option<String>,
        url: Option<String>,
        title: Option<String>,
        /// The selected text.
        text: Option<String>,
        mime_type: Option<String>,
        asset_id: Option<String>,
        byte_length: Option<u64>,
        /// In Base64.
        data: Option<String>,
    }
}

/// `assistant.message`
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct AssistantMessage {
    #[serde(deserialize_with = "lenient")]
    pub content: String,
    #[serde(deserialize_with = "lenient")]
    pub reasoning_text: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub model: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub api_call_id: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub output_tokens: Option<Count>,
    #[serde(deserialize_with = "lenient_list")]
    pub tool_requests: Vec<ToolRequest>,
}

data! {
    ToolRequest {
        tool_call_id: String,
        name: String,
        arguments: Arguments,
        tool_title: Option<String>,
        intention_summary: Option<String>,
    }
}

data! {
    /// `tool.execution_start`
    ToolStart {
        tool_call_id: String,
        tool_name: String,
        arguments: Arguments,
        tool_title: Option<String>,
        read_only: Option<bool>,
    }
}

/// JSON that stays as it is until somebody needs its values.
#[derive(Clone, Debug, Deserialize)]
#[serde(transparent)]
pub(crate) struct Json(Box<RawValue>);

/// In bytes. The values of a longer one could take more memory than there is: with nothing but
/// zeros, it's sixteen times as much as the text.
const LONGEST_JSON: usize = 16 * 1024 * 1024;

impl Default for Json {
    fn default() -> Self {
        Self(RawValue::NULL.to_owned())
    }
}

impl Json {
    pub fn text(&self) -> &str {
        self.0.get()
    }

    /// Nothing if it's too long.
    pub fn value(&self) -> Value {
        match self.0.get() {
            text if text.len() <= LONGEST_JSON => serde_json::from_str(text).unwrap_or_default(),
            _ => Value::Null,
        }
    }
}

/// What the model has written for a call, usually an object.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(transparent)]
pub(crate) struct Arguments(Json);

impl Arguments {
    pub fn text(&self) -> &str {
        match self.0.text() {
            "null" => "{}",
            text => text,
        }
    }

    pub fn value(&self) -> Value {
        self.0.value()
    }
}

data! {
    /// `tool.execution_complete`
    ToolComplete {
        tool_call_id: String,
        success: Option<bool>,
        result: Option<ToolResult>,
        error: Option<ToolError>,
        shell_execution: Option<ShellExecution>,
    }
}

/// What a tool has returned.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct ToolResult {
    /// What the model got.
    #[serde(deserialize_with = "lenient")]
    pub content: String,
    /// What the user saw, for example a diff.
    #[serde(deserialize_with = "lenient")]
    pub detailed_content: Option<String>,
    /// The same as `content`, if the tool has something with a structure.
    #[serde(deserialize_with = "lenient")]
    pub structured_content: Json,
    #[serde(deserialize_with = "lenient_list")]
    pub binary_results_for_llm: Vec<Binary>,
}

data! {
    /// An image or something like it. Either `data` is there, or `asset_id` says in which
    /// `session.binary_asset` it is.
    Binary {
        r#type: String,
        mime_type: String,
        asset_id: Option<String>,
        byte_length: Option<u64>,
        /// In Base64.
        data: Option<String>,
        description: Option<String>,
    }
}

data! {
    ToolError {
        message: String,
        code: Option<String>,
    }
}

data! {
    ShellExecution { exit_code: Option<i64>, }
}

/// `session.binary_asset`
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct BinaryAsset<'a> {
    /// `sha256:` and the hash of the content.
    #[serde(deserialize_with = "lenient")]
    pub asset_id: String,
    #[serde(deserialize_with = "lenient")]
    pub byte_length: Option<u64>,
    /// In Base64. Can have many megabytes.
    #[serde(borrow)]
    pub data: Cow<'a, str>,
}

data! {
    /// `session.usage_record`. Not in the SDK.
    UsageRecord { usage: Usage, }
}

data! {
    Usage {
        input_tokens: Count,
        output_tokens: Count,
        cache_read_tokens: Count,
        cache_write_tokens: Count,
        copilot_usage: CopilotUsage,
        api_call_id: Option<String>,
    }
}

data! {
    CopilotUsage { total_nano_aiu: Option<Count>, }
}

/// JavaScript has no whole numbers, so this may have a fraction, for example after a multiplication.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(try_from = "f64")]
pub(crate) struct Count(pub u64);

impl TryFrom<f64> for Count {
    type Error = &'static str;

    fn try_from(number: f64) -> Result<Self, Self::Error> {
        // Many of them have to fit into a sum.
        match (0.0..1e14).contains(&number) {
            true => Ok(Self(number.round() as u64)),
            false => Err("that can't be"),
        }
    }
}

data! {
    /// `session.compaction_complete`
    Compaction {
        success: Option<bool>,
        summary_content: Option<String>,
        compaction_tokens_used: Usage,
    }
}

data! {
    /// `session.error`
    SessionError {
        error_type: Option<String>,
        message: String,
        status_code: Option<u64>,
    }
}

data! {
    /// `system.notification`
    Notification { content: String, }
}

data! {
    /// `subagent.started`
    SubagentStarted {
        tool_call_id: Option<String>,
        agent_name: Option<String>,
        agent_display_name: Option<String>,
        agent_description: Option<String>,
        model: Option<String>,
    }
}

data! {
    /// `subagent.configured`
    SubagentConfigured {
        model: Option<String>,
        reasoning_effort: Option<String>,
    }
}

data! {
    /// `subagent.completed`
    SubagentCompleted { cancelled: Option<bool>, }
}

data! {
    /// `subagent.failed`
    SubagentFailed { error: String, }
}

data! {
    /// `session.context_cleared`
    ContextCleared { initial_message: Option<String>, }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        for (text, millis) in [
            ("1970-01-01T00:00:00Z", 0),
            ("2026-01-01T00:00:00.007Z", 1_767_225_600_007),
            ("2024-02-29T23:59:59.999Z", 1_709_251_199_999),
            ("2024-03-01T00:00:00.000Z", 1_709_251_200_000),
            ("2026-12-26T23:15:31.829+01:00", 1_798_323_331_829),
            ("2026-12-26 22:15:31.829123", 1_798_323_331_829),
            ("2100-12-31T12:00-02:30", 4_133_946_600_000),
        ] {
            assert_eq!(parse_time(text), Some(Timestamp(millis)), "{text}");
        }
        for text in [
            "",
            "yesterday",
            "2026-13-01T00:00:00Z",
            "2026-12-26",
            "T",
            "2026-01-01T00:00:9e99Z",
            "2026-01-01T00:00:NaNZ",
            "2026-01-01T99999999999999999:00Z",
            "2026-01-01T00:00:00+9223372036854775807:00",
        ] {
            assert_eq!(parse_time(text), None, "{text}");
        }
    }

    #[test]
    fn strange_events_are_no_problem() {
        let line = br#"{"data":{"content":["a"],"source":7,"delivery":"idle","attachments":[
            {"type":"file","path":{"a":1}},3,{"type":"blob","byteLength":-1}],"new":{}},
            "type":"user.message","agentId":"","timestamp":12,"mood":"happy"}"#;
        let event = Event::read(line).unwrap();
        assert_eq!((&*event.kind, &*event.id), ("user.message", ""));
        assert!(event.agent.is_none() && !event.is_repeated);
        assert_eq!(event.at, Timestamp(0));
        let message: UserMessage = event.data();
        assert_eq!((message.content.as_str(), message.source), ("", None));
        assert_eq!(message.delivery.as_deref(), Some("idle"));
        let kinds: Vec<_> = message.attachments.iter().map(|it| &it.r#type).collect();
        assert_eq!(kinds, ["file", "blob"]);
        // The content, the source, a path, a number and a length.
        assert_eq!((surprises(), surprises()), (5, 0));

        let event = Event::read(br#"{"type":"x","data":"text"}"#).unwrap();
        assert!(event.data::<UserMessage>().content.is_empty());
        let event = Event::read(br#"{"type":"x"}"#).unwrap();
        assert!(event.data::<UserMessage>().content.is_empty());
        assert_eq!(surprises(), 1);
        for broken in ["", "{", "[]", "{}", r#"{"type":5}"#, "null"] {
            assert!(Event::read(broken.as_bytes()).is_err(), "{broken}");
        }
    }

    #[test]
    fn numbers_can_have_a_fraction() {
        let usage = r#"{"inputTokens":7,"outputTokens":-1,"cacheReadTokens":1e300,
            "copilotUsage":{"totalNanoAiu":23456789012.75}}"#;
        let usage: Usage = serde_json::from_str(usage).unwrap();
        assert_eq!((usage.input_tokens.0, usage.output_tokens.0), (7, 0));
        let cost = usage.copilot_usage.total_nano_aiu.unwrap();
        assert_eq!(cost.0, 23_456_789_013);
        assert_eq!(surprises(), 2);
    }
    #[test]
    fn half_characters() {
        for (text, mended) in [
            (r"\ud83d", r"\ufffd"),
            (r"a\uDE00b\n", r"a\ufffdb\n"),
            (r"\ud83d\ud83d\ude00\ude00", r"\ufffd\ud83d\ude00\ufffd"),
            // That's a backslash and then something that only looks like half a character.
            (r"\\ud83d", r"\\ud83d"),
            (r"\\\ud83d\\", r"\\\ufffd\\"),
            (r"\ud83dx\u00e9", r"\ufffdx\u00e9"),
            (r"\ud8", r"\ud8"),
            (r"\ud83d\", r"\ufffd\"),
        ] {
            assert_eq!(mend(text.as_bytes()), mended.as_bytes(), "{text}");
        }
        assert!(matches!(mend("ü 😀 \\n".as_bytes()), Cow::Borrowed(_)));
        let whole = br#""\ud83d\ude00\ud83d""#;
        assert!(serde_json::from_slice::<String>(whole).is_err());
        let text: String = serde_json::from_slice(&mend(whole)).unwrap();
        assert_eq!(text, "😀\u{fffd}");
    }

    #[test]
    fn arguments_stay_as_they_were() {
        let event = r#"{"type":"tool.execution_start","data":{"toolCallId":"1","toolName":"t",
            "arguments":{"b":1.0, "a":"\u00e9"}}}"#;
        let start: ToolStart = Event::read(event.as_bytes()).unwrap().data();
        assert_eq!(start.arguments.text(), r#"{"b":1.0, "a":"\u00e9"}"#);
        assert_eq!(start.arguments.value()["a"], "é");
        assert_eq!(ToolStart::default().arguments.text(), "{}");
    }

    /// Any server of tools can send such a result, and Copilot keeps it.
    #[test]
    fn a_long_result_isnt_taken_apart() {
        let read = |count: usize| -> ToolComplete {
            let zeros = format!("[{}0]", "0,".repeat(count));
            let event = format!(
                r#"{{"type":"t","data":{{"result":{{"content":"c","structuredContent":{zeros}}}}}}}"#
            );
            Event::read(event.as_bytes()).unwrap().data()
        };
        for (count, expected) in [(2, 3), (10_000_000, 0)] {
            let result = read(count).result.unwrap();
            assert_eq!(result.content, "c");
            let value = result.structured_content.value();
            assert_eq!(value.as_array().map_or(0, Vec::len), expected);
        }
    }
}
