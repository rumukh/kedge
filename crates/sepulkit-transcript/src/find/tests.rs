use ahp_types::commands::ContentEncoding;
use serde_json::json;

use super::*;
use crate::{
    document::Document,
    drawings::{Painter, Subject, make},
    random::{Random, Talk},
    sample::Chat,
};

/// An index that follows a chat, and what somebody sees of that.
#[derive(Default)]
struct Reader {
    document: Document,
    index: Index,
}

impl Reader {
    fn new(chat: &Chat) -> Self {
        let mut reader = Self::default();
        reader.update(chat);
        reader
    }

    fn update(&mut self, chat: &Chat) {
        self.document.update(&chat.state);
        // Not everything at once, as in the app.
        loop {
            let copies = self.document.copies(3);
            let has_more = copies.has_more;
            self.index.take(copies);
            while !self.index.work(|| true) {}
            if !has_more {
                return;
            }
        }
    }

    fn find(&self, text: &str) -> Vec<Hit> {
        let query = Query::new(text).unwrap();
        self.index.find(&query, None, || false).unwrap().hits
    }

    /// The texts with a hit, as they are in the index.
    fn texts(&self, text: &str) -> Vec<&str> {
        let query = Query::new(text).unwrap();
        let mut texts = Vec::new();
        for part in self.index.turns.iter().flat_map(|turn| &turn.parts) {
            let plain = part.text.plain.text();
            part.text.find(&query, |_, at, _| {
                let start = plain[..at].rfind('\n').map_or(0, |end| end + 1);
                texts.push(plain[start..].lines().next().unwrap());
            });
        }
        texts
    }

    /// What's around each hit, after everything that hides it was opened. It's closed again after that.
    fn show(&mut self, text: &str) -> Vec<String> {
        let query = Query::new(text).unwrap();
        let before = keys(&self.document);
        let shown = self.find(text).into_iter().map(|hit| {
            let is_it = |content: &Content| query.is_at(content, &hit.at);
            let mut opened = Vec::new();
            while self.document.uncover(hit.key, &mut opened, is_it).is_some() {}
            let row = self.document.find(hit.key);
            let row = row.unwrap_or_else(|| panic!("{hit:?} isn't there"));
            let content = self.document.rows()[row].content.clone();
            assert!(is_it(&content), "{hit:?} is something else: {content:?}");
            assert!(query.places(&content, 10_000).contains(&hit.at));
            let is_open = if opened.is_empty() { "" } else { "+" };
            while self.document.cover(&mut opened).is_some() {}
            assert_eq!(keys(&self.document), before);
            let texts = select::texts(&content);
            let (start, text) = texts
                .iter()
                .rfind(|(start, _)| *start <= hit.at.start)
                .unwrap();
            let text = text.text();
            let (from, to) = (hit.at.start - start, hit.at.end - start);
            let line = text[..from].rfind('\n').map_or(0, |end| end + 1);
            let end = text[to..].find('\n').map_or(text.len(), |end| to + end);
            let (before, after) = (&text[line..from], &text[to..end]);
            format!("{is_open}{before}[{}]{after}", &text[from..to])
        });
        shown.collect()
    }
}

fn keys(document: &Document) -> Vec<Key> {
    document.rows().iter().map(|row| row.key).collect()
}

#[test]
fn everything_that_people_read_is_found() {
    let mut chat = Chat::default();
    chat.prompt("Find the pearl");
    let thought = chat.think("Where could a pearl be?");
    chat.thought(&thought, "", Some(6_000));
    chat.command("cat sea.txt", "one shell\none pearl\n", 0, 100);
    chat.read("notes/pearl.md", "Nothing.\nPearls are round.");
    chat.edit("sea.txt", "@@ -1,2 +1,1 @@\n one shell\n-one pearl\n");
    chat.edit_all(&[
        ("bay.txt", "@@ -1,1 +1,1 @@\n-no shell\n+a shell\n", 1, 1),
        (
            "river.txt",
            "@@ -1,1 +1,1 @@\n-a stone\n+a river pearl\n",
            1,
            1,
        ),
    ]);
    chat.note("The pearl is gone.", json!({ "kind": "other" }));
    let end = "This has ended: `dive`\nstill no pearl";
    chat.note(end, json!({ "kind": "background" }));
    chat.say(
        "# The Pearl\n\nIt's a **pea**rl, see `pearl()`:\n\n- a pearl\n\n```\nlet pearl;\n```\n\n\
         | what | pearl |\n|---|---|\n| a | my pearl |\n",
    );
    chat.fail("connection", "No pearl");
    let mut reader = Reader::new(&chat);
    let expected = [
        "Find the [pearl]",
        "+Where could a [pearl] be?",
        "+one [pearl]",
        "+Read notes/[pearl].md",
        "+[Pearl]s are round.",
        "+one [pearl]",
        "+a river [pearl]",
        "The [pearl] is gone.",
        "+still no [pearl]",
        "The [Pearl]",
        "It's a [pearl], see pearl():",
        "It's a pearl, see [pearl]():",
        "a [pearl]",
        "let [pearl];",
        "[pearl]",
        "my [pearl]",
        "No [pearl]",
    ];
    assert_eq!(reader.show("pearl"), expected);
    assert_eq!(reader.show("PEARL"), expected);
    assert_eq!(reader.show("dive"), ["This has ended: [dive]"]);
    // These only say what's in there.
    for text in ["reads", "Thought for", "Working"] {
        assert_eq!(reader.show(text), [""; 0], "{text}");
    }
}

#[test]
fn letters_are_the_same_whether_they_are_large_or_small() {
    let mut chat = Chat::default();
    chat.prompt("Ёлка, ВСЁ и всё. ΟΔΟΣ, οδος. İstanbul, STRASSE, Straße, ÉTÉ.");
    let mut reader = Reader::new(&chat);
    for (text, count) in [
        ("елка", 1),
        ("ЁЛКА", 1),
        ("все", 2),
        ("ВСЁ", 2),
        ("οδος", 2),
        ("İstanbul", 1),
        ("straße", 1),
        ("strasse", 1),
        ("été", 1),
        (" ", 9),
    ] {
        let hits = reader.show(text);
        assert_eq!(hits.len(), count, "{text}: {hits:?}");
    }
    assert_eq!(Query::new(""), None);
}

/// Nobody has these characters on a keyboard, but models use them.
#[test]
fn people_find_what_they_can_type() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    chat.say(
        "It doesn’t work — “really”, it’s non‑empty.\n\nThe\u{a0}“first” of 10\u{202f}000 lines\n\
         ends here. K: 5\u{212a}, ends",
    );
    chat.command("run", "It doesn’t end\nhere.", 0, 100);
    let mut reader = Reader::new(&chat);
    for (text, expected) in [
        (
            "doesn't",
            vec![
                "It [doesn’t] work — “really”, it’s non‑empty.",
                "+It [doesn’t] end",
            ],
        ),
        (
            "DOESN’T W",
            vec!["It [doesn’t w]ork — “really”, it’s non‑empty."],
        ),
        (
            "- \"really\", it's",
            vec!["It doesn’t work [— “really”, it’s] non‑empty."],
        ),
        (
            "non-empty.",
            vec!["It doesn’t work — “really”, it’s [non‑empty.]"],
        ),
        ("the \"", vec!["[The\u{a0}“]first” of 10\u{202f}000 lines"]),
        ("10 000", vec!["The\u{a0}“first” of [10\u{202f}000] lines"]),
        // The place after that is the right one, too.
        ("5k, e", vec!["ends here. K: [5\u{212a}, e]nds"]),
        // The end of a line is a space.
        (
            "lines ends",
            vec!["The\u{a0}“first” of 10\u{202f}000 [lines\nends] here. K: 5\u{212a}, ends"],
        ),
        ("end here", vec!["+It doesn’t [end\nhere]."]),
        // But nothing goes from one text to the next one.
        ("empty. the", vec![]),
    ] {
        assert_eq!(reader.show(text), expected, "{text}");
    }
}

/// The title of a call says what it's about, and so does what's in it.
#[test]
fn what_a_title_says_counts_once() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    chat.command("cargo test", "ok", 0, 100);
    chat.read("src/cache.rs", "fn new() {}");
    let long = format!("cd {}; cargo build", "deep/".repeat(20));
    chat.command(&long, "ok", 0, 100);
    chat.command("cargo fmt\ncargo clippy\ncargo fmt --check", "ok", 0, 100);
    let id = chat.plan("grep");
    let arguments = json!({ "pattern": "cargo doc", "path": "docs" });
    chat.run(&id, "Search for cargo doc", arguments);
    let mut reader = Reader::new(&chat);
    let expected = [
        "+Run [cargo] test".to_owned(),
        // The end of such a long title usually isn't visible.
        format!("+{}; [cargo] build", long.split_once(';').unwrap().0),
        "+Run [cargo] fmt cargo clippy cargo fmt --check".to_owned(),
    ];
    let hits = reader.show("cargo");
    assert_eq!(hits[..2], expected[..2]);
    assert!(hits[2].starts_with("+Run [cargo] fmt"), "{hits:#?}");
    assert_eq!(reader.show("cargo doc"), ["Search for [cargo doc]"]);
    assert_eq!(reader.show("cache.rs"), ["+Read src/[cache.rs]"]);
    // Only the rest of it says these.
    assert_eq!(reader.show("clippy").len(), 1);
    assert_eq!(reader.show("docs"), ["+path: [docs]"]);
}

#[test]
fn a_long_output_and_a_long_prompt_open_where_something_is() {
    let lines = |name: &str, count: usize| {
        let lines = (0..count).map(|line| format!("{name} {line}."));
        lines.collect::<Vec<String>>().join("\n")
    };
    let mut chat = Chat::default();
    chat.prompt(&lines("word", 40));
    chat.command("run", &lines("line", 200), 0, 100);
    chat.end(200);
    // Of this one, only the first line is visible.
    let end = "This has ended: `run`\nlast 1.\nlast 2.";
    chat.start(json!({ "text": end, "origin": { "kind": "systemNotification" } }));
    let mut reader = Reader::new(&chat);
    assert_eq!(reader.show("last 2."), ["+[last 2.]"]);
    assert_eq!(reader.show("word 3."), ["[word 3.]"]);
    assert_eq!(reader.show("word 33."), ["+[word 33.]"]);
    for line in ["line 3.", "line 100.", "line 190."] {
        assert_eq!(reader.show(line), [format!("+[{line}]")]);
    }
}

/// What's large isn't in the state of the chat, so somebody has to load it.
#[test]
fn large_outputs_are_found_when_they_are_there() {
    let result = |text: &str, size: Option<i64>| ResourceReadResult {
        data: text.into(),
        encoding: ContentEncoding::Utf8,
        content_type: None,
        size,
    };
    let mut chat = Chat::default();
    chat.prompt("Go");
    for (uri, size) in [("x:/1", 5_000), ("x:/2", 3_000_000), ("x:/1", 5_000)] {
        let id = chat.plan("shell");
        chat.run(&id, "Run it", json!({ "command": "it" }));
        chat.finish_large(&id, uri, size);
    }
    let mut reader = Reader::new(&chat);
    // This only says that it isn't there.
    assert_eq!(reader.texts("loading"), [""; 0]);
    let wanted = reader.index.take_wanted();
    let uris: Vec<&str> = wanted.iter().map(|read| &*read.uri).collect();
    assert_eq!(uris, ["x:/1", "x:/2"]);
    reader.index.loaded(&wanted[0], result("One pearl.", None));
    assert!(reader.index.work(|| false));
    assert_eq!(reader.texts("pearl"), ["one pearl."; 2]);

    // Of a very long one, only the start and the end can be seen.
    let start = "a\n".repeat(100_000);
    reader
        .index
        .loaded(&wanted[1], result(&start, Some(3_000_000)));
    let more = reader.index.take_wanted();
    assert_eq!((&*more[0].uri, more[0].position), ("x:/2", Some(2_800_000)));
    assert!(reader.index.work(|| false));
    reader
        .index
        .loaded(&more[0], result("The last pearl.", Some(3_000_000)));
    assert!(reader.index.work(|| false));
    assert_eq!(
        reader.texts("pearl"),
        [
            "one pearl.",
            " [2.6 mb aren't shown here] the last pearl.",
            "one pearl."
        ]
    );

    // Nobody has to load it again when something else changes.
    chat.say("Done.");
    reader.update(&chat);
    assert_eq!(reader.index.take_wanted(), []);
    assert_eq!(reader.texts("pearl").len(), 3);
}

/// Whoever looks at a drawing doesn't read the code that it was made of. But if there's no text in it,
/// that's all there is.
#[test]
fn what_extensions_draw_is_found_as_it_is() {
    let text = |value: &str| json!({ "kind": "text", "value": value }).to_string();
    let circle = json!({
        "kind": "drawing", "width": 90, "height": 90, "label": "A chart",
        "shapes": [{ "kind": "circle", "x": 9, "y": 9, "radius": 9, "fill": "accent" }],
    });
    let mut chat = Chat::default();
    chat.prompt("Go");
    chat.show(
        "charts.costs",
        json!({ "kind": "text", "value": "Costs of a pearl" }),
    );
    chat.say("```csv\npearl,1\n```\n\nOne pearl.\n\n```csv\npearl,2\n```\n\n```csv\nsea,3\n```\n");
    let mut reader = Reader::default();
    let painter = Painter {
        extension: "charts".into(),
        version: 1,
    };
    let painters = [("csv".to_owned(), painter)].into_iter().collect();
    reader.document.set_painters(Some(painters));
    reader.update(&chat);
    let code = ["[pearl],1", "One [pearl].", "[pearl],2"];
    assert_eq!(reader.show("pearl"), code);

    for order in reader.document.see(0..100) {
        let tree = match (order.code(), &*order.subject) {
            (Some((_, "pearl,1")), _) => text("A pearl as a bar"),
            (Some((_, "pearl,2")), _) => circle.to_string(),
            (Some(_), _) => text("Nothing"),
            (None, Subject::Details(json)) => json.clone(),
            (None, _) => unreachable!(),
        };
        reader.document.drawn(&order, make(&order.subject, &tree));
    }
    reader.update(&chat);
    let drawn = [
        "Costs of a [pearl]",
        "A [pearl] as a bar",
        "One [pearl].",
        "+[pearl],2",
    ];
    assert_eq!(reader.show("pearl"), drawn);
    assert_eq!(reader.show("sea"), [""; 0]);
}

#[test]
fn a_search_goes_from_hit_to_hit() {
    let mut chat = Chat::default();
    for word in ["alpha", "beta", "alphabet", "gamma"] {
        chat.prompt(word);
        chat.end(100);
    }
    let reader = Reader::new(&chat);
    let key = |row: usize| (reader.document.rows()[row].key, 0);
    let find = |search: &mut Search, text: &str| {
        search.set_text(text);
        let query = search.query().unwrap().clone();
        let found = reader.index.find(&query, search.from(), || false);
        search.take(&query, found.unwrap(), false)
    };
    let number = |search: &Search| search.count().unwrap().0;

    // It starts with the first one after the place where the user is, or the last one before it.
    let place = reader.document.prompts().nth(1).unwrap();
    let mut search = Search::default();
    search.start_at(Some(key(place)));
    assert!(find(&mut search, "alpha"));
    assert_eq!(search.count(), Some((2, 2, false)));
    assert!(find(&mut search, "a"));
    assert_eq!(number(&search), 3);
    let last = reader.document.prompts().nth(3).unwrap();
    let mut late = Search::default();
    late.start_at(Some(key(last)));
    assert!(find(&mut late, "beta"));
    assert_eq!(late.count(), Some((1, 1, false)));

    // After the last one comes the first one.
    assert!(find(&mut search, "alpha"));
    assert!(search.step(true));
    assert_eq!(number(&search), 1);
    assert!(search.step(false));
    assert_eq!(number(&search), 2);
    // From here on, it goes on with what's typed next.
    assert!(search.step(true));
    assert!(find(&mut search, "alph"));
    assert_eq!(number(&search), 1);

    assert!(!find(&mut search, "delta"));
    assert_eq!(search.count(), Some((0, 0, false)));
    assert!(!search.step(true));

    // Somebody types faster than anything is found.
    let mut search = Search::default();
    search.set_text("a");
    search.step(true);
    search.step(true);
    let query = search.query().unwrap().clone();
    let found = reader.index.find(&query, search.from(), || false);
    assert!(search.take(&query, found.clone().unwrap(), false));
    assert_eq!(number(&search), 3);
    // That's about something else by now.
    search.set_text("b");
    assert!(!search.take(&query, found.unwrap(), false));
    assert_eq!(search.count(), None);
    assert_eq!(reader.index.find(&query, None, || true), None);
}

/// Whoever looks for the same text once more has seen the hit where they are.
#[test]
fn a_search_goes_on_from_where_the_last_one_ended() {
    let mut chat = Chat::default();
    for word in ["pearl", "sea", "pearl", "pearl", "sea"] {
        chat.prompt(word);
        chat.end(100);
    }
    let reader = Reader::new(&chat);
    let prompts: Vec<usize> = reader.document.prompts().collect();
    let query = Query::new("pearl").unwrap();
    for (prompt, before, next) in [(0, 3, 2), (1, 1, 2), (2, 1, 3), (3, 2, 1), (4, 3, 3)] {
        let key = reader.document.rows()[prompts[prompt]].key;
        for (is_next, number) in [(false, before), (true, next)] {
            let mut search = Search::default();
            search.set_text("pearl");
            search.start_at(Some((key, 0)));
            search.leave_start(is_next);
            let found = reader.index.find(&query, search.from(), || false);
            assert!(search.take(&query, found.unwrap(), false));
            assert_eq!(
                search.count(),
                Some((number, 3, false)),
                "{prompt} {is_next}"
            );
        }
    }
}

/// Six turns with a hit in each of them, but only the last two are loaded.
fn pearls() -> (Chat, Reader) {
    let mut chat = Chat::default();
    for turn in 0..6 {
        chat.prompt(&format!("Question {turn}"));
        chat.say("Here's a pearl.");
        chat.end(100);
    }
    chat.forget_older(2);
    let reader = Reader::new(&chat);
    (chat, reader)
}

fn look(reader: &Reader, search: &mut Search, is_looking: bool) -> bool {
    let query = Query::new("pearl").unwrap();
    search.set_text("pearl");
    let found = reader.index.find(&query, search.from(), || false);
    search.take(&query, found.unwrap(), is_looking)
}

#[test]
fn a_hit_stays_the_current_one_when_others_come() {
    let (mut chat, mut reader) = pearls();
    let mut search = Search::default();
    assert!(look(&reader, &mut search, true));
    search.step(true);
    assert_eq!(search.count(), Some((2, 2, false)));

    chat.load_older(10);
    reader.update(&chat);
    assert!(!look(&reader, &mut search, false));
    assert_eq!(search.count(), Some((6, 6, false)));
    chat.prompt("And a pearl of mine");
    reader.update(&chat);
    assert!(!look(&reader, &mut search, false));
    assert_eq!(search.count(), Some((6, 7, false)));
}

/// The first hit that's known isn't the first one yet. So nobody gets from there to the last one.
#[test]
fn whoever_goes_up_waits_for_older_hits() {
    let (mut chat, mut reader) = pearls();
    let mut search = Search::default();
    assert!(look(&reader, &mut search, true));
    assert_eq!(search.count(), Some((1, 2, false)));
    // It doesn't matter how often they press the key while they wait.
    assert!(!search.step(false));
    assert!(!search.step(false));
    assert_eq!(search.count(), Some((0, 2, false)));
    assert!(!look(&reader, &mut search, true));
    chat.load_older(2);
    reader.update(&chat);
    assert!(look(&reader, &mut search, true));
    assert_eq!(search.count(), Some((2, 4, false)));

    // They can go the other way instead.
    assert!(search.step(false));
    assert!(!search.step(false));
    assert!(search.step(true));
    assert_eq!(search.count(), Some((2, 4, false)));
    assert!(search.step(false));
    assert!(!search.step(false));
    // Nothing else comes, so the last one is the one before the first one.
    assert!(look(&reader, &mut search, false));
    assert_eq!(search.count(), Some((4, 4, false)));
}

/// It reads the last turns first, so it may find something there before it knows what's near the user.
#[test]
fn nobody_is_led_away_before_their_own_turn_was_read() {
    let (mut chat, _) = pearls();
    chat.load_older(10);
    let mut document = Document::default();
    document.update(&chat.state);
    let place = document.prompts().nth(2).unwrap();
    let mut search = Search::default();
    search.start_at(Some((document.rows()[place].key, 0)));
    let mut reader = Reader {
        document,
        index: Index::default(),
    };
    reader.index.take(reader.document.copies(10));
    for count in 1..4 {
        assert!(!reader.index.work(|| true));
        assert!(!look(&reader, &mut search, true));
        assert_eq!(search.count(), Some((0, count, false)));
        assert!(!search.step(true));
    }
    reader.index.work(|| true);
    assert!(look(&reader, &mut search, true));
    assert_eq!(search.count(), Some((1, 4, false)));
}

#[test]
fn nobody_gets_more_hits_than_anybody_needs() {
    let mut chat = Chat::default();
    for _ in 0..4 {
        chat.prompt("e");
        chat.say(&"e".repeat(40_000));
        chat.end(100);
    }
    let reader = Reader::new(&chat);
    let query = Query::new("e").unwrap();
    let found = reader.index.find(&query, None, || false).unwrap();
    assert!(found.is_cut);
    assert!((MOST_HITS..MOST_HITS + 50_000).contains(&found.hits.len()));
    // Those that are missing are the oldest ones.
    assert_eq!(found.hits.last().unwrap().key.turn(), 4);
}

/// Whatever happens in a chat, whoever has followed it finds the same as somebody who has just come,
/// and everything that's found can be shown.
#[test]
fn an_index_is_right_whatever_happens() {
    for seed in 1..40 {
        let mut random = Random(seed * 7_919);
        let mut chat = Chat::default();
        let mut talk = Talk::default();
        let mut reader = Reader::default();
        for step in 0..120 {
            talk.go_on(&mut chat, &mut random);
            if step % 7 == 0 {
                let row = random.below(reader.document.rows().len().max(1));
                if let Some(key) = reader.document.rows().get(row).map(|row| row.key) {
                    reader.document.toggle(key);
                }
            }
            if step % 5 > 0 {
                continue;
            }
            reader.update(&chat);
            let other = Reader::new(&chat);
            for text in ["e", "s"] {
                assert_eq!(reader.texts(text), other.texts(text), "{seed} {step}");
            }
            for text in ["ls", "some text"] {
                reader.show(text);
            }
        }
    }
}
