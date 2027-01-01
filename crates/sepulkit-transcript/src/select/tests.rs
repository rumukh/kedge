use serde_json::json;

use super::*;
use crate::{
    markdown::Markdown,
    random::Random,
    sample::{Chat, question},
};

/// Selects from one text to another, and copies that. `from` and `to` are in the texts of rows,
/// and the first row that has them counts.
fn copy(document: &Document, from: &str, to: &str) -> String {
    let start = place(document, from, 0);
    let mut selection = Selection::new(document, start, Unit::Character).unwrap();
    selection.extend(place(document, to, to.len()));
    selection.resolve(document).unwrap().copy(document)
}

/// So many bytes after the start of a text.
fn place(document: &Document, text: &str, after: usize) -> Place {
    let rows = document.rows().iter();
    let mut places = rows.filter_map(|row| {
        let at = linear(&row.content).find(text)?;
        Some(Place::new(row, at + after))
    });
    places
        .next()
        .unwrap_or_else(|| panic!("{text} isn't there"))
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
fn a_whole_answer_is_what_was_said_last() {
    let mut chat = Chat::default();
    chat.prompt("Prompt");
    chat.say("Let me look.");
    chat.command("ls", "a.txt", 0, 20);
    chat.say("There's **one** file:\n\n```sh\ncat a.txt\n```\n\n- That's all.");
    chat.end(1_000);
    let document = Document::new(&chat.state);
    let end = document.rows().len() - 1;
    assert!(matches!(*document.rows()[end].content, Content::Footer(_)));
    let expected = "There's **one** file:\n\n```sh\ncat a.txt\n```\n\n- That's all.";
    assert_eq!(whole_answer(&document, end), expected);
    let is_code = |row: &Row| matches!(&*row.content, Content::Block { block, .. } if matches!(block.kind, Kind::Code(_)));
    let code = document.rows().iter().position(is_code).unwrap();
    assert_eq!(whole_box(&document, code), "cat a.txt");

    let mut chat = Chat::default();
    chat.prompt("Prompt");
    chat.end(1_000);
    let document = Document::new(&chat.state);
    assert_eq!(whole_answer(&document, document.rows().len() - 1), "");
}

#[test]
fn a_part_of_a_sentence_keeps_its_markdown() {
    for (text, from, to, expected) in [
        // In code, spaces count.
        ("Use `  x` here", "se", "he", "se `  x` he"),
        ("Use `x ` here", "se", "he", "se `x ` he"),
        ("Use **x** `y` z.", "se", "z", "se **x** `y` z"),
        // Only Sepulkit says where this leads.
        (
            "See [](https://a.b) now.",
            "ee",
            "now",
            "ee [](https://a.b) now",
        ),
        (
            "Text\n\n- ![Cat](https://a.b/c) sat.",
            "ext",
            "sa",
            "ext\n\n- ![Cat](https://a.b/c) sa",
        ),
    ] {
        assert_eq!(copy(&reply(text), from, to), expected, "{text}");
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

/// Nobody sees the words that stood for it any more, but somebody has written them.
#[test]
fn an_image_is_copied_as_it_was_written() {
    let written = "Look:\n![A cat](a/cat.png)\nIt's **nice**.\n\n1. ![A dog](dog.png)\n\nEnd.";
    let mut chat = Chat::default();
    chat.prompt("Prompt");
    chat.say(written);
    let words = Document::new(&chat.state);
    chat.find_image("a/cat.png", "x:/cat", None);
    chat.find_image("dog.png", "x:/dog", None);
    let images = Document::new(&chat.state);
    let hidden = images
        .rows()
        .iter()
        .filter(|row| row.content.is_only_images());
    assert_eq!(hidden.count(), 1);
    for document in [words, images] {
        assert_eq!(copy(&document, "Look", "End."), written);
        let expected = "k:\n![A cat](a/cat.png)\nIt";
        assert_eq!(copy(&document, "k:", "It"), expected);
    }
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
fn prompts_keep_their_empty_lines() {
    let text = "```sh\na\n```\n\n```sh\nb\n```\n\n\nc";
    let mut chat = Chat::default();
    chat.prompt(text);
    let document = Document::new(&chat.state);
    assert_eq!(copy(&document, "```", "c"), text);
    chat.say("Done.");
    let document = Document::new(&chat.state);
    let expected = text.replace('\n', "\n> ");
    assert_eq!(
        copy(&document, "```", "Done."),
        format!("> {expected}\n\nDone.")
    );
}

#[test]
fn what_an_extension_wants_is_a_list() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    let id = chat.plan("ext");
    chat.ask_extension(&id, &question(), "");
    let document = Document::new(&chat.state);
    let expected = "wants to\n\n- reach `api.github.com`\n\n> “Reads";
    assert_eq!(copy(&document, "wants to", "Reads"), expected);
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
        let selection = Selection::new(&document, Place::new(&rows[row], at), unit);
        let selected = selection.unwrap().resolve(&document);
        selected.unwrap().copy(&document)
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
    let place = |text: &str| place(&document, text, 0);
    let mut selection = Selection::new(&document, place("ample"), Unit::Word).unwrap();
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
    let place = |document: &Document, row: usize, at| Place::new(&document.rows()[row], at);
    let start = place(&document, 1, 1);
    let mut selection = Selection::new(&document, start, Unit::Character).unwrap();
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

/// Marks that aren't closed yet are hidden, and come back if nobody closes them.
#[test]
fn a_selection_moves_along_with_its_text() {
    for (start, word, end) in [
        ("Это займёт ~50 минут, потом", "минут", "\n\n"),
        ("Alle *.rs und ähnliche", "ähnliche", " Dateien\n\n"),
        ("see [the docs](https://a.b/c", "docs", ") for more"),
        ("ключ | _знач", "знач", "ение_\n---|---\n"),
        ("```\nкод *", "код", "\nещё\n```\n"),
    ] {
        let mut chat = Chat::default();
        chat.prompt("Go");
        let id = chat.say(start);
        let mut document = Document::new(&chat.state);
        let copy = |selection: &Selection, document: &Document| {
            let selected = selection.resolve(document);
            selected.map(|selected| selected.copy(document))
        };
        let place = place(&document, word, 0);
        let selection = Selection::new(&document, place.clone(), Unit::Word).unwrap();
        assert_eq!(copy(&selection, &document).as_deref(), Some(word));
        chat.more(&id, end);
        document.update(&chat.state);
        let after = copy(&selection, &document);
        // It can also become something else, such as a table. Then nothing is selected.
        assert!(
            after.is_none() || after.as_deref() == Some(word),
            "{after:?}"
        );
        assert_eq!(after.is_none(), start.contains('|'), "{start}");
        // The click was about the old text, and only the new one is there.
        let late = Selection::new(&document, place, Unit::Character);
        assert_eq!(late.is_none(), after.is_none());
    }
}

/// Marks can become visible or hidden, but the same letters stay selected.
#[test]
fn what_is_selected_stays_the_same_while_a_reply_grows() {
    // Whatever may be hidden at some time has no letters.
    const PIECES: &[&str] = &[
        "слово ",
        "ein Wört ",
        "~",
        "~~",
        "*",
        "**",
        "_",
        "`",
        "[",
        "](/-/)",
        "\n",
        "\n\n",
        "- ",
        "| a | ö |\n",
        "|---|---|\n",
        "```\n",
        "&#8211; ",
        "\\* ",
        "\t",
        "# ",
        "> ",
        "https://c.d ",
    ];
    let mut random = Random(5);
    let (mut survived, mut lost) = (0, 0);
    for _ in 0..150 {
        let mut chat = Chat::default();
        chat.prompt("Go");
        let id = chat.say("Start ");
        let mut document = Document::new(&chat.state);
        let mut selections: Vec<(Selection, String)> = Vec::new();
        for _ in 0..40 {
            let rows = document.rows();
            let row = &rows[1 + random.below(rows.len() - 2)];
            let text = linear(&row.content);
            let mut place = || {
                let at = random.below(text.len() + 1);
                Place::new(row, text.floor_char_boundary(at))
            };
            let mut selection = Selection::new(&document, place(), Unit::Character).unwrap();
            selection.extend(place());
            // Whoever selects several cells gets whole rows.
            let is_one_text = |selected: &Selected| {
                let number = |place: (usize, usize)| text_at(&row.content, place.1).unwrap().0;
                number(selected.start) == number(selected.end)
            };
            let selected = selection.resolve(&document).filter(is_one_text);
            let selected = selected.map(|selected| letters(&selected.copy(&document)));
            // Spaces at the end of a text can disappear when it goes on.
            if let Some(letters) = selected.filter(|letters| !letters.is_empty()) {
                selections.push((selection, letters));
            }
            chat.more(&id, PIECES[random.below(PIECES.len())]);
            document.update(&chat.state);
            selections.retain(|(selection, before)| {
                let Some(selected) = selection.resolve(&document) else {
                    lost += 1;
                    return false;
                };
                let after = letters(&selected.copy(&document));
                assert_eq!(&after, before, "{:?}", chat.state);
                survived += 1;
                true
            });
        }
    }
    assert!(survived > lost * 20, "{survived} {lost}");
}

fn letters(text: &str) -> String {
    text.chars().filter(|it| it.is_alphabetic()).collect()
}

#[test]
fn a_character_that_is_no_mark_stays_one() {
    let document = reply("One \\*not it\\* and `a`.\n\nTwo");
    assert_eq!(
        copy(&document, "*not", "Two"),
        "\\*not it\\* and `a`.\n\nTwo"
    );
    assert_eq!(copy(&document, "not", "Two"), "not it\\* and `a`.\n\nTwo");
}

#[test]
fn long_texts_and_lines_are_copied_as_they_were_written() {
    // There's nowhere to divide it but between two words.
    let words = "**some** words ".repeat(800);
    let written = format!(
        "> {}\n\n> {}\n\nend",
        words.trim_end(),
        "a line\n> ".repeat(1_000)
    );
    let document = reply(&written);
    assert!(document.rows().len() > 5);
    assert_eq!(
        copy(&document, "some", "end"),
        written.replace("line\n> \n", "line\n")
    );
    let part = copy(&document, "words", "end");
    assert!(
        written.replace("line\n> \n", "line\n").ends_with(&part),
        "{part}"
    );

    let line = "x".repeat(5_000);
    let mut chat = Chat::default();
    chat.prompt("Go");
    let id = chat.plan("edit");
    let (old, new) = ("a\nb".to_owned(), format!("a\n{line}\nc"));
    let arguments = json!({ "path": "a.rs", "old_text": old, "new_text": new });
    chat.ask(&id, "Edit a.rs", arguments, "Why");
    let document = Document::new(&chat.state);
    let copied = copy(&document, "a.rs", "c");
    assert!(
        copied.ends_with(&format!("```diff\n a\n-b\n+{line}\n+c\n```")),
        "{copied}"
    );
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
            Place::new(&rows[row], at)
        };
        let start = place(&mut random);
        let mut selection = Selection::new(&document, start, Unit::Character).unwrap();
        selection.extend(place(&mut random));
        let Some(selected) = selection.resolve(&document) else {
            continue;
        };
        let copied = selected.copy(&document);
        // Every letter that was selected is visible again.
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
                    images: Vec::new(),
                    recordings: Vec::new(),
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
