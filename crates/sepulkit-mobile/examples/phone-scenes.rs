//! Writes made-up conversations in the form in which Kotlin gets them. Its tests draw them, so
//! that somebody can look at the screens of the app without a phone:
//!
//! ```sh
//! cargo run -p sepulkit-mobile --example phone-scenes -- android/app/src/test/resources/scenes
//! ```

use std::{error::Error, fs, path::Path};

use sepulkit_desktop::key::{HostId, SessionKey};
use sepulkit_link::{changes::Undid, extension::NOT_FOUND};
use sepulkit_mobile::{
    message::{Change, Place, Show, Talk},
    rows,
};
use sepulkit_transcript::{
    call::Detail,
    document::{Content, Document, Key},
    drawings::{self, Painter, Painters, Subject},
};
use serde_json::{Value, json};

use crate::sample::{Chat, outcome};

#[path = "scenes/panels.rs"]
mod panels;
#[path = "../../sepulkit-transcript/examples/sample/mod.rs"]
mod sample;

struct Scene {
    name: &'static str,
    title: &'static str,
    fill: fn(&mut Chat),
    /// Which rows are opened, by a part of their titles.
    open: &'static [&'static str],
}

const SCENES: [Scene; 11] = [
    Scene {
        name: "reply",
        title: "Why the cache is slow",
        fill: reply,
        open: &[],
    },
    Scene {
        name: "work",
        title: "Make the cache faster",
        fill: work,
        open: &["--all-targets", "src/cache.rs"],
    },
    Scene {
        name: "edits",
        title: "Another name for the index",
        fill: edits,
        open: &["and 2 more files", "attachments.rs"],
    },
    Scene {
        name: "outcome",
        title: "Drafts survive a crash",
        fill: outcome::drafts,
        open: &["4 files changed", "store.rs"],
    },
    Scene {
        name: "taken-back",
        title: "Drafts survive a crash",
        fill: outcome::taken_back,
        open: &["4 files changed", "store.rs", "Cargo.lock"],
    },
    Scene {
        name: "outcomes",
        title: "All kinds of lines",
        fill: outcome::all_kinds,
        open: &[],
    },
    Scene {
        name: "question",
        title: "Publish the crate",
        fill: question,
        open: &[],
    },
    Scene {
        name: "long-question",
        title: "Clean up the server",
        fill: long_question,
        open: &[],
    },
    Scene {
        name: "failure",
        title: "Translate the manual",
        fill: failure,
        open: &[],
    },
    Scene {
        name: "images",
        title: "The sidebar looks wrong",
        fill: images,
        open: &[],
    },
    Scene {
        name: "drawn",
        title: "What this has cost",
        fill: drawn,
        open: &[],
    },
];

fn main() -> Result<(), Box<dyn Error>> {
    let folder = std::env::args().nth(1).ok_or("Which folder?")?;
    fs::create_dir_all(&folder)?;
    for scene in &SCENES {
        let text = serde_json::to_string(&draw(scene))?;
        let file = Path::new(&folder).join(format!("{}.json", scene.name));
        fs::write(file, text + "\n")?;
    }
    for (name, show) in panels::all() {
        let file = Path::new(&folder).join(format!("{name}.json"));
        fs::write(file, serde_json::to_string(&[show])? + "\n")?;
    }
    Ok(())
}

fn draw(scene: &Scene) -> [Show; 2] {
    let mut chat = Chat::default();
    (scene.fill)(&mut chat);
    let mut document = Document::new(&chat.state);
    document.set_device(Some("server"));
    document.set_offers_all(true);
    document.set_shows_stop(false);
    let painter = Painter {
        extension: "costs".into(),
        version: 1,
    };
    document.set_painters(Some(Painters::from([("chart".into(), painter)])));
    for order in document.see(0..document.rows().len()) {
        let json = match (order.code(), &*order.subject) {
            (Some((_, code)), _) => chart(code).to_string(),
            (_, Subject::Details(json)) => json.clone(),
            _ => continue,
        };
        document.drawn(&order, drawings::make(&order.subject, &json));
    }
    for title in scene.open {
        for key in with_title(&document, title, false) {
            document.toggle(key);
            for read in document.take_wanted() {
                if let Some(content) = outcome::content(&read.uri) {
                    document.loaded(&read, Ok(content));
                }
            }
        }
    }
    if scene.name == "taken-back" {
        ask(&mut document);
    }
    let host: HostId = serde_json::from_value(json!("3k9q-example")).unwrap();
    let rows = document.rows().iter().enumerate();
    let rows = rows.map(|(index, row)| rows::row(row, index as u32, &host));
    let session = SessionKey::new(&host, &format!("ahp-session:/{}", scene.name));
    let talk = Talk {
        title: scene.title.into(),
        project: Some("app".into()),
        place: "server".into(),
        folder: Some("/work/app".into()),
        model: Some("Claude Opus 5.6".into()),
        turn: chat.is_live().then(|| chat.turn().to_owned()),
        is_asking: !document.questions().is_empty(),
        is_there: true,
        ..Talk::default()
    };
    // It's long, and what matters is at its start.
    let start = with_title(&document, "4 files changed", true);
    let start = start.first().filter(|_| scene.name == "taken-back");
    let start = start.and_then(|key| document.find(*key));
    let changes = vec![Change {
        at: 0,
        remove: 0,
        rows: rows.collect(),
    }];
    [
        Show::Talk {
            session: session.clone(),
            talk: talk.into(),
        },
        Show::Rows {
            session,
            is_new: true,
            changes,
            place: start.map(|row| Place {
                row: row as u32,
                share: 0.0,
                is_found: false,
            }),
            opened: None,
        },
    ]
}

/// Somebody has pressed the last button that takes something back, and the host isn't certain that it was the agent.
fn ask(document: &mut Document) {
    let rows = document.rows().iter();
    let mut offers = rows.filter(|row| matches!(&*row.content, Content::Detail(Detail::Undo(_))));
    let last = offers.next_back().expect("something can be taken back").key;
    let (order, _) = document.undo(last, false);
    let text = "`Cargo.lock` has changed while `cargo update -p image` ran, or just before that. So some of this can \
                be from somebody else, and that would be taken back, too.";
    let answer = Undid::Asks { text: text.into() };
    document.undone(&order.expect("its button counts"), Ok(answer));
}

/// The rows that can be opened or closed and have this in their titles.
fn with_title(document: &Document, title: &str, is_open: bool) -> Vec<Key> {
    let rows = document.rows().iter();
    let rows = rows.filter(|row| match &*row.content {
        Content::Line(line) => line.is_open == Some(is_open) && line.title.text().contains(title),
        _ => false,
    });
    rows.map(|row| row.key).collect()
}

fn reply(chat: &mut Chat) {
    chat.prompt("Why does it take so long until the first request is answered? Keep it short.");
    let thought = chat.think("The first request fills the cache.");
    chat.thought(&thought, " So it reads every file once.", Some(6_400));
    chat.say(
        "The first request waits until **the whole cache** is there. `Cache::open` reads all 4,200 \
         files one after the other, and most of them are never used.\n\n\
         ## What helps\n\n\
         1. Read a file only when somebody asks for it.\n\
         2. Keep an index, so that a start only reads *one* file:\n\
         \x20  - it has the name, the size and the time of each file\n\
         \x20  - a file that has changed since then is read again\n\
         3. ~~Compress the files.~~ That doesn't change anything here.\n\n\
         ```rust\n\
         pub fn open(folder: &Path) -> io::Result<Self> {\n\
         \x20   // Only the index. Everything else waits until somebody needs it.\n\
         \x20   let index = Index::read(&folder.join(\"index.json\"))?;\n\
         \x20   Ok(Self { index, files: HashMap::new(), folder: folder.to_owned() })\n\
         }\n\
         ```\n\n\
         | | Before | After |\n|:--|--:|--:|\n\
         | First request | 3,100 ms | 40 ms |\n\
         | All others | 2 ms | 2 ms |\n\n\
         > I've measured this on the server, with a cold disk.\n\n\
         The details are in [the notes about caching](https://example.com/caching) and in \
         `src/cache.rs:41`. Shall I change it?",
    );
    chat.usage(340_000_000);
    chat.end(21_000);
}

fn work(chat: &mut Chat) {
    chat.prompt("Yes, please. And add a test for a damaged index.");
    chat.say("I'll look at how it's used first.");
    chat.read("src/lib.rs", "mod cache;\nmod index;\n");
    chat.read("src/index.rs", "pub struct Index {}\n");
    chat.search_in_vain("rg \"Cache::open\" tests");
    chat.say("It's only used in one place, so this is all:");
    chat.edit(
        "src/cache.rs",
        "@@ -38,9 +38,8 @@ impl Cache {\n     /// Opens the cache in this folder.\n     pub fn \
         open(folder: &Path) -> io::Result<Self> {\n-        let mut files = HashMap::new();\n-        \
         for entry in fs::read_dir(folder)? {\n-            let entry = entry?;\n-            \
         files.insert(entry.file_name(), fs::read(entry.path())?);\n-        }\n+        let index = \
         Index::read(&folder.join(\"index.json\"))?;\n+        let files = HashMap::new();\n         \
         Ok(Self { index, files })\n     }\n",
    );
    chat.say("Now the test:");
    chat.command(
        "cargo test --package cache --all-targets",
        "   Compiling cache v0.4.0 (/work/app)\n    Finished `test` profile in 4.21s\n     Running \
         unittests src/lib.rs (target/debug/deps/cache-5d0c4f2a9b1e7c3d)\n\nrunning 3 \
         tests\ntest index::tests::reads_what_it_wrote ... ok\ntest \
         cache::tests::a_file_is_read_once ... ok\ntest index::tests::a_damaged_index ... \
         FAILED\n\nfailures:\n    index::tests::a_damaged_index\n\ntest result: FAILED. 2 passed; 1 \
         failed",
        101,
        7_800,
    );
    chat.say("A damaged index has to be made anew, and not only reported.");
    let id = chat.plan("shell");
    let command = json!({ "command": "cargo test --package cache a_damaged_index" });
    let title = "Run cargo test --package cache a_damaged_index";
    chat.run(&id, title, command);
    chat.activity(Some("Running cargo test --package cache a_damaged_index"));
}

/// One call has changed several files.
fn edits(chat: &mut Chat) {
    chat.prompt("`Index` isn't a good name for it. Please find a better one.");
    let diff = "@@ -12,3 +12,3 @@\n /// Which files there are.\n-pub struct Index {\n+pub struct Listing {\n     \
                files: Vec<File>,\n";
    chat.edit_all(&[
        ("src/index.rs", diff, 14, 14),
        (
            "crates/desktop/src/view/pane/composer/attachments.rs",
            diff,
            2,
            2,
        ),
        ("tests/cache.rs", diff, 9, 6),
    ]);
    chat.command(
        "cargo test --package cache",
        "test result: ok. 3 passed; 0 failed",
        0,
        7_800,
    );
    chat.say("It's called `Listing` now, in all three files.");
    chat.usage(210_000_000);
    chat.end(26_000);
}

fn question(chat: &mut Chat) {
    chat.prompt("Publish version 0.4.1 of the crate.");
    chat.say("All tests pass, and the change log is up to date. I only have to upload it.");
    let id = chat.plan("shell");
    chat.ask(
        &id,
        "Run cargo publish --package cache",
        json!({ "command": "cargo publish --package cache" }),
        "It uploads something to the internet, and nobody can take that back.",
    );
}

fn long_question(chat: &mut Chat) {
    chat.prompt("The disk of the server is full. Make some space.");
    chat.say("Most of it is old build output. This removes everything that's older than a month:");
    let id = chat.plan("shell");
    let lines = (1..=24).map(|number| {
        format!("find /srv/builds/project-{number:02} -mtime +30 -name '*.o' -print -delete")
    });
    let lines = lines.collect::<Vec<_>>().join("\n");
    let command = format!("set -e\n{lines}\ndf -h /srv");
    chat.ask(
        &id,
        "Run set -e",
        json!({ "command": command }),
        "It deletes files outside of the project.",
    );
}

/// The tests of Kotlin make up what these show.
fn images(chat: &mut Chat) {
    let attached = |label: &str, width: u32, height: u32| {
        json!({
            "type": "resource",
            "label": label,
            "uri": format!("example:/{label}"),
            "contentType": "image/png",
            "displayKind": "image",
            "_meta": { "sepulkit": { "width": width, "height": height } },
        })
    };
    chat.start(json!({
        "text": "The sidebar looks wrong since the last update.\n[Image 1: before.png] \
                 [Image 2: after.png]",
        "origin": { "kind": "user" },
        "attachments": [attached("Image 1: before.png", 900, 1_600), attached("Image 2: after.png", 900, 1_600)],
    }));
    chat.say("I'll look at all themes first.");
    for theme in ["light", "dark", "contrast", "large", "small", "czech"] {
        chat.look_at(&format!("shots/{theme}.png"), &format!("example:/{theme}"));
    }
    chat.say("The list was drawn over the edge. Now it looks like this:");
    let title = "Generate an image: the sidebar as it should be";
    chat.make_images("image_generation", title, &["example:/new"]);
    chat.say(
        "And with less space:\n\n![A narrow window](shots/narrow.png)\n\n- On a phone, it's a list \
         of its own, see ![a phone](shots/phone.png)\n- Everywhere else, it stays.\n\nBefore the \
         update, it was like this:\n\n![The old sidebar](old.png)\n\nIs that what you want?",
    );
    chat.find_image("shots/narrow.png", "example:/narrow", Some((1_600, 500)));
    chat.find_image("shots/phone.png", "example:/phone", Some((900, 1_200)));
    chat.find_image("old.png", NOT_FOUND, None);
    chat.end(34_000);
}

/// The result of a tool, and a block of code.
fn drawn(chat: &mut Chat) {
    chat.prompt("What has my week cost?");
    let week = "day,credits\nMon,12\nTue,30\nWed,21\nThu,44\nFri,17";
    chat.show("costs.week", chart(week));
    chat.say(
        "Most of it was on Thursday. The weekend looks different:\n\n```chart\nday,credits\nSat,4\n\
         Sun,9\n```\n\nShall I look for the reason?",
    );
    chat.usage(80_000_000);
    chat.end(4_000);
}

/// A bar for each line of a table.
fn chart(code: &str) -> Value {
    let lines = code.lines().skip(1).filter_map(|line| line.split_once(','));
    let mut shapes = Vec::new();
    for (index, (day, credits)) in lines.enumerate() {
        let (x, height) = (8 + index * 64, 1.6 * credits.parse::<f64>().unwrap_or(0.0));
        shapes.push(json!({
            "kind": "rectangle", "x": x, "y": 90.0 - height, "width": 48, "height": height,
            "radius": 3, "fill": "accent",
        }));
        for (y, text, tone) in [(84.0 - height, credits, "normal"), (108.0, day, "muted")] {
            shapes.push(json!({
                "kind": "text", "x": x + 24, "y": y, "text": text, "align": "center", "fill": tone,
            }));
        }
    }
    let title = json!({ "kind": "text", "value": "Credits", "style": "heading" });
    let bars = json!({
        "kind": "drawing", "width": 336, "height": 116, "label": "A chart", "shapes": shapes,
    });
    json!({ "kind": "column", "children": [title, bars] })
}

fn failure(chat: &mut Chat) {
    chat.prompt("Translate the manual into Czech.");
    chat.say("I'll go through it chapter by chapter.");
    chat.read("manual/01.md", "# Start\n");
    chat.fail("connection", "The model couldn't be reached.");
}
