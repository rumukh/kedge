//! Arguments that are nearly JSON.
//!
//! If an argument of its own is a text, Claude writes it as it is, and its server turns it into JSON. But in a list,
//! Claude has to do that itself. In a call with nine changes to four files, Opus 5.6 forgot two backslashes in 4,500
//! characters, and all of it was lost, with what it had cost. Its server could look for that, but then the arguments
//! would only arrive once they're complete.

use std::collections::BTreeSet;

use sepulkit_core::tool::ToolSpec;
use serde_json::{Map, Value, value::RawValue};

/// Puts in the backslashes that are missing. Returns `None` if they're all there, if something else is wrong, or if it
/// isn't certain what the model has meant.
pub(super) fn mend(arguments: &str, tools: &[ToolSpec]) -> Option<String> {
    if serde_json::from_str::<&RawValue>(arguments).is_ok() {
        return None;
    }
    let mut known = BTreeSet::new();
    tools
        .iter()
        .for_each(|tool| add_names(&tool.parameters, &mut known));
    let mut mended = String::with_capacity(arguments.len() + 16);
    let (mut rest, mut names) = (arguments, 0);
    while let Some((before, text)) = rest.split_once('"') {
        mended.push_str(before);
        // Names and the items of a list are too short for mistakes.
        let can_be_long = before.trim_end().ends_with(':');
        rest = copy(text, &mut mended, |after| {
            !can_be_long || is_end(after, &known)
        })?;
        names += usize::from(!can_be_long && rest.trim_start().starts_with(':'));
    }
    mended.push_str(rest);
    let all = serde_json::from_str::<Map<String, Value>>(&mended).ok()?;
    // If one of them is in there twice, it was something else that was missing, such as a comma.
    (count_names(&all) == names).then_some(mended)
}

/// Copies a string that begins right before this, and returns what comes after it. `None` if it never ends, because
/// then the rest of the call is missing.
fn copy<'a>(text: &'a str, to: &mut String, is_end: impl Fn(&str) -> bool) -> Option<&'a str> {
    to.push('"');
    let mut chars = text.chars();
    while let Some(char) = chars.next() {
        let after = chars.as_str();
        match char {
            '"' if is_end(after) => {
                to.push('"');
                return Some(after);
            }
            '"' => to.push_str("\\\""),
            '\\' => match after.chars().next()? {
                // Nobody knows whether this should be one character or two. JSON doesn't have it, so it stays broken.
                '\'' => to.push('\\'),
                'u' if has_number(after) => to.push('\\'),
                next @ ('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') => {
                    to.extend(['\\', next]);
                    chars.next();
                }
                // Such as `\d`, or a folder of Windows.
                _ => to.push_str("\\\\"),
            },
            '\n' => to.push_str("\\n"),
            '\r' => to.push_str("\\r"),
            '\t' => to.push_str("\\t"),
            char => to.push(char),
        }
    }
    None
}

/// Whether this is the rest of something like `\u00e4`.
fn has_number(after: &str) -> bool {
    let digits = after.get(1..5);
    digits.is_some_and(|it| it.bytes().all(|digit| digit.is_ascii_hexdigit()))
}

/// Whether a long text ends right before this. What follows then are brackets, and either nothing else or the name of
/// another parameter.
fn is_end(after: &str, known: &BTreeSet<&str>) -> bool {
    let after =
        after.trim_start_matches(|char: char| matches!(char, '}' | ']') || char.is_whitespace());
    let Some(after) = after.strip_prefix(',') else {
        return after.is_empty();
    };
    let after = after.trim_start_matches(|char: char| char == '{' || char.is_whitespace());
    let name = after.strip_prefix('"').and_then(|it| it.split_once('"'));
    name.is_some_and(|(name, after)| known.contains(name) && after.trim_start().starts_with(':'))
}

fn add_names<'a>(schema: &'a Value, names: &mut BTreeSet<&'a str>) {
    match schema {
        Value::Array(items) => items.iter().for_each(|it| add_names(it, names)),
        Value::Object(fields) => {
            if let Some(Value::Object(parameters)) = fields.get("properties") {
                names.extend(parameters.keys().map(String::as_str));
            }
            fields.values().for_each(|it| add_names(it, names));
        }
        _ => {}
    }
}

fn count_names(fields: &Map<String, Value>) -> usize {
    fn inside(value: &Value) -> usize {
        match value {
            Value::Array(items) => items.iter().map(inside).sum(),
            Value::Object(fields) => count_names(fields),
            _ => 0,
        }
    }
    fields.len() + fields.values().map(inside).sum::<usize>()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn tools() -> [ToolSpec; 1] {
        let text = json!({ "type": "string" });
        let change = json!({
            "type": "object",
            "properties": { "path": text, "old_text": text, "new_text": text, "all": { "type": "boolean" } },
        });
        [ToolSpec {
            name: "edit".into(),
            description: String::new(),
            parameters: json!({
                "type": "object",
                "properties": { "changes": { "type": "array", "items": change } },
            }),
        }]
    }

    /// What the model has written, and what it has meant.
    #[test]
    fn missing_backslashes_are_put_in() {
        let call = |new: &str| {
            let first = r#"{"path":"a.py","old_text":"x","new_text":""#;
            let second = r#"{"path":"b.py","old_text":"\"y\"","new_text":"z","all":true}"#;
            format!(r#"{{"changes": [{first}{new}"}}, {second}]}}"#)
        };
        for (written, meant) in [
            // This one is from Opus 5.6.
            (
                r#"[([], False), (["--follow"], True)]\n"#,
                "[([], False), ([\"--follow\"], True)]\n",
            ),
            (r#"say("hi")"#, r#"say("hi")"#),
            (r#""a""#, r#""a""#),
            (r#"{"a": "b"}"#, r#"{"a": "b"}"#),
            (
                r#"[{"a": "b"}, {"c": ["d", "e"]}]"#,
                r#"[{"a": "b"}, {"c": ["d", "e"]}]"#,
            ),
            (
                r#"re.sub("\d+\\.", "ä\u00e4\n")"#,
                "re.sub(\"\\d+\\.\", \"ää\n\")",
            ),
            (r#"C:\users\Ada"#, r#"C:\users\Ada"#),
            ("one\n\ttwo\r\n", "one\n\ttwo\r\n"),
        ] {
            let mended = mend(&call(written), &tools()).unwrap_or_else(|| panic!("{written}"));
            let mended: Value = serde_json::from_str(&mended).unwrap();
            assert_eq!(mended["changes"][0]["new_text"], meant);
            assert_eq!(mended["changes"][1]["old_text"], "\"y\"");
        }
        // Nothing is wrong, or it's something else. If the rest of a call is missing, it must never run.
        for written in ["fine", r#"don\'t say "no""#, "\u{1}\""] {
            assert_eq!(mend(&call(written), &tools()), None, "{written}");
        }
        let whole = call(r#"say("hi")"#);
        for end in 1..whole.len() {
            assert_eq!(mend(&whole[..end], &tools()), None, "{}", &whole[..end]);
        }
        let without_comma = whole.replace("}, {", "} {");
        assert_eq!(mend(&without_comma, &tools()), None);
        // This looks like the next parameter, so nobody knows.
        assert_eq!(
            mend(&call(r#"{"path": "a", "old_text": "b"}"#), &tools()),
            None
        );
    }

    /// With real code, which has many more quotes than most texts.
    #[test]
    fn what_comes_out_is_what_was_meant() {
        let others = [include_str!("messages.rs"), include_str!("responses.rs")].concat();
        // In this one, many texts look like the rest of a call. Then it may give up, but it's never wrong.
        for (code, is_clear) in [(&*others, true), (include_str!("mend.rs"), false)] {
            let code: Vec<&str> = code.lines().collect();
            let mut state = 7_u64;
            let mut roll = |most: usize| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                (state >> 33) as usize % most
            };
            let mut mended = 0;
            for _ in 0..2_000 {
                let mut lines = || {
                    let start = roll(code.len() - 12);
                    code[start..=start + roll(12)].join("\n")
                };
                let changes = [(); 3]
                    .map(|()| json!({ "path": "a.rs", "old_text": lines(), "new_text": lines() }));
                let meant = json!({ "changes": changes });
                let mut written = match roll(2) {
                    0 => meant.to_string(),
                    _ => serde_json::to_string_pretty(&meant).unwrap(),
                };
                let mut backslashes = Vec::new();
                let mut bytes = written.bytes().enumerate();
                while let Some((at, byte)) = bytes.next() {
                    if byte == b'\\' && bytes.next().is_some_and(|(_, next)| next == b'"') {
                        backslashes.push(at);
                    }
                }
                if backslashes.is_empty() {
                    continue;
                }
                // One or two are missing, or all from some place on.
                let missing = &backslashes[roll(backslashes.len())..];
                let count = [1, 2, missing.len()][roll(3)];
                for at in missing.iter().take(count).rev() {
                    written.remove(*at);
                }
                let found = mend(&written, &tools());
                assert!(found.is_some() || !is_clear, "{written}");
                let Some(found) = found else { continue };
                assert_eq!(
                    serde_json::from_str::<Value>(&found).unwrap(),
                    meant,
                    "{written}"
                );
                mended += 1;
            }
            assert!(mended > 1_000, "{mended}");
        }
    }
}
