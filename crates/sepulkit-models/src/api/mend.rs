//! Arguments that are nearly JSON.
//!
//! If an argument of its own is a text, Claude writes it as it is, and its server turns it into JSON. But in a list,
//! Claude has to do that itself. In a call with nine changes to four files, Opus 5.6 forgot two backslashes in 4,500
//! characters, and all of it was lost, with what it had cost. Its server could look for that, but then the arguments
//! would only arrive once they're complete.

use std::collections::BTreeSet;

use sepulkit_core::tool::ToolSpec;
use serde_json::{Map, Value, value::RawValue};

/// Puts in the backslashes that quotes lack. Returns `None` if none is missing, if something else is wrong, or if it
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

/// What matters in a text for whether it's certain what the model has meant.
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    /// A quote that lacks its backslash.
    Bare,
    /// A quote that has one.
    Quote,
    Apostrophe,
    Backtick,
    LineEnd,
    /// Anything else with a backslash.
    Other,
}

/// Copies a string that begins right before this, and returns what comes after it. `None` if it isn't certain what it
/// means, or if it never ends, because then the rest of the call is missing.
fn copy<'a>(text: &'a str, to: &mut String, is_end: impl Fn(&str) -> bool) -> Option<&'a str> {
    to.push('"');
    let mut marks = Vec::new();
    let mut chars = text.chars();
    while let Some(char) = chars.next() {
        match char {
            '"' if is_end(chars.as_str()) => {
                to.push('"');
                return is_certain(&marks).then_some(chars.as_str());
            }
            '"' => {
                marks.push(Mark::Bare);
                to.push_str("\\\"");
            }
            '\\' => {
                let next = chars.next()?;
                match next {
                    '"' => marks.push(Mark::Quote),
                    'n' => marks.push(Mark::LineEnd),
                    // Without a quote before it, it's in front of the code and not in a string.
                    't' if matches!(marks.last(), None | Some(Mark::LineEnd)) => {}
                    _ => marks.push(Mark::Other),
                }
                to.extend(['\\', next]);
            }
            char => {
                match char {
                    '\'' => marks.push(Mark::Apostrophe),
                    '`' => marks.push(Mark::Backtick),
                    _ => {}
                }
                to.push(char);
            }
        }
    }
    None
}

/// Where a quote lacks its backslash, the model may have written the whole string as it is in the code, such as
/// `"a\n"`. Then everything else in it lacks one, too, but there's nothing to see: `\n` just becomes the end of a line.
///
/// So these quotes have to be in one line, and nothing else in there may have a backslash, except for other quotes before
/// them. And if each kind of quote comes in pairs, the line doesn't end in the middle of a string.
fn is_certain(marks: &[Mark]) -> bool {
    let mut lines = marks
        .split(|mark| *mark == Mark::LineEnd)
        .filter(|line| line.contains(&Mark::Bare));
    let Some(line) = lines.next() else {
        return true;
    };
    let mut from_the_first = line.iter().skip_while(|mark| **mark != Mark::Bare);
    let comes_in_pairs = |kind| line.iter().filter(|mark| **mark == kind).count() % 2 == 0;
    let kinds = [Mark::Bare, Mark::Quote, Mark::Apostrophe, Mark::Backtick];
    lines.next().is_none()
        && !line.contains(&Mark::Other)
        && !from_the_first.any(|mark| *mark == Mark::Quote)
        && kinds.into_iter().all(comes_in_pairs)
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

    fn call(new: &str) -> String {
        let first = r#"{"path":"a.py","old_text":"x","new_text":""#;
        let second = r#"{"path":"b.py","old_text":"\"y\"","new_text":"z","all":true}"#;
        format!(r#"{{"changes": [{first}{new}"}}, {second}]}}"#)
    }

    #[test]
    fn missing_backslashes_are_put_in() {
        // What the model has written, and what it has meant.
        for (written, meant) in [
            // This one is from Opus 5.6.
            (
                r#"    \"options,expected\", [([], False), (["--follow-symlinks"], True)]\n)\n"#,
                "    \"options,expected\", [([], False), ([\"--follow-symlinks\"], True)]\n)\n",
            ),
            (r#"say("hi")"#, r#"say("hi")"#),
            (r#""a""#, r#""a""#),
            (r#"{"a": "b"}"#, r#"{"a": "b"}"#),
            (
                r#"[{"a": "b"}, {"c": ["d", "e"]}]"#,
                r#"[{"a": "b"}, {"c": ["d", "e"]}]"#,
            ),
            // The other lines are as they should be.
            (
                r#"f(\"\\n\")\n\t\tg("a")\n\th(\"\\d\")"#,
                "f(\"\\n\")\n\t\tg(\"a\")\n\th(\"\\d\")",
            ),
        ] {
            let mended = mend(&call(written), &tools()).unwrap_or_else(|| panic!("{written}"));
            let mended: Value = serde_json::from_str(&mended).unwrap();
            assert_eq!(mended["changes"][0]["new_text"], meant);
            assert_eq!(mended["changes"][1]["old_text"], "\"y\"");
        }
        // Nothing is wrong, or it's something else. If the rest of a call is missing, it must never run.
        for written in [
            "fine",
            r#"don\'t say "no""#,
            r"C:\users",
            "\u{1}\"\"",
            "\"a\"\n",
        ] {
            assert_eq!(mend(&call(written), &tools()), None, "{written}");
        }
        let whole = call(r#"say("hi")"#);
        for end in 1..whole.len() {
            assert_eq!(mend(&whole[..end], &tools()), None, "{}", &whole[..end]);
        }
        let without_comma = whole.replace("}, {", "} {");
        assert_eq!(mend(&without_comma, &tools()), None);
        // This looks like the next parameter, so nobody knows.
        let parameter = call(r#"{"path": "a", "old_text": "b"}"#);
        assert_eq!(mend(&parameter, &tools()), None);
    }

    /// Here, something with a backslash can also be meant as it is, because the model may have written everything around
    /// it like that.
    #[test]
    fn nobody_guesses_what_a_backslash_means() {
        for written in [
            r#"print("a\n")\n"#,
            r#"split("\\")"#,
            r#"split("\t")"#,
            r#"find("\d+\n")"#,
            r#"find("\d+\\.", "ä\u00e4\n")"#,
            r#"say("\"a\"")"#,
            r##"r#"say("a\n")"#"##,
            // Only one quote of a string lacks it.
            r#"say("a\n\")\n"#,
            r#"say(\"a\n")\n"#,
            r#"say("a\")\n"#,
            r#"say(\"a", "b\n\")\n"#,
            // The model may have gone on like that until the line was over, or begun before.
            r#"split("a", '\n')\n"#,
            r#"split('\n', "a")\n"#,
            r#"split(`\n`, "a")\n"#,
        ] {
            assert_eq!(mend(&call(written), &tools()), None, "{written}");
        }
    }

    fn json(text: &str) -> String {
        let text = serde_json::to_string(text).unwrap();
        text[1..text.len() - 1].to_owned()
    }

    /// A text in JSON, as a model could write it. In one of four, some quotes lack their backslash, or a whole stretch
    /// between two of them is as it is in the code.
    fn write(text: &str, roll: &mut impl FnMut(usize) -> usize) -> String {
        let quotes: Vec<usize> = text.match_indices('"').map(|(at, _)| at).collect();
        if quotes.is_empty() || roll(4) > 0 {
            return json(text);
        }
        let first = roll(quotes.len());
        let last = (first + [0, 1, 1, 3, 9][roll(5)]).min(quotes.len() - 1);
        let (before, rest) = text.split_at(quotes[first]);
        let (stretch, after) = rest.split_at(quotes[last] + 1 - quotes[first]);
        let stretch = match roll(3) {
            0 => json(stretch).replace("\\\"", "\""),
            1 => stretch.to_owned(),
            _ => stretch.replace('\n', "\\n"),
        };
        json(before) + &stretch + &json(after)
    }

    /// Real code has many more quotes and backslashes than most texts.
    #[test]
    fn what_comes_out_is_what_was_meant() {
        let others = [include_str!("messages.rs"), include_str!("responses.rs")].concat();
        // In this one, many texts look like the rest of a call, and strings have code with strings in them.
        for code in [&others, include_str!("mend.rs")] {
            let code: Vec<&str> = code.lines().collect();
            let mut state = 7_u64;
            let mut roll = |most: usize| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                (state >> 33) as usize % most
            };
            let mut mended = 0;
            for _ in 0..4_000 {
                let texts = [(); 4].map(|()| {
                    let start = roll(code.len() - 12);
                    code[start..=start + roll(12)].join("\n")
                });
                let space = ["", " ", "\n  "][roll(3)];
                let call = |texts: [String; 4]| {
                    let changes = texts.chunks(2).map(|it| {
                        let [old, new] = [&it[0], &it[1]];
                        format!(
                            r#"{{{space}"path":{space}"a.rs",{space}"old_text":{space}"{old}",{space}"new_text":{space}"{new}"}}"#
                        )
                    });
                    let changes: Vec<String> = changes.collect();
                    format!(r#"{{"changes":{space}[{}]}}"#, changes.join(","))
                };
                let written = call(texts.each_ref().map(|text| write(text, &mut roll)));
                let Some(found) = mend(&written, &tools()) else {
                    continue;
                };
                let meant = call(texts.each_ref().map(|text| json(text)));
                let [found, meant] = [found, meant].map(|it| serde_json::from_str::<Value>(&it));
                assert_eq!(found.unwrap(), meant.unwrap(), "{written}");
                mended += 1;
            }
            assert!(mended > 100, "{mended}");
        }
    }
}
