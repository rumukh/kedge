use ahp_types::state::ContentRef;
use sepulkit_link::changes::{
    ChangedFile, Changes, Check, Difference, Part, Summary, Tone, Undid, Undo, Undone, WholeSession,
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

const HEADS: [&str; 3] = ["@@ -1 +1 @@", "@@ -42 +42 @@", "@@ -90,0 +91 @@"];

/// A file that the agent has changed at so many places. What's taken back of it are the places with these numbers,
/// each group at once.
fn own(name: &str, places: usize, undone: &[&[usize]]) -> ChangedFile {
    let texts = ["\n-a\n+b\n", "\n-c\n+d\n", "\n+e\n"];
    let places = HEADS.iter().zip(texts).take(places);
    let diff: String = places.map(|(head, text)| format!("{head}{text}")).collect();
    let part = |place: &usize| Part {
        difference: 0,
        head: HEADS[*place].into(),
    };
    let undone: Vec<Undone> = undone
        .iter()
        .enumerate()
        .map(|(id, places)| Undone {
            id: format!("{name} {id}"),
            parts: places.iter().map(part).collect(),
        })
        .collect();
    ChangedFile {
        differences: match diff.is_empty() {
            true => Vec::new(),
            false => vec![Difference {
                diff: Some(diff),
                can_undo: true,
                ..Difference::default()
            }],
        },
        can_undo: true,
        undone,
        ..file(name, "")
    }
}

/// A turn that has changed these files, and its open list.
fn with_list(files: Vec<ChangedFile>) -> (Chat, Follower) {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Go");
    chat.outcome(&summary("Some files changed", ""));
    chat.end(1_000);
    follower.check(&chat);
    follower.click("#> quiet: Some files changed");
    let list = Changes {
        files,
        ..Changes::default()
    };
    follower.answer_list("x:/Some files changed", &list);
    (chat, follower)
}

impl Follower {
    /// The rows from where somebody can take something back.
    fn undos(&self) -> Vec<String> {
        let rows = show(&self.document).into_iter();
        let rows = rows.filter_map(|row| Some(row.split_once("undo")?.1.trim().to_owned()));
        rows.collect()
    }

    /// Presses the button of the one with this number. Returns what the host has to do.
    fn undo(&mut self, number: usize, is_sure: bool) -> Option<undo::Order> {
        let rows = self.document.rows().iter();
        let mut keys = rows
            .filter(|row| matches!(&*row.content, Content::Detail(Detail::Undo(_))))
            .map(|row| row.key);
        let key = keys.nth(number).unwrap();
        let (order, changes) = self.document.undo(key, is_sure);
        self.apply(changes);
        order
    }

    fn undone(&mut self, order: &undo::Order, answer: Result<Undid, &str>) {
        let changes = self.document.undone(order, answer.map_err(Into::into));
        self.apply(changes);
    }
}

#[test]
fn each_change_and_each_file_can_be_taken_back() {
    let binary = ChangedFile {
        undone: vec![Undone {
            id: "whole".into(),
            parts: Vec::new(),
        }],
        can_undo: false,
        ..own("gone.png", 0, &[])
    };
    for (file, expected) in [
        // If there's only one, nobody needs two buttons for it.
        (own("a.rs", 1, &[]), &["[Take back]"][..]),
        (own("a.rs", 1, &[&[0]]), &["Taken back [Put back]"]),
        (
            own("a.rs", 2, &[]),
            &["[Take back both changes]", "[Take back]", "⋯ [Take back]"],
        ),
        (
            own("a.rs", 3, &[]),
            &[
                "[Take back all 3 changes]",
                "[Take back]",
                "⋯ [Take back]",
                "⋯ [Take back]",
            ],
        ),
        (
            own("a.rs", 3, &[&[1]]),
            &[
                "[Take back the other 2 changes]",
                "[Take back]",
                "⋯ Taken back [Put back]",
                "⋯ [Take back]",
            ],
        ),
        (
            own("a.rs", 3, &[&[1], &[0]]),
            &[
                "[Take back the other change]",
                "Taken back [Put back]",
                "⋯ Taken back [Put back]",
                "⋯ [Take back]",
            ],
        ),
        (
            own("a.rs", 2, &[&[1], &[0]]),
            &[
                "Both changes are taken back",
                "Taken back [Put back]",
                "⋯ Taken back [Put back]",
            ],
        ),
        // What has gone together only comes back together.
        (
            own("a.rs", 3, &[&[1], &[0, 2]]),
            &[
                "2 changes are taken back [Put back]",
                "Taken back",
                "⋯ Taken back [Put back]",
                "⋯ Taken back",
            ],
        ),
        (
            own("a.rs", 3, &[&[0, 1, 2]]),
            &[
                "All 3 changes are taken back [Put back]",
                "Taken back",
                "⋯ Taken back",
                "⋯ Taken back",
            ],
        ),
        // Nobody can compare it.
        (own("new.png", 0, &[]), &["[Take back]"]),
        (binary, &["Taken back [Put back]"]),
        // The turn has gone on since, and the agent has changed something else.
        (
            own("a.rs", 1, &[&[]]),
            &["An earlier change is taken back [Put back]", "[Take back]"],
        ),
        (
            own("a.rs", 2, &[&[], &[1]]),
            &[
                "An earlier change is taken back [Put back]",
                "[Take back the other change]",
                "[Take back]",
                "⋯ Taken back [Put back]",
            ],
        ),
    ] {
        let row = format!(".  > quiet: {} (+1 −0)", file.name);
        let (_, mut follower) = with_list(vec![file.clone()]);
        follower.click(&row);
        assert_eq!(follower.undos(), expected, "{file:?}");

        // Whoever may only watch sees the same, without the buttons.
        let changes = follower.document.set_view_only(true);
        follower.apply(changes);
        let without = expected
            .iter()
            .map(|row| row.split('[').next().unwrap().trim());
        let without: Vec<_> = without.filter(|row| !row.is_empty()).collect();
        assert_eq!(follower.undos(), without);
        let boxes = follower
            .document
            .rows()
            .iter()
            .filter(|row| match &*row.content {
                Content::Detail(detail @ Detail::Diff { .. } | detail @ Detail::Undo(_)) => {
                    detail.goes_on() == Some(false)
                }
                _ => false,
            });
        assert_eq!(boxes.count(), file.differences.len());
        if !without.is_empty() {
            assert_eq!(follower.undo(0, false), None);
        }
        let changes = follower.document.set_view_only(false);
        follower.apply(changes);
        assert_eq!(follower.undos(), expected);
    }
}

#[test]
fn what_somebody_else_has_done_stays() {
    let others = |by: &str| Difference {
        by: by.into(),
        diff: Some(format!("{}\n-x\n+y\n", HEADS[1])),
        ..Difference::default()
    };
    let mut file = own("a.rs", 1, &[]);
    file.differences.insert(0, others("By somebody else"));
    let (_, mut follower) = with_list(vec![file]);
    follower.click(".  > quiet: a.rs (+1 −0)");
    assert_eq!(follower.undos(), ["[Take back]"]);
    let order = follower.undo(0, false).unwrap();
    let wanted = order.params("x:/session".into());
    let part = Part {
        difference: 1,
        head: HEADS[0].into(),
    };
    assert_eq!((wanted.part, wanted.is_sure), (Some(part), false));

    // It's still on its way, so nobody knows how many there are.
    let mut file = own("a.rs", 1, &[]);
    file.differences.push(Difference {
        content: far("x:/rest"),
        can_undo: true,
        ..Difference::default()
    });
    let (_, mut follower) = with_list(vec![file]);
    follower.click(".  > quiet: a.rs (+1 −0)");
    assert_eq!(follower.undos(), ["[Take back all changes]", "[Take back]"]);
    follower.answer("x:/rest", Ok(format!("{}\n-x\n+y\n", HEADS[1])));
    assert_eq!(
        follower.undos(),
        ["[Take back both changes]", "[Take back]", "⋯ [Take back]"]
    );
    assert_eq!(
        follower
            .undo(2, false)
            .unwrap()
            .undo
            .part
            .unwrap()
            .difference,
        1
    );
}

/// From the click until the list says it.
#[test]
fn taking_something_back_has_an_answer() {
    let (mut chat, mut follower) = with_list(vec![own("a.rs", 2, &[]), own("b.rs", 1, &[])]);
    follower.click(".  > quiet: a.rs (+1 −0)");
    let order = follower.undo(1, false).unwrap();
    let wanted = order.params("x:/session".into());
    let expected = Undo {
        channel: "x:/session".into(),
        turn: Some(chat.turn().to_owned()),
        file: "a.rs".into(),
        part: Some(Part {
            difference: 0,
            head: HEADS[0].into(),
        }),
        ..Undo::default()
    };
    assert_eq!(wanted, expected);
    assert_eq!(follower.undos()[1], "[Take back] UnderWay");
    assert_eq!(
        follower.undo(1, false),
        None,
        "a second click changes nothing"
    );

    // Not without the user, if it isn't certain that it was the agent.
    let asks = || Undid::Asks {
        text: "It has changed while `cargo fmt` ran.".into(),
    };
    let question = "[Take back] Asks It has changed while cargo fmt ran.";
    follower.undone(&order, Ok(asks()));
    assert_eq!(follower.undos()[1], question);
    assert_eq!(
        follower.undo(1, false),
        None,
        "the same key twice isn't a yes"
    );
    let changes = follower.document.leave(order.key);
    follower.apply(changes);
    assert_eq!(follower.undos()[1], "[Take back]");
    let order = follower.undo(1, false).unwrap();
    follower.undone(&order, Ok(asks()));
    let order = follower.undo(1, true).unwrap();
    assert!(order.params(String::new()).is_sure);

    let stopped = Undid::Stopped {
        text: "Somebody has changed `a.rs` in line 1 since.".into(),
        lines: Some([1, 1]),
    };
    follower.undone(&order, Ok(stopped));
    let stopped = "[Take back] Stopped Somebody has changed a.rs in line 1 since.";
    assert_eq!(follower.undos()[1], stopped);
    let order = follower.undo(1, false).unwrap();
    follower.undone(&order, Err("There's no connection."));
    assert_eq!(
        follower.undos()[1],
        "[Take back] Stopped There's no connection."
    );

    // The chat says that there's a new list. Until that has come, the old one stays, but its buttons don't count any more.
    let order = follower.undo(1, false).unwrap();
    let keys = |follower: &Follower| -> Vec<Key> {
        let rows = follower.document.rows().iter();
        rows.map(|row| row.key).collect()
    };
    let before = keys(&follower);
    let new = Summary {
        list: "x:/Some files changed?1".into(),
        ..summary("Some files changed", "a part of `a.rs` was taken back")
    };
    let list = Changes {
        summary: Some(new.clone()),
        files: vec![own("a.rs", 2, &[&[0]]), own("b.rs", 1, &[])],
        ..Changes::default()
    };
    assert!(new.clone().put_into(&mut chat.state));
    follower.update(&chat);
    assert_eq!(follower.undos()[1], "[Take back] Old UnderWay");
    let done = Undid::Done {
        text: "Took back one change in `a.rs`.".into(),
        list: Some(new.list.clone()),
    };
    follower.undone(&order, Ok(done));
    assert_eq!(
        follower.undos()[1],
        "[Take back] Old Done Took back one change in a.rs."
    );
    for number in 0..follower.undos().len() {
        assert_eq!(follower.undo(number, false), None);
    }
    follower.answer_list(&new.list, &list);
    assert_eq!(follower.document.take_wanted(), []);
    assert_eq!(
        show(&follower.document)[1],
        "#v quiet: Some files changed (a part of a.rs was taken back)"
    );
    assert_eq!(
        follower.undos(),
        [
            "[Take back the other change]",
            "Taken back [Put back] Done Took back one change in a.rs.",
            "⋯ [Take back]"
        ]
    );
    // Nothing has moved.
    assert_eq!(keys(&follower), before);

    let order = follower.undo(1, false).unwrap();
    let wanted = order.params(String::new());
    let expected = (true, Some("a.rs 0".to_owned()), None);
    assert_eq!((wanted.puts_back, wanted.undone, wanted.part), expected);
    follower.undone(&order, Ok(asks()));

    // Whoever goes on doesn't have to read it again later.
    follower.click(".  > quiet: b.rs (+1 −0)");
    assert_eq!(follower.undos()[1], "Taken back [Put back]");

    // Somebody else has put it back. What's there stays until the new list has come, but the line is new at once, and
    // nobody has to answer a question about the old one.
    let before = show(&follower.document);
    let order = follower.undo(1, false).unwrap();
    follower.undone(&order, Ok(asks()));
    let newest = Summary {
        list: "x:/Some files changed?2".into(),
        ..summary("Some files changed", "no check seen")
    };
    assert!(newest.clone().put_into(&mut chat.state));
    follower.update(&chat);
    let after = show(&follower.document);
    assert_eq!(after[1], "#v quiet: Some files changed (no check seen)");
    let after: Vec<String> = after.iter().map(|row| row.replace(" Old", "")).collect();
    assert_eq!(after[2..], before[2..]);
    let list = Changes {
        summary: Some(newest.clone()),
        files: vec![own("a.rs", 2, &[]), own("b.rs", 1, &[])],
        ..Changes::default()
    };
    follower.answer_list(&newest.list, &list);
    assert_eq!(follower.undos()[1], "[Take back]");

    // The answer can be faster than what the chat says.
    let order = follower.undo(1, false).unwrap();
    let last = Summary {
        list: "x:/Some files changed?3".into(),
        ..newest.clone()
    };
    let done = Undid::Done {
        text: "Took back one change.".into(),
        list: Some(last.list.clone()),
    };
    follower.undone(&order, Ok(done));
    assert!(last.put_into(&mut chat.state));
    follower.update(&chat);
    let row = "[Take back] Old Done Took back one change.";
    assert_eq!(follower.undos()[1], row);

    let other = Summary {
        list: "x:/another turn".into(),
        ..newest
    };
    assert!(!other.put_into(&mut chat.state));
}

/// What's taken back in one turn is in the lists of all sessions after that.
#[test]
fn the_list_of_the_session_is_read_again() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    for title in ["One", "Two"] {
        chat.prompt("Go");
        chat.outcome(&summary(title, ""));
        chat.end(1_000);
    }
    follower.check(&chat);
    follower.click("#> quiet: Two");
    let whole = WholeSession {
        files: 1,
        added: 1,
        removed: 0,
        list: "x:/session".into(),
    };
    let list = Changes {
        session: Some(whole),
        ..Changes::default()
    };
    follower.answer_list("x:/Two", &list);
    follower.click(".  > group: All changes of this session: 1 file  +1 −0");
    let session = |note: &str| Changes {
        files: vec![file("a.rs", note)],
        ..Changes::default()
    };
    follower.answer_list("x:/session", &session(""));
    let newer = Summary {
        list: "x:/One?1".into(),
        ..summary("One", "`a.rs` was taken back")
    };
    assert!(newer.put_into(&mut chat.state));
    follower.update(&chat);
    follower.answer_list("x:/session", &session("taken back"));
    let rows = show(&follower.document);
    assert!(
        rows.contains(&".      quiet: a.rs (+1 −0, taken back)".to_owned()),
        "{rows:#?}"
    );
}
