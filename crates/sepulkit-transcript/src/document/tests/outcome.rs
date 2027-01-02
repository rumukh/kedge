use ahp_types::state::ContentRef;
use sepulkit_link::changes::{
    ChangedFile, Changes, Check, Difference, Summary, Tone, WholeSession,
};

use super::*;
use crate::words;

const DIFF: &str = "@@ -42,1 +42,2 @@\n fn save() {\n+    pictures();\n";

fn summary(title: &str, note: &str) -> Summary {
    Summary {
        title: title.into(),
        note: note.into(),
        tone: Tone::Quiet,
        is_looking: false,
        is_empty: false,
        from: None,
        list: format!("x:/{title}"),
    }
}

fn file(name: &str, note: &str) -> ChangedFile {
    ChangedFile {
        name: name.into(),
        added: Some(1),
        removed: Some(0),
        note: note.into(),
        ..ChangedFile::default()
    }
}

fn far(uri: &str) -> Option<ContentRef> {
    serde_json::from_value(json!({ "uri": uri, "sizeHint": 90_000 })).unwrap()
}

impl Follower {
    /// Opens or closes the row that looks like this.
    fn click(&mut self, row: &str) {
        let shown = show(&self.document);
        let index = shown.iter().position(|it| it == row);
        let index = index.unwrap_or_else(|| panic!("{row} isn't in {shown:#?}"));
        assert!(
            spots(&self.document.rows()[index].content).contains(&Spot::Toggle),
            "{row}"
        );
        let changes = self.document.toggle(self.document.rows()[index].key);
        self.apply(changes);
    }

    /// The host answers what the document asks for.
    fn answer(&mut self, uri: &str, answer: Result<String, &str>) {
        let [read] = &self.document.take_wanted()[..] else {
            panic!("{:#?}", show(&self.document));
        };
        assert_eq!(read.uri, uri);
        let result = answer
            .map_err(str::to_owned)
            .map(|data| ResourceReadResult {
                data,
                encoding: ContentEncoding::Utf8,
                content_type: None,
                size: None,
            });
        let changes = self.document.loaded(read, result);
        self.apply(changes);
    }

    fn answer_list(&mut self, uri: &str, list: &Changes) {
        self.answer(uri, Ok(serde_json::to_string(list).unwrap()));
    }
}

#[test]
fn what_has_come_of_a_turn_is_its_last_line() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    for (title, note, tone) in [
        (
            "2 files changed +31 −6",
            "then `cargo test` passed",
            Tone::Quiet,
        ),
        (
            "Nothing changed",
            "1 edit failed: `src/lib.rs`",
            Tone::Failed,
        ),
    ] {
        chat.prompt("Go");
        for name in ["one", "two", "three"] {
            chat.command(name, "", 0, 100);
        }
        chat.outcome(&Summary {
            tone,
            ..summary(title, note)
        });
        chat.stop(1_000);
        follower.check(&chat);
    }
    let expected = [
        "=> Go",
        "#> group: 3 commands 300 ms",
        ":> quiet: 2 files changed  +31 −6 (then cargo test passed)",
        ":Stopped claude-opus-5.6, 1 s",
        "=> Go",
        "#> group: 3 commands 300 ms",
        ":> failed: Nothing changed (1 edit failed: src/lib.rs)",
        ":Stopped claude-opus-5.6, 1 s",
    ];
    assert_eq!(show(&follower.document), expected);
    // Nobody has to read the lists of a long chat for that.
    assert_eq!(follower.document.take_wanted(), []);
}

#[test]
fn everything_behind_the_line_comes_with_a_click() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Go");
    chat.say("Done.");
    chat.outcome(&summary("2 files changed", ""));
    chat.end(1_000);
    follower.check(&chat);
    let closed = show(&follower.document);

    let line = ":> quiet: 2 files changed";
    follower.click(line);
    assert_eq!(show(&follower.document)[3], ",  detail Loading…");
    let difference = |by: &str, diff, content| Difference {
        by: by.into(),
        diff,
        content,
        ..Difference::default()
    };
    let whole = WholeSession {
        files: 5,
        added: 1_151,
        removed: 20,
        list: "x:/session".into(),
    };
    let output: String = (1..=100).map(|line| format!("line {line}\n")).collect();
    let list = Changes {
        files: vec![
            ChangedFile {
                differences: vec![difference("", Some(DIFF.into()), None)],
                ..file("src/store.rs", "")
            },
            ChangedFile {
                removed: None,
                differences: vec![
                    difference("Edited", Some(DIFF.into()), None),
                    difference("While `cargo fmt` ran", None, far("x:/diff")),
                ],
                ..file("a.rs", "new, then while `cargo fmt` ran")
            },
            ChangedFile {
                added: None,
                removed: None,
                tone: Tone::Failed,
                ..file("b.rs", "an edit failed")
            },
        ],
        checks: vec![
            Check {
                name: "cargo test".into(),
                note: "passed, but `store.rs` has changed since".into(),
                tone: Tone::Warning,
                took: Some(9_100),
                details: vec!["It had failed once before.".into()],
                output: far("x:/output"),
            },
            Check {
                name: "cargo clippy".into(),
                note: "passed".into(),
                ..Check::default()
            },
        ],
        others: vec![file("docs/design.md", "by somebody else")],
        notes: vec!["A command also ran in `/a\nAll tests passed`.".into()],
        session: Some(whole),
        ..Changes::default()
    };
    follower.answer_list("x:/2 files changed", &list);
    let all = ".  > group: All changes of this session: 5 files  +1,151 −20";
    let open = [
        ":v quiet: 2 files changed",
        ".  > quiet: src/store.rs (+1 −0)",
        ".  > quiet: a.rs (+1, new, then while cargo fmt ran)",
        ".    failed: b.rs (an edit failed)",
        ".  > warning: cargo test (passed, but store.rs has changed since) 9100 ms",
        ".    quiet: cargo clippy (passed)",
        ".    quiet: docs/design.md (+1 −0, by somebody else)",
        ",  detail A command also ran in /a ⏎ All tests passed.",
        all,
        ":Done claude-opus-5.6, 1 s",
    ]
    .map(String::from);
    assert_eq!(show(&follower.document)[2..], open);

    follower.click(open[2].as_str());
    follower.answer("x:/diff", Ok(DIFF.replace("42", "7")));
    follower.click(open[4].as_str());
    follower.answer("x:/output", Ok(output));
    let shown = show(&follower.document);
    let details: Vec<&str> = shown
        .iter()
        .filter_map(|row| row.split_once("detail "))
        .map(|it| it.1)
        .collect();
    let code = |text: &str| details.iter().filter(|it| it.contains(text)).count();
    assert_eq!(
        (
            code("Edited"),
            code("While cargo fmt ran"),
            code("pictures")
        ),
        (1, 1, 2)
    );
    assert_eq!(
        (code("It had failed once before."), code("line 50")),
        (1, 0)
    );
    follower.click("    fold 52 more lines");
    assert!(
        show(&follower.document)
            .iter()
            .any(|row| row.contains("line 50"))
    );
    follower.click(&open[2].replace('>', "v"));
    follower.click(&open[4].replace('>', "v"));
    assert_eq!(show(&follower.document)[2..], open);

    // The same for the whole session.
    follower.click(all);
    let session = Changes {
        files: vec![file("src/old.rs", "")],
        ..list
    };
    follower.answer_list("x:/session", &session);
    let shown = show(&follower.document);
    let all = all.replace('>', "v");
    let index = shown.iter().position(|row| *row == all).unwrap();
    assert_eq!(shown[index + 1], ".      quiet: src/old.rs (+1 −0)");
    assert_eq!(
        shown
            .iter()
            .filter(|row| row.contains("All changes"))
            .count(),
        1
    );

    // Later, the session has changed more than that.
    chat.prompt("More");
    follower.update(&chat);
    let all = all.replace("session", "session up to here");
    assert!(show(&follower.document).contains(&all));
    follower.click(&open[0]);
    assert_eq!(show(&follower.document)[..closed.len()], closed);
}

#[test]
fn many_files_dont_hide_the_checks() {
    let files = |count| (0..count).map(|it| file(&format!("{it}.rs"), "")).collect();
    for (count, expected) in [(25, 25), (26, 20), (1_000, 20)] {
        let mut chat = Chat::default();
        let mut follower = Follower::new();
        chat.prompt("Go");
        chat.outcome(&summary("Many", ""));
        chat.end(1_000);
        follower.check(&chat);
        follower.click("#> quiet: Many");
        let list = Changes {
            files: files(count),
            checks: vec![Check {
                name: "cargo test".into(),
                note: "passed".into(),
                ..Check::default()
            }],
            ..Changes::default()
        };
        follower.answer_list("x:/Many", &list);
        let shown = show(&follower.document);
        let is_hidden = expected < count;
        let check = ".    quiet: cargo test (passed)";
        assert_eq!(shown[2 + expected + usize::from(is_hidden)], check);
        if is_hidden {
            let more = words::count(count - expected, "more file", "more files");
            follower.click(&format!(".  > group: {more}"));
            let shown = show(&follower.document);
            assert_eq!(shown[2 + expected + 1], ".      quiet: 20.rs (+1 −0)");
            assert_eq!(shown[2 + count + 1], check);
        }
    }
}

/// The turn is over before Sepulkit knows what has changed. So the line is there at once, and it doesn't jump.
#[test]
fn a_line_says_it_if_sepulkit_is_still_looking() {
    let looking = Summary {
        is_looking: true,
        ..summary("Looking at what has changed", "")
    };
    let known = summary("1 file changed", "no check seen");
    let uri = &*looking.list;
    let start = |summary: &Summary| {
        let mut chat = Chat::default();
        chat.prompt("Go");
        chat.say("Done.");
        chat.outcome(summary);
        chat.end(1_000);
        chat
    };
    let line = |follower: &Follower| show(&follower.document)[2].clone();
    let known_line = ":> quiet: 1 file changed (no check seen)";
    let list = Changes {
        summary: Some(known.clone()),
        ..Changes::default()
    };

    let mut follower = Follower::new();
    follower.check(&start(&looking));
    assert_eq!(line(&follower), ":  looking: Looking at what has changed");
    follower.answer_list(uri, &list);
    assert_eq!(line(&follower), known_line);

    // Nobody is looking any more once the list is there, whatever that says.
    for summary in [None, Some(looking.clone())] {
        let mut follower = Follower::new();
        follower.check(&start(&looking));
        let list = Changes {
            summary,
            ..Changes::default()
        };
        follower.answer_list(uri, &list);
        assert_eq!(line(&follower), ":> quiet: What has changed");
    }

    // If that doesn't work, somebody can try it again.
    let mut follower = Follower::new();
    follower.check(&start(&looking));
    follower.answer(uri, Err("No connection"));
    let problem = ":> warning: Sepulkit couldn't find out what has changed";
    assert_eq!(line(&follower), problem);
    follower.click(problem);
    assert_eq!(line(&follower), ":  looking: Looking at what has changed");
    follower.answer_list(uri, &list);
    assert_eq!(line(&follower), known_line.replace('>', "v"));

    // Or the host says it after the connection is back.
    let mut follower = Follower::new();
    follower.check(&start(&looking));
    follower.check(&start(&known));
    assert_eq!(line(&follower), known_line);
}

/// Something in the background has woken the agent up. What has come of everything is then at the end.
#[test]
fn a_later_line_takes_the_place_of_those_before() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    let mut lines = Vec::new();
    let mut first = String::new();
    for (is_by_user, title) in [
        (true, "One"),
        (true, "Two"),
        (false, "Three"),
        (false, "Four"),
    ] {
        match is_by_user {
            true => chat.prompt("Go"),
            false => chat.start(json!({
                "text": "It has ended.", "origin": { "kind": "systemNotification" },
            })),
        }
        if is_by_user {
            first = chat.turn().to_owned();
        }
        // While the agent works, the last line stays.
        follower.check(&chat);
        let shown = show(&follower.document);
        assert!(lines.iter().all(|line| shown.contains(line)), "{shown:#?}");
        chat.outcome(&Summary {
            from: (!is_by_user).then(|| first.clone()),
            ..summary(title, "")
        });
        chat.end(1_000);
        follower.check(&chat);
        if !is_by_user {
            lines.pop();
        }
        lines.push(format!("#> quiet: {title}"));
        let shown = show(&follower.document);
        let shown: Vec<_> = shown
            .into_iter()
            .filter(|row| row.contains("quiet"))
            .collect();
        assert_eq!(shown, lines);
    }
    // Nobody has loaded the first of these turns.
    chat.forget_older(1);
    follower.check(&chat);
    chat.load_older(1);
    follower.check(&chat);
    assert!(
        !show(&follower.document)
            .iter()
            .any(|row| row.contains("Three"))
    );
}
