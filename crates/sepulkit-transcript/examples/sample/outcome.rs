//! What has come of turns: the lines at their ends, and what's behind them.

use ahp_types::{
    commands::{ContentEncoding, ResourceReadResult},
    state::ContentRef,
};
use sepulkit_link::changes::{
    ChangedFile, Changes, Check, Difference, Summary, Tone, WholeSession,
};
use serde_json::json;

use super::Chat;

/// The list of the last turn in [`drafts`], and the one of its session.
const LIST: &str = "example:/changes";
const SESSION: &str = "example:/changes-of-session";
const OUTPUT: &str = "example:/output-of-test";

pub fn summary(title: &str, note: &str) -> Summary {
    Summary {
        title: title.into(),
        note: note.into(),
        tone: Tone::Quiet,
        is_looking: false,
        is_empty: false,
        from: None,
        list: LIST.into(),
    }
}

/// Two turns have changed something, and the second one a bit more after the last test.
pub fn drafts(chat: &mut Chat) {
    let diff = "@@ -1 +1 @@\n-a\n+b\n";
    chat.prompt(
        "When the app is killed while I'm typing, the last words are gone. Please repair that.",
    );
    chat.read(
        "crates/desktop/src/store.rs",
        "pub fn save(&self, draft: &Draft) {\n",
    );
    chat.edit("crates/desktop/src/store.rs", diff);
    chat.edit("crates/desktop/src/lib.rs", diff);
    chat.edit("crates/desktop/tests/drafts.rs", diff);
    chat.command(
        "cargo test -p desktop",
        "test result: ok. 4 passed; 0 failed",
        0,
        8_400,
    );
    chat.say("A draft is on the disk at most 400 ms after you've typed it, and a new test makes sure of that.");
    chat.outcome(&summary(
        "3 files changed +58 −9",
        "then `cargo test -p desktop` passed",
    ));
    chat.usage(2_100_000_000);
    chat.end(96_000);
    chat.prompt("Does that also work for pictures in a prompt? If not, please add it.");
    chat.read("crates/desktop/src/pictures.rs", "pub fn save(&self) {\n");
    chat.edit("crates/desktop/src/pictures.rs", diff);
    chat.edit("crates/desktop/tests/drafts.rs", diff);
    chat.command("cargo update -p image", "Updating image", 0, 1_200);
    chat.command("cargo clippy --workspace", "Finished", 0, 41_000);
    chat.command(
        "cargo test -p desktop",
        "test result: ok. 6 passed; 0 failed",
        0,
        9_100,
    );
    chat.edit("crates/desktop/src/store.rs", diff);
    chat.say("It didn't, and now it does. A picture is saved before the draft that mentions it.");
    chat.outcome(&summary(
        "4 files changed +93 −11",
        "`cargo test -p desktop` passed, but `crates/desktop/src/store.rs` has changed since",
    ));
    chat.usage(1_700_000_000);
    chat.end(312_000);
}

/// A turn for each of the things that such a line can say.
pub fn all_kinds(chat: &mut Chat) {
    let lines = [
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
        (
            "1 file changed +4 −0",
            "`cargo test` failed, and it hasn't run since the last change",
            Tone::Failed,
        ),
        (
            "1 file changed +4 −0, maybe 1 more",
            "`git merge next` brought changes in 3 files · then `cargo clippy` passed, but `cargo test --workspace \
             --all-targets` ran before the last change",
            Tone::Quiet,
        ),
        (
            "2 files edited +31 −6",
            "then `cargo test` passed · without Git, nobody sees other changes",
            Tone::Quiet,
        ),
    ];
    for (title, note, tone) in lines {
        chat.prompt("Go on, please.");
        chat.say("That's done.");
        chat.outcome(&Summary {
            tone,
            ..summary(title, note)
        });
        chat.usage(400_000_000);
        chat.end(61_000);
    }
    chat.prompt("And now all of it.");
    chat.command("cargo fmt", "", 0, 900);
    chat.outcome(&Summary {
        is_looking: true,
        is_empty: false,
        list: "example:/nobody-knows-yet".into(),
        ..summary("Looking at what has changed", "")
    });
    chat.usage(400_000_000);
    chat.end(61_000);
}

fn far(address: &str, size: usize) -> Option<ContentRef> {
    serde_json::from_value(json!({ "uri": address, "sizeHint": size })).unwrap()
}

fn file(name: &str, added: u64, removed: Option<u64>, note: &str) -> ChangedFile {
    let diff = match name.ends_with("store.rs") {
        true => {
            "@@ -42,3 +42,4 @@\n pub fn save_soon(&self, draft: Draft) {\n+    \
             self.pictures.save_all(draft.pictures());\n     self.next.lock().replace(draft);\n     \
             self.wake.notify_one();\n"
        }
        false => "@@ -7,2 +7,2 @@\n-old\n+new\n the same\n",
    };
    ChangedFile {
        name: name.into(),
        added: Some(added),
        removed,
        note: note.into(),
        tone: Tone::Quiet,
        differences: vec![Difference {
            diff: Some(diff.into()),
            ..Difference::default()
        }],
        ..ChangedFile::default()
    }
}

fn list() -> Changes {
    let check = |name: &str, took| Check {
        name: name.into(),
        note: "passed, but `crates/desktop/src/store.rs` has changed since".into(),
        tone: Tone::Warning,
        took: Some(took),
        details: vec!["It had failed 2 times before.".into()],
        output: far(OUTPUT, 9_000),
    };
    Changes {
        files: vec![
            file("crates/desktop/src/store.rs", 1, Some(0), ""),
            file("crates/desktop/src/pictures.rs", 61, None, "new"),
            file("crates/desktop/tests/drafts.rs", 29, Some(2), ""),
            file(
                "Cargo.lock",
                2,
                Some(9),
                "while `cargo update -p image` ran",
            ),
        ],
        checks: vec![
            check("cargo test -p desktop", 9_100),
            check("cargo clippy --workspace", 41_000),
        ],
        others: vec![file("docs/design.md", 1, Some(1), "by somebody else")],
        notes: vec![
            "A command also ran in `D:/images`. What it has changed there isn't in this list."
                .into(),
        ],
        session: Some(WholeSession {
            files: 5,
            added: 151,
            removed: 20,
            list: SESSION.into(),
        }),
        ..Changes::default()
    }
}

/// A large change, for which nobody has looked at each file.
fn many() -> Changes {
    let files = (1..=100).map(|number| {
        let name = format!("crates/desktop/src/view/part_{number:03}.rs");
        file(
            &name,
            number % 9 + 1,
            Some(number % 4),
            "while `cargo fmt` ran",
        )
    });
    Changes {
        files: files.collect(),
        session: None,
        notes: Vec::new(),
        ..list()
    }
}

/// What a host would answer if somebody asked for this address.
pub fn content(address: &str) -> Option<ResourceReadResult> {
    let json = |changes: Changes| serde_json::to_string(&changes).unwrap();
    let text = match address {
        LIST => json(list()),
        SESSION => json(Changes {
            session: None,
            ..many()
        }),
        OUTPUT => {
            let tests = (1..=70).map(|number| format!("test drafts::number_{number} ... ok\n"));
            format!(
                "running 70 tests\n{}\ntest result: ok. 70 passed\n",
                tests.collect::<String>()
            )
        }
        _ => return None,
    };
    Some(ResourceReadResult {
        data: text,
        encoding: ContentEncoding::Utf8,
        content_type: None,
        size: None,
    })
}

/// All addresses that [`content`] knows.
pub const ALL: [&str; 3] = [LIST, SESSION, OUTPUT];

/// The same turn, if it has changed a hundred files.
pub fn large(chat: &mut Chat) {
    chat.prompt("Please format all of it.");
    chat.command("cargo fmt", "", 0, 900);
    chat.command(
        "cargo test -p desktop",
        "test result: ok. 6 passed; 0 failed",
        0,
        9_100,
    );
    chat.say("Everything has the same form now.");
    let mut line = summary(
        "100 files changed +494 −150",
        "then `cargo test -p desktop` passed",
    );
    line.list = SESSION.into();
    chat.outcome(&line);
    chat.usage(210_000_000);
    chat.end(26_000);
}
