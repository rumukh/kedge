use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The request format an endpoint speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Api {
    Messages,
    Responses,
    ChatCompletions,
}

/// Who wrote a reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub model: String,
    pub api: Api,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// JSON text exactly as the model wrote it.
    pub arguments: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// All input tokens, including cached ones.
    pub input: u64,
    pub cached: u64,
    pub cache_written: u64,
    pub output: u64,
    pub reasoning: u64,
    /// As the server reported it.
    pub raw: Value,
}

/// One finished reply of a model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub origin: Origin,
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    /// The reply in the provider's own format, thinking included. It goes back unchanged to the
    /// model that wrote it. Other models get `text` and `tool_calls` instead.
    pub native: Vec<Value>,
    pub stop: String,
    pub usage: Usage,
    /// Names of events this code doesn't understand, so that nothing is dropped unnoticed.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub ignored: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[expect(clippy::large_enum_variant, reason = "there are only a few items")]
pub enum Item {
    Prompt {
        text: String,
    },
    Reply(Reply),
    ToolStarted {
        id: String,
    },
    ToolResult {
        id: String,
        output: String,
        is_error: bool,
    },
}

/// The conversation, saved as one JSON object per line.
pub struct Conversation {
    file: File,
    items: Vec<Item>,
}

impl Conversation {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        let mut items = Vec::new();
        let mut complete = 0;
        let mut reader = BufReader::new(&file);
        let mut line = Vec::new();
        loop {
            line.clear();
            let length = reader.read_until(b'\n', &mut line)?;
            // A last line without a line break is a write that a crash cut short.
            if line.last() != Some(&b'\n') {
                break;
            }
            items.push(serde_json::from_slice(&line)?);
            complete += length as u64;
        }
        file.set_len(complete)?;
        file.seek(SeekFrom::End(0))?;
        Ok(Self { file, items })
    }

    /// Returns only once the item is on disk.
    pub fn append(&mut self, item: Item) -> io::Result<()> {
        let mut line = serde_json::to_vec(&item)?;
        line.push(b'\n');
        self.file.write_all(&line)?;
        self.file.sync_data()?;
        self.items.push(item);
        Ok(())
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }
}

#[derive(Debug, PartialEq)]
pub enum Step<'a> {
    AskModel,
    RunTool(&'a ToolCall),
    /// The tool was started, but its result was never saved. It must not run again by itself.
    OutcomeUnknown(&'a ToolCall),
    Done,
}

/// What to do next, decided only from what has been saved.
pub fn next_step(items: &[Item]) -> Step<'_> {
    let last = items
        .iter()
        .rposition(|item| matches!(item, Item::Prompt { .. } | Item::Reply(_)));
    let Some(last) = last else {
        return Step::Done;
    };
    let Item::Reply(reply) = &items[last] else {
        return Step::AskModel;
    };
    for call in &reply.tool_calls {
        let after = &items[last + 1..];
        let settled = after
            .iter()
            .any(|item| matches!(item, Item::ToolResult { id, .. } if *id == call.id));
        let started = after
            .iter()
            .any(|item| matches!(item, Item::ToolStarted { id } if *id == call.id));
        match (settled, started) {
            (true, _) => {}
            (false, true) => return Step::OutcomeUnknown(call),
            (false, false) => return Step::RunTool(call),
        }
    }
    if reply.tool_calls.is_empty() {
        Step::Done
    } else {
        Step::AskModel
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: "read".into(),
            arguments: "{}".into(),
        }
    }

    fn reply(tool_calls: Vec<ToolCall>) -> Item {
        Item::Reply(Reply {
            origin: Origin {
                model: "m".into(),
                api: Api::Messages,
            },
            text: String::new(),
            tool_calls,
            native: Vec::new(),
            stop: "end".into(),
            usage: Usage::default(),
            ignored: BTreeSet::new(),
        })
    }

    #[test]
    fn stopping_at_any_point_leaves_one_clear_next_step() {
        let (a, b) = (call("a"), call("b"));
        let started = |id: &str| Item::ToolStarted { id: id.into() };
        let result = |id: &str| Item::ToolResult {
            id: id.into(),
            output: "ok".into(),
            is_error: false,
        };
        let log = [
            Item::Prompt { text: "go".into() },
            reply(vec![a.clone(), b.clone()]),
            started("a"),
            result("a"),
            started("b"),
            result("b"),
            reply(Vec::new()),
        ];
        let expected = [
            Step::Done,
            Step::AskModel,
            Step::RunTool(&a),
            Step::OutcomeUnknown(&a),
            Step::RunTool(&b),
            Step::OutcomeUnknown(&b),
            Step::AskModel,
            Step::Done,
        ];
        for (saved, step) in expected.iter().enumerate() {
            assert_eq!(next_step(&log[..saved]), *step, "after {saved} items");
        }
    }

    #[test]
    fn a_write_cut_short_is_dropped_and_the_rest_survives() {
        let path = std::env::temp_dir().join(format!("sepulkit-convo-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let first = Item::Prompt { text: "one".into() };
        let second = Item::Prompt { text: "two".into() };

        Conversation::open(&path)
            .unwrap()
            .append(first.clone())
            .unwrap();
        let mut raw = OpenOptions::new().append(true).open(&path).unwrap();
        raw.write_all(b"{\"kind\":\"prompt\",\"te").unwrap();
        drop(raw);

        let mut reopened = Conversation::open(&path).unwrap();
        assert_eq!(reopened.items(), std::slice::from_ref(&first));
        reopened.append(second.clone()).unwrap();
        drop(reopened);
        assert_eq!(Conversation::open(&path).unwrap().items(), [first, second]);
        std::fs::remove_file(&path).unwrap();
    }
}
