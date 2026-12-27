use serde_json::json;

use super::*;
use crate::{markdown::Markdown, sample::Chat};

/// Selects from one text to another, and copies that. `from` and `to` are in the texts of rows,
/// and the first row that has them counts.
fn copy(document: &Document, from: &str, to: &str) -> String {
    let find = |text: &str| {
        let rows = document.rows().iter();
        let mut places = rows.filter_map(|row| {
            let at = linear(&row.content).find(text)?;
            Some((row.key, at))
        });
        places
            .next()
            .unwrap_or_else(|| panic!("{text} isn't there"))
    };
    let (key, at) = find(from);
    let mut selection = Selection::new(document, Place { key, at }, Unit::Character);
    let (key, at) = find(to);
    let at = at + to.len();
    selection.extend(Place { key, at });
    selection.resolve(document).unwrap().copy(document)
}

fn linear(content: &Content) -> String {
    match content {
        Content::Block { block, .. } if let Kind::Table(table) = &block.kind => {
            let cells = table.cells().map(|cell| cell.text.text());
            cells.collect::<Vec<_>>().join("|")
        }
        content => content
            .text()
            .map_or(String::new(), |text| text.text().to_owned()),
    }
}

/// A document with only this reply.
fn reply(markdown: &str) -> Document {
    let mut chat = Chat::default();
    chat.prompt("Prompt");
    chat.say(markdown);
    chat.end(1_000);
    Document::new(&chat.state)
}

#[test]
fn a_part_of_one_text_is_only_text() {
    let document = reply("Some **bold words** and `code --all` [here](https://a.b).\n\n- item");
    for (from, to, expected) in [
        ("ome", "ome", "ome"),
        ("old", "wor", "old wor"),
        ("ode", "ode", "ode"),
        ("here", "here", "here"),
        ("item", "item", "item"),
        // Here, the marks say something.
        ("me", "ld wo", "me **bold wo**"),
        ("words", "code", "**words** and `code`"),
        ("all", "he", "`all` [he](https://a.b)"),
    ] {
        assert_eq!(copy(&document, from, to), expected, "{from}..{to}");
    }
}

#[test]
fn whole_blocks_are_copied_as_they_were_written() {
    let written = "# Title\n\nSome *text*\nin two lines.\n\n1. One\n   - Twix\n2. Three\n\n> A \
                   quote\n> goes on\n\n```rust\nlet a = 1;\n```\n\n| a | b |\n|---|--:|\n| 1 | \
                   **2** |\n\n---\n\nEnd.";
    let document = reply(written);
    assert_eq!(copy(&document, "Title", "End."), written);
    assert_eq!(copy(&document, "itle", "Thr"), {
        let start = written.find("\n\nSome").unwrap();
        let end = written.find("ee\n\n>").unwrap();
        format!("itle{}", &written[start..end])
    });
    let expected = "wix\n2. Three\n\n> A quo";
    assert_eq!(copy(&document, "wix", "A quo"), expected);
}

#[test]
fn code_is_copied_without_its_box_when_its_alone() {
    let lines: String = (0..100).map(|line| format!("\tline {line}\n")).collect();
    let document = reply(&format!(
        "Text\n\n```make\n{lines}```\n\n- a\n\n  ```\n  b\n  ```"
    ));
    // Over several pieces.
    let expected: String = (30..=90).map(|line| format!("\tline {line}\n")).collect();
    assert_eq!(
        copy(&document, "    line 30", "line 90"),
        expected.trim_end()
    );
    assert_eq!(copy(&document, "ine 5", "ine 5"), "ine 5");

    assert_eq!(
        copy(&document, "xt", "line 1"),
        "xt\n\n```make\n\tline 0\n\tline 1\n```"
    );
    let expected = "```make\nline 98\n\tline 99\n```\n\n- a\n\n  ```\n  b\n  ```";
    assert_eq!(copy(&document, "line 98", "b"), expected);
}

#[test]
fn tables_stay_tables() {
    let document = reply("| Name | Value |\n|---|---|\n| a | **1** 2 |\n| b | 3 |\n| c | 4 |");
    assert_eq!(copy(&document, "alu", "alu"), "alu");
    assert_eq!(copy(&document, "1", "2"), "**1** 2");
    let expected = "| Name | Value |\n|---|---|\n| a | **1** 2 |\n| b | 3 |";
    assert_eq!(copy(&document, "1", "b"), expected);
}

#[test]
fn calls_and_prompts_can_be_told_apart() {
    let mut chat = Chat::default();
    chat.prompt("Fix it\nnow");
    chat.say("Looking.");
    chat.command("cargo test", "failed", 1, 2_000);
    chat.edit("src/a.rs", "@@ -1,2 +1,2 @@\n x\n-y\n+\tz\n");
    chat.say("Done.");
    chat.end(1_000);
    chat.prompt("Thanks");
    chat.say("Sure.");
    chat.end(1_000);
    let mut document = Document::new(&chat.state);
    let expected = "> Fix it\n> now\n\nLooking.\n\n* Run `cargo test` (Exit code 1)\n* Edit \
                    src/a.rs\n\nDone.\n\n> Thanks\n\nSu";
    assert_eq!(copy(&document, "Fix", "Su"), expected);
    assert_eq!(copy(&document, "it", "no"), "it\nno");
    assert_eq!(copy(&document, "cargo", "cargo"), "cargo");

    for row in [2, 3] {
        let key = document.rows()[row].key;
        document.toggle(key);
        let key = document.rows()[row].key;
        assert!(document.is_open(key));
        document.toggle(key);
    }
    let lines = document.rows().iter();
    let keys: Vec<Key> = lines
        .filter(|row| matches!(&*row.content, Content::Line(_)))
        .map(|row| row.key)
        .collect();
    for key in keys {
        document.toggle(key);
    }
    let expected = "ing.\n\n* Run `cargo test` (Exit code 1)\n\n```\ncargo test\n```\n\n```\nfailed\n\
                    ```\n\n* Edit src/a.rs\n\n/work/app/src/a.rs\n\n```diff\n x\n-y\n+\tz\n```\n\nDone.";
    assert_eq!(copy(&document, "ing.", "Done."), expected);
    // Without signs, because somebody may want to use the code.
    assert_eq!(copy(&document, "x\ny", "z"), "x\ny\n\tz");
}

#[test]
fn lines_that_arent_shown_are_mentioned() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    let output: String = (1..=100).map(|line| format!("line {line}\n")).collect();
    chat.command("x", &output, 0, 100);
    chat.end(1_000);
    let mut document = Document::new(&chat.state);
    let key = document.rows()[1].key;
    document.toggle(key);
    let expected = "line 11\nline 12\n[52 more lines]\nline 65\nline 66";
    assert_eq!(copy(&document, "line 11", "line 66"), expected);
}

#[test]
fn words_and_lines_are_selected_as_a_whole() {
    let document = reply("See example.com or foo_bar, ok?\n\n```\nself.name = a\nb\n```");
    let rows = document.rows();
    let select = |row: usize, text: &str, unit| {
        let content = linear(&rows[row].content);
        let at = content.find(text).unwrap() + 1;
        let key = rows[row].key;
        let selection = Selection::new(&document, Place { key, at }, unit);
        selection.resolve(&document).unwrap().copy(&document)
    };
    assert_eq!(select(1, "example", Unit::Word), "example.com");
    assert_eq!(select(1, "foo", Unit::Word), "foo_bar");
    assert_eq!(select(1, "ok", Unit::Word), "ok");
    assert_eq!(
        select(1, "ok", Unit::Line),
        "See example.com or foo_bar, ok?"
    );
    assert_eq!(select(2, "name", Unit::Word), "name");
    assert_eq!(select(2, "name", Unit::Line), "self.name = a");

    // Both ends grow by whole words, in both directions.
    let key = rows[1].key;
    let text = linear(&rows[1].content);
    let place = |text_part: &str| Place {
        key,
        at: text.find(text_part).unwrap(),
    };
    let mut selection = Selection::new(&document, place("ample"), Unit::Word);
    selection.extend(place("bar"));
    let copy = |selection: &Selection| selection.resolve(&document).unwrap().copy(&document);
    assert_eq!(copy(&selection), "example.com or foo_bar");
    selection.extend(place("ee"));
    assert_eq!(copy(&selection), "See example.com");
}

#[test]
fn a_selection_stays_while_others_change() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    chat.say("One");
    chat.end(1_000);
    chat.prompt("Go on");
    let id = chat.say("Two");
    let mut document = Document::new(&chat.state);
    let place = |document: &Document, row: usize, at| Place {
        key: document.rows()[row].key,
        at,
    };
    let mut selection = Selection::new(&document, place(&document, 1, 1), Unit::Character);
    assert_eq!(selection.resolve(&document), None);
    selection.extend(place(&document, 4, 2));
    let before = selection.resolve(&document).unwrap().copy(&document);
    assert_eq!(before, "ne\n\n> Go on\n\nTw");
    chat.more(&id, " and more");
    document.update(&chat.state);
    assert_eq!(
        selection.resolve(&document).unwrap().copy(&document),
        before
    );
    // What's gone can't be copied.
    chat.start_again(1);
    document.update(&chat.state);
    assert_eq!(selection.resolve(&document), None);
}

#[test]
fn everything_can_be_copied() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    chat.note("Something", json!({ "kind": "repeating" }));
    chat.fail("other", "It failed.");
    let document = Document::new(&chat.state);
    let selected = Selection::all(&document)
        .unwrap()
        .resolve(&document)
        .unwrap();
    assert_eq!(selected.copy(&document), "> Go\n\nSomething\n\nIt failed.");
    assert_eq!(Selection::all(&Document::default()), None);
}

/// Repeatable random numbers.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % limit
    }
}

/// What was copied means the same again.
#[test]
fn copied_markdown_shows_the_same() {
    let written = "# A *title*\n\nSome **bold *and* `code`** text, [link](https://a.b) &amp; \\*.\n\
                   \n- One\n  two\n- **Three**\n  1. Four\n\n     more\n\n> Quote\n>\n> - in it\n\n\
                   ```rust\nfn a() {\n\n}\n```\n\n| a | b |\n|---|---|\n| `x` | *y* |\n\nLast ~~one~~.";
    let document = reply(written);
    let texts = |document: &Document| {
        let rows = document.rows().iter();
        rows.filter_map(|row| match &*row.content {
            Content::Block { block, .. } => Some((block.nest.clone(), linear(&row.content))),
            _ => None,
        })
        .collect::<Vec<_>>()
    };
    let all = texts(&document);
    let whole = copy(&document, "A ", "Last one.");
    assert_eq!(texts(&reply(&whole)), all);

    let mut random = Random(9);
    let rows = document.rows();
    for _ in 0..3_000 {
        let place = |random: &mut Random| {
            let row = 1 + random.below(rows.len() - 2);
            let text = linear(&rows[row].content);
            let at = text.floor_char_boundary(random.below(text.len() + 1));
            Place {
                key: rows[row].key,
                at,
            }
        };
        let mut selection = Selection::new(&document, place(&mut random), Unit::Character);
        selection.extend(place(&mut random));
        let Some(selected) = selection.resolve(&document) else {
            continue;
        };
        let copied = selected.copy(&document);
        // Every letter that was selected is visible again.
        let letters =
            |text: &str| -> String { text.chars().filter(|it| it.is_alphanumeric()).collect() };
        let parts = (selected.start.0..=selected.end.0).filter_map(|row| {
            let part = selected.part(row, &rows[row].content)?;
            Some(letters(&linear(&rows[row].content)[part]))
        });
        let expected: String = parts.collect();
        let shown = Markdown::new(&copied, true);
        let shown: String = shown
            .blocks()
            .iter()
            .map(|block| {
                let content = Content::Block {
                    block: block.clone(),
                    is_thought: false,
                };
                letters(&linear(&content))
            })
            .collect();
        // A table always comes with its head.
        let has_table = copied.contains("|---|");
        assert!(
            shown == expected || has_table,
            "{copied}\n{shown}\n{expected}"
        );
    }
}
