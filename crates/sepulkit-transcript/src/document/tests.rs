use std::sync::Arc;

use ahp_types::commands::ContentEncoding;
use serde_json::json;

use super::*;
use crate::{
    call::{Detail, Known},
    drawings::{Painter, Painters},
    gallery::Image,
    markdown::Kind,
    random::{Random, Talk, any_list},
    recording::Recording,
    sample::{Chat, question},
    spot::{Spot, spots},
};

mod drawings;
mod images;
mod outcome;
mod recordings;

/// All rows, in a form that's easy to read: the space above, how far it's indented, what it is.
fn show(document: &Document) -> Vec<String> {
    document.rows().iter().map(show_row).collect()
}

fn show_row(row: &Row) -> String {
    let gap = match row.gap {
        Gap::None => "",
        Gap::Tiny => ".",
        Gap::Small => ",",
        Gap::Medium => ":",
        Gap::Large => "#",
        Gap::Turn => "=",
    };
    let level = "  ".repeat(row.level.into());
    format!("{gap}{level}{}", show_content(&row.content))
}

fn show_content(content: &Content) -> String {
    let text = content.text().map_or("", |text| text.text());
    match content {
        Content::Older(older) => format!("older {older:?}"),
        Content::View(view) => format!("view {}", view.copy(&(0..view.length()))),
        Content::Drawn(drawn) => {
            let code = match drawn.shows_code {
                Some(true) => " (as code)",
                Some(false) | None => "",
            };
            format!("from {}{code}", drawn.extension)
        }
        Content::Prompt(prompt) => {
            let mut shown = format!("> {text}");
            for more in prompt
                .author
                .as_deref()
                .into_iter()
                .chain(prompt.fold.as_deref())
            {
                shown.push_str(&format!(" ({more})"));
            }
            for attachment in &prompt.attachments {
                shown.push_str(&format!(" [{attachment}]"));
            }
            shown + &show_images(&prompt.images) + &show_recordings(&prompt.recordings)
        }
        Content::Recordings { recordings, hidden } => {
            format!("{hidden} more and{}", show_recordings(recordings))
        }
        Content::Images(gallery) => {
            format!("{:?}{}", gallery.kind, show_images(&gallery.images))
        }
        Content::Block {
            block,
            is_thought,
            images,
            recordings,
        } => {
            let kind = match &block.kind {
                Kind::Text(_) => "text",
                Kind::Heading(..) => "heading",
                Kind::Code(_) => "code",
                Kind::Table(_) => "table",
                Kind::Rule => "rule",
            };
            let kind = if *is_thought { "thought" } else { kind };
            let shown = show_images(images) + &show_recordings(recordings);
            match content.is_only_images() {
                true => format!("image{shown}"),
                false => format!("{kind} {text}{shown}"),
            }
        }
        Content::Line(line) => {
            let open = match line.is_open {
                None => " ",
                Some(true) => "v",
                Some(false) => ">",
            };
            let what = match line.what {
                What::Thought { .. } => "thought".to_owned(),
                What::Call(status) => format!("{status:?}").split('(').next().unwrap().to_owned(),
                What::Group {
                    is_live,
                    has_problem,
                } => {
                    let live = if is_live { " live" } else { "" };
                    let problem = if has_problem { " problem" } else { "" };
                    format!("group{live}{problem}")
                }
                What::Outcome {
                    is_known: false, ..
                } => "looking".to_owned(),
                What::Outcome { tone, .. } => format!("{tone:?}").to_lowercase(),
            };
            let time = match line.time {
                Some(Time::Took(took)) => format!(" {took} ms"),
                Some(Time::Since(_)) => " since".to_owned(),
                None => String::new(),
            };
            let note = match line.note.is_empty() {
                true => String::new(),
                false => format!(" ({})", line.note),
            };
            format!("{open} {what}: {text}{note}{time}")
        }
        Content::Detail(Detail::Fold(text)) => format!("fold {}", text.text()),
        Content::Detail(Detail::Undo(offer)) => {
            let mut shown = match offer.edge {
                Some(edge) if edge.has_gap => "undo ⋯".to_owned(),
                _ => "undo".to_owned(),
            };
            for it in [
                &offer.done,
                &offer.button.as_ref().map(|it| format!("[{it}]")),
            ] {
                shown.extend(it.iter().map(|it| format!(" {it}")));
            }
            if offer.is_old {
                shown += " Old";
            }
            match &offer.state {
                undo::State::Ready => shown,
                state => {
                    let state = format!("{state:?}").split('(').next().unwrap().to_owned();
                    format!("{shown} {state} {text}").trim_end().to_owned()
                }
            }
        }
        Content::Detail(_) => format!("detail {text}"),
        Content::Question(question) => {
            let place = question.device.iter().map(|name| format!(" on {name}"));
            format!("? {}{}: {text}", question.title, place.collect::<String>())
        }
        Content::Choice(choice) if choice.is_view_only => "choice of somebody else".to_owned(),
        Content::Choice(choice) => {
            let place = choice.device.iter().map(|name| format!(" on {name}"));
            let place: String = place.collect();
            let known = match choice.known {
                Known::All => "",
                Known::Coming => " coming",
                Known::Failed => " failed",
                Known::Hidden => " hidden",
            };
            let answer = choice
                .answer
                .map_or(String::new(), |it| format!(" sent {it}"));
            let problem = choice.problem.iter().map(|it| format!(" ({it})"));
            format!(
                "choice{place}{known}{answer}{}",
                problem.collect::<String>()
            )
        }
        Content::Note(note) => format!("{:?} {text}", note.tone),
        Content::Failure(failure) => {
            let resuming = if failure.is_resuming { " resuming" } else { "" };
            let problem = failure.problem.iter().map(|it| format!(" ({it})"));
            let problem: String = problem.collect();
            format!("failure {:?}{resuming}{problem} {text}", failure.way)
        }
        Content::Footer(footer) => format!("{:?} {}", footer.end, footer.parts.join(", ")),
        Content::Working(working) => {
            let asks = match (working.asks, working.is_view_only) {
                (false, _) => "",
                (true, false) => " asks",
                (true, true) => " asks somebody else",
            };
            let stopping = if working.is_stopping { " stopping" } else { "" };
            let activity = working.activity.as_deref().unwrap_or_default();
            format!("working{asks}{stopping} {activity}")
                .trim_end()
                .to_owned()
        }
    }
}

fn show_images(images: &[Image]) -> String {
    let show = |image: &Image| {
        let size = image
            .size
            .map(|(width, height)| format!(" {width}x{height}"));
        format!(" <{}{}>", image.name, size.unwrap_or_default())
    };
    images.iter().map(show).collect()
}

fn show_recordings(recordings: &[Recording]) -> String {
    let show = |it: &Recording| format!(" <{}>", it.describe());
    recordings.iter().map(show).collect()
}

/// Follows a chat, and checks after each step that everything is right.
struct Follower {
    document: Document,
    painters: Option<Painters>,
    /// What somebody has who only applies the changes.
    copy: Vec<Row>,
}

/// This extension draws code in `csv`.
fn drawn_by(extension: &str, version: u32) -> Option<Painters> {
    let extension = extension.to_owned();
    let painter = Painter { extension, version };
    Some(Painters::from([("csv".to_owned(), painter)]))
}

fn painters(version: u32) -> Option<Painters> {
    drawn_by("charts", version)
}

impl Follower {
    fn set_painters(&mut self, painters: Option<Painters>) {
        self.painters.clone_from(&painters);
        let changes = self.document.set_painters(painters);
        self.apply(changes);
    }

    fn new() -> Self {
        Self {
            document: Document::default(),
            painters: Some(Painters::new()),
            copy: Vec::new(),
        }
    }

    fn apply(&mut self, changes: Vec<Change>) {
        let rows = self.document.rows();
        let removed: usize = changes.iter().map(|change| change.old.len()).sum();
        let added: usize = changes.iter().map(|change| change.new).sum();
        assert_eq!(self.copy.len() + added - removed, rows.len());
        // The changes come from the first row to the last one, so all rows before the end of one
        // have their final place.
        for change in changes {
            let new = rows[change.old.start..change.old.start + change.new].to_vec();
            self.copy.splice(change.old, new);
        }
        assert_eq!(self.copy.len(), rows.len());
        for (copy, row) in self.copy.iter().zip(rows) {
            assert!(copy.is_same(row), "{} {}", show_row(copy), show_row(row));
        }
        let mut keys = HashSet::new();
        for (index, row) in rows.iter().enumerate() {
            assert!(keys.insert(row.key), "{:?} is there twice", row.key);
            assert_eq!(self.document.find(row.key), Some(index));
        }
    }

    fn update(&mut self, chat: &Chat) {
        let changes = self.document.update(&chat.state);
        self.apply(changes);
        assert_eq!(self.document.update(&chat.state), []);
    }

    /// The same, if the user hasn't opened anything.
    fn check(&mut self, chat: &Chat) {
        self.update(chat);
        let mut new = Document::new(&chat.state);
        new.set_painters(self.painters.clone());
        assert_eq!(show(&self.document), show(&new));
        for (row, new) in self.document.rows().iter().zip(new.rows()) {
            assert_eq!(row.content, new.content);
            assert_eq!((&row.subject, row.is_wanted), (&new.subject, new.is_wanted));
        }
    }
}

#[test]
fn a_turn_becomes_rows() {
    let mut chat = Chat::default();
    chat.start(json!({
        "text": "Fix the test\n",
        "origin": { "kind": "user" },
        "attachments": [{ "type": "simple", "label": "a.png" }],
    }));
    let id = chat.think("**Hm**");
    chat.thought(&id, "", Some(2_000));
    chat.say("I'll look.\n\n# Plan\n\n- one\n- two");
    chat.command("cargo test", "ok", 0, 1_500);
    chat.say("Done.");
    chat.usage(1_300_000_000);
    chat.end(65_000);
    let expected = [
        "=> Fix the test [a.png]",
        "#> thought: Thought for 2 s",
        ":text I'll look.",
        "#heading Plan",
        ":text one",
        ",text two",
        ":> Done: Run cargo test 1500 ms",
        ":text Done.",
        ":Done claude-opus-5.6, 1 min 5 s, 1.3 credits",
    ];
    assert_eq!(show(&Document::new(&chat.state)), expected);
}

#[test]
fn a_prompt_says_who_has_written_it() {
    let long = "x".repeat(100);
    let cut = format!("The extension {}…", "x".repeat(40));
    for (kind, sender, expected) in [
        ("user", Some("Somebody"), None),
        ("tool", Some("checks"), Some("The extension checks")),
        ("tool", None, Some("A tool")),
        ("tool", Some(&*long), Some(&*cut)),
        (
            "agent",
            Some("Boss\n\u{202e}"),
            Some("Another agent, “Boss [U+202E]”"),
        ),
        ("automation", Some(" "), Some("An automation")),
    ] {
        let mut chat = Chat::default();
        let mut message = json!({ "text": "Go", "origin": { "kind": kind } });
        if let Some(sender) = sender {
            message["_meta"] = json!({ "sepulkit": { "sender": sender } });
        }
        chat.start(message);
        let document = Document::new(&chat.state);
        let Content::Prompt(prompt) = &*document.rows()[0].content else {
            panic!("{document:?}", document = show(&document));
        };
        assert_eq!(prompt.author.as_deref(), expected);
    }
}

/// Users see how it was, and only the output if they want to.
#[test]
fn an_end_in_the_background_is_one_line() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Build it");
    chat.command_in_background("cargo build", "task");
    chat.say("I wait.");
    let end = "This has ended after 18 s with exit code 1: `cargo build`\nerror in __init__\n  \
               line 2\nIts output: /tmp/1.txt";
    chat.note(end, json!({ "kind": "background" }));
    chat.note("Outcome unknown.", json!({ "kind": "background" }));
    chat.end(20_000);
    chat.start(json!({ "text": end, "origin": { "kind": "systemNotification" } }));
    follower.check(&chat);
    let expected = [
        "=> Build it",
        "#> Done: Run cargo build (In the background) 3000 ms",
        ":text I wait.",
        ":> Done: This has ended after 18 s with exit code 1: cargo build",
        ":Quiet Outcome unknown.",
        ":Done claude-opus-5.6, 20 s",
        "=> This has ended after 18 s with exit code 1: cargo build (Sepulkit) (Show all 4 lines)",
        "#working",
    ];
    assert_eq!(show(&follower.document), expected);
    for row in [6, 3] {
        let key = follower.document.rows()[row].key;
        let changes = follower.document.toggle(key);
        follower.apply(changes);
    }
    let output = "error in __init__\n  line 2\nIts output: /tmp/1.txt";
    let shown = show(&follower.document);
    assert_eq!(shown[4], format!(",  detail {output}"));
    assert_eq!(
        shown[7..9],
        [
            "=> This has ended after 18 s with exit code 1: cargo build (Sepulkit)".to_owned(),
            format!("> {output} (Sepulkit) (Show less)"),
        ]
    );
}

#[test]
fn many_steps_become_a_group() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Go");
    chat.command("one", "", 0, 100);
    chat.read("a.rs", "x");
    follower.check(&chat);
    let expected = [
        "=> Go",
        "#> Done: Run one 100 ms",
        ".> Done: Read a.rs 12 ms",
        ":working",
    ];
    assert_eq!(show(&follower.document), expected);

    // The last one stays until there's another one.
    let id = chat.plan("shell");
    follower.check(&chat);
    let expected = [
        "=> Go",
        "#> group live: 2 commands, 1 read",
        ".  > Writing: shell",
        ":working",
    ];
    assert_eq!(show(&follower.document), expected);
    chat.run(&id, "Run two", json!({ "command": "two" }));
    follower.check(&chat);
    let other = chat.plan("shell");
    chat.run(&other, "Run three", json!({ "command": "three" }));
    follower.check(&chat);
    let expected = [
        "=> Go",
        "#> group live: 3 commands, 1 read",
        ".  > Running: Run two since",
        ".  > Running: Run three since",
        ":working",
    ];
    assert_eq!(show(&follower.document), expected);

    // Afterwards, only failures are left.
    chat.finish(&id, "Exit code: 2", json!({ "exit_code": 2 }), 300);
    chat.finish(&other, "", json!({ "exit_code": 0 }), 200);
    chat.say("Done.");
    chat.end(1_000);
    follower.check(&chat);
    let expected = [
        "=> Go",
        "#> group problem: 3 commands, 1 read (1 failed) 612 ms",
        ".  > Failed: Run two (Exit code 2) 300 ms",
        ":text Done.",
        ":Done claude-opus-5.6, 1 s",
    ];
    assert_eq!(show(&follower.document), expected);
}

#[test]
fn everything_can_be_opened() {
    let mut chat = Chat::default();
    chat.prompt(&(1..=30).map(|line| format!("{line}\n")).collect::<String>());
    let thought = chat.think("Hm");
    chat.thought(&thought, "", Some(100));
    let output: String = (1..=100).map(|line| format!("{line}\n")).collect();
    chat.command("one", &output, 0, 100);
    chat.command("two", "", 0, 100);
    chat.end(1_000);
    let mut follower = Follower::new();
    follower.update(&chat);
    let closed = show(&follower.document);
    assert_eq!(closed.len(), 3);
    assert!(closed[0].ends_with("\n16 (Show all 30 lines)"));

    let mut open = |row: usize| {
        let key = follower.document.rows()[row].key;
        let changes = follower.document.toggle(key);
        follower.apply(changes);
        show(&follower.document)
    };
    assert!(open(0)[0].ends_with("\n30 (Show less)"));
    let expected = [
        "#v group: 2 commands 300 ms",
        ".  > thought: Thought",
        ".  > Done: Run one 100 ms",
        ".  > Done: Run two 100 ms",
        ":Done claude-opus-5.6, 1 s",
    ];
    assert_eq!(open(1)[1..], expected);
    assert_eq!(open(2)[3], ",    thought Hm");
    let shown = open(4);
    let details: Vec<&str> = shown[5..9]
        .iter()
        .map(|row| row.lines().next().unwrap())
        .collect();
    let expected = [
        ",    detail one",
        ",    detail 1",
        "    fold 52 more lines",
        "    detail 65",
    ];
    assert_eq!(details, expected);
    // All lines, in pieces.
    assert_eq!(open(7).len(), shown.len());
    // And back.
    for row in [7, 4, 2, 1, 0] {
        open(row);
    }
    assert_eq!(show(&follower.document), closed);
}

#[test]
fn a_content_appears_wherever_somebody_waits_for_it() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    for turn in 0..12 {
        chat.prompt("Go");
        let id = chat.plan("shell");
        chat.run(&id, &format!("Run {turn}"), json!({ "command": "x" }));
        chat.finish_large(&id, ["x:/1", "x:/2"][turn % 2], 90_000);
        chat.end(1_000);
    }
    // These have higher numbers than the ones that come after them.
    chat.forget_older(6);
    follower.update(&chat);
    chat.load_older(6);
    follower.update(&chat);
    let rows = follower.document.rows().iter();
    let lines = rows.filter(|row| matches!(&*row.content, Content::Line(_)));
    let lines: Vec<Key> = lines.map(|row| row.key).collect();
    assert_eq!(lines.len(), 12);
    for key in lines {
        let changes = follower.document.toggle(key);
        follower.apply(changes);
    }
    let reads = follower.document.take_wanted();
    assert_eq!(reads.len(), 2);
    let long = "One\n".repeat(60);
    for (read, text) in reads.iter().zip([&long, "Two"]) {
        let result = ResourceReadResult {
            data: text.to_owned(),
            encoding: ContentEncoding::Utf8,
            content_type: None,
            size: None,
        };
        let changes = follower.document.loaded(read, Ok(result));
        assert_eq!(changes.len(), 6);
        follower.apply(changes);
    }
    let shown = show(&follower.document);
    let count = |text: &str| shown.iter().filter(|row| row.ends_with(text)).count();
    // The long one has two rows.
    assert_eq!((count("One"), count("Two")), (12, 6));
}

#[test]
fn an_open_call_doesnt_disappear_in_a_group() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    chat.command("one", "text", 0, 100);
    let mut follower = Follower::new();
    follower.update(&chat);
    let key = follower.document.rows()[1].key;
    let changes = follower.document.toggle(key);
    follower.apply(changes);
    chat.command("two", "", 0, 100);
    chat.command("three", "", 0, 100);
    chat.end(1_000);
    follower.update(&chat);
    let expected = [
        "=> Go",
        "#> group: 3 commands 300 ms",
        ".  v Done: Run one 100 ms",
        ",    detail one",
        ",    detail text",
        ":Done claude-opus-5.6, 1 s",
    ];
    assert_eq!(show(&follower.document), expected);
}

#[test]
fn a_question_stands_alone() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Go");
    for name in ["one", "two", "three"] {
        chat.command(name, "", 0, 100);
    }
    let id = chat.plan("shell");
    let arguments = json!({ "command": "git push --force" });
    chat.ask(
        &id,
        "Run git push --force",
        arguments,
        "It overwrites the branch.",
    );
    follower.check(&chat);
    let mut expected = vec![
        "=> Go",
        "#> group: 3 commands 300 ms",
        ":? The agent wants to run a command: It overwrites the branch.",
        ",detail git push --force",
        ":choice",
        ":working asks",
    ];
    assert_eq!(show(&follower.document), expected);
    let question = follower.document.question().unwrap();
    assert_eq!(follower.document.find(question), Some(4));

    let changes = follower.document.sent(&id, Wish::Approve, None);
    follower.apply(changes);
    expected[4] = ":choice sent true";
    assert_eq!(show(&follower.document), expected);
    let changes = follower
        .document
        .sent(&id, Wish::Approve, Some("No connection".into()));
    follower.apply(changes);
    expected[4] = ":choice (No connection)";
    assert_eq!(show(&follower.document), expected);

    // The host asks for something else now, so the last answer wasn't about this.
    let changes = follower.document.sent(&id, Wish::Approve, None);
    follower.apply(changes);
    let mut state = serde_json::to_value(&chat.state).unwrap();
    let input = json!({ "command": "git push" }).to_string();
    state["activeTurn"]["responseParts"][3]["toolCall"]["toolInput"] = input.into();
    chat.state = serde_json::from_value(state).unwrap();
    follower.check(&chat);
    (expected[3], expected[4]) = (",detail git push", ":choice");
    assert_eq!(show(&follower.document), expected);

    chat.answer(&id, true);
    follower.check(&chat);
    let expected = [
        "=> Go",
        "#> group live: 4 commands",
        ".  > Running: Run git push --force",
        ":working",
    ];
    assert_eq!(show(&follower.document), expected);
    assert_eq!(follower.document.question(), None);
    // Whoever was at its buttons is at the call now.
    assert_eq!(follower.document.find(question), None);
    assert_eq!(follower.document.nearest(question), Some(2));
    let working = follower.document.rows()[3].key;
    chat.stop(1_000);
    follower.check(&chat);
    let last = follower.document.rows().len() - 1;
    assert_eq!(follower.document.nearest(working), Some(last));
}

/// Whether there's an older file is what matters most about it.
/// The start of a long one isn't visible any more where the buttons are.
#[test]
fn a_question_says_twice_on_which_device_it_is() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    let id = chat.plan("shell");
    chat.ask(&id, "Run x", json!({ "command": "x" }), "Why");
    let mut follower = Follower::new();
    follower.check(&chat);
    let here = show(&follower.document);
    for (name, shown) in [
        ("server", "server"),
        (" My\n old  PC ", "My old PC"),
        ("a\u{202e}b", "a[U+202E]b"),
        // Nobody should think that it's this one.
        ("", "another device"),
    ] {
        let changes = follower.document.set_device(Some(name));
        // The same command does something else there, so all of it has to be read again.
        let changed: Vec<_> = changes.iter().map(|it| (it.old.clone(), it.new)).collect();
        assert_eq!(changed, [(1..4, 3)], "{name:?}");
        follower.apply(changes);
        let mut expected = here.clone();
        expected[1] = format!("#? The agent wants to run a command on {shown}: Why");
        expected[3] = format!(":choice on {shown}");
        assert_eq!(show(&follower.document), expected);
        assert_eq!(follower.document.set_device(Some(name)), []);
    }
    // So does every question after that.
    chat.answer(&id, true);
    let next = chat.plan("ext");
    chat.ask_extension(&next, &question(), "");
    follower.update(&chat);
    let rows = show(&follower.document);
    for expected in [
        ":? The agent wants to add the extension checks on another device: ",
        ":choice on another device",
    ] {
        assert!(rows.iter().any(|row| row == expected), "{rows:?}");
    }

    let changes = follower.document.set_device(None);
    follower.apply(changes);
    follower.check(&chat);
}

/// Everything is there, except for what would change something.
#[test]
fn whoever_may_only_watch_has_nothing_to_decide() {
    fn decisions(document: &Document) -> Vec<Spot> {
        let rows = document.rows().iter();
        let spots = rows.flat_map(|row| spots(&row.content));
        let is_reading = |spot: &Spot| matches!(spot, Spot::Toggle | Spot::Link(_) | Spot::Load);
        spots.filter(|spot| !is_reading(spot)).collect()
    }
    /// This can happen while something is open.
    fn change(follower: &mut Follower, is_view_only: bool) -> Vec<Spot> {
        let changes = follower.document.set_view_only(is_view_only);
        assert_ne!(changes, []);
        follower.apply(changes);
        assert_eq!(follower.document.set_view_only(is_view_only), []);
        decisions(&follower.document)
    }
    let mut chat = Chat::default();
    chat.prompt("Go");
    let mut follower = Follower::new();
    follower.check(&chat);
    assert_eq!(decisions(&follower.document), [Spot::Stop]);
    assert_eq!(change(&mut follower, true), []);

    let id = chat.plan("shell");
    chat.ask(&id, "Run x", json!({ "command": "x" }), "Why");
    follower.update(&chat);
    let expected = [
        "=> Go",
        "#? The agent wants to run a command: Why",
        ",detail x",
        ":choice of somebody else",
        ":working asks somebody else",
    ];
    assert_eq!(show(&follower.document), expected);
    let all = [Spot::Deny, Spot::Approve, Spot::Stop];
    assert_eq!(change(&mut follower, false), all);
    // It's as if it had always been like this.
    follower.check(&chat);
    assert_eq!(change(&mut follower, true), []);
    assert_eq!(show(&follower.document), expected);

    for (kind, all) in [
        ("connection", &[Spot::Resume][..]),
        ("signInNeeded", &[Spot::SignIn, Spot::Resume]),
    ] {
        chat.fail(kind, "It failed.");
        follower.update(&chat);
        let rows = show(&follower.document);
        assert!(
            rows.iter()
                .any(|row| row.ends_with("failure Elsewhere It failed.")),
            "{rows:?}"
        );
        assert_eq!(decisions(&follower.document), []);
        assert_eq!(change(&mut follower, false), all);
        follower.check(&chat);
        assert_eq!(change(&mut follower, true), []);
        chat.prompt("Again");
    }
}
#[test]
fn a_question_says_if_a_file_would_be_replaced() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    let id = chat.plan("write");
    let arguments = json!({ "path": "notes.md", "content": "x" });
    chat.ask(
        &id,
        "Replace notes.md",
        arguments,
        "It's in another folder.",
    );
    let title = "#? The agent wants to replace a file: It's in another folder.";
    assert_eq!(show(&Document::new(&chat.state))[1], title);
}

/// It can be a whole list, for example of what an extension could do from then on.
#[test]
fn a_question_says_all_reasons() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    let id = chat.plan("publish");
    let reason = format!("It wants to:\n- run `git`\n- {}", "x".repeat(5_000));
    chat.ask(&id, "Publish it", json!({}), &reason);
    let rows = show(&Document::new(&chat.state));
    // The backticks are marks.
    let shown = reason.replace('`', "");
    let title = "#? The agent wants to do this: Publish it";
    assert_eq!(rows[1], format!("{title}: {shown}"));
}

#[test]
fn an_extension_says_what_it_wants() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Go");
    let id = chat.plan("ext");
    let others = "This folder isn't trusted.\nIt was switched off.";
    chat.ask_extension(&id, &question(), others);
    follower.check(&chat);
    let asked = show(&follower.document);
    let title = format!("#? The agent wants to add the extension checks: {others}");
    let expected = [
        "=> Go",
        &title,
        ",detail It could send every file in the folders of your sessions to api.github.com.",
        ",detail It could use git for anything that you can do, such as sending your files to other \
         computers.",
        ",detail You're asked again for each new version.",
        ":detail Its author says: “Shows the state of the GitHub checks for the current commit.”",
        ",detail It wants to",
        ",detail reach api.github.com",
        ".detail “Reads the state of the checks”",
        ",detail use the secret GITHUB_TOKEN, which you enter, for api.github.com",
        ".detail “GitHub only shows the checks with it”",
        ",detail run git",
        ".detail “Finds out which repository and commit you work on”",
        ":choice",
        ":working asks",
    ];
    assert_eq!(asked, expected);
    assert!(
        follower.document.rows()[1..14]
            .iter()
            .all(|row| row.frame == Frame::Question)
    );

    // Everybody can still see later what was decided.
    chat.answer(&id, true);
    chat.finish(&id, "Published.", json!({}), 200);
    follower.check(&chat);
    let line = follower.document.rows()[1].key;
    let changes = follower.document.toggle(line);
    follower.apply(changes);
    let decided = show(&follower.document);
    let title = "#v Done: Add the extension checks: a panel for the checks 200 ms";
    assert_eq!(decided[1], title);
    for (index, row) in expected.iter().enumerate().take(13).skip(2) {
        let row = row.replace("It wants to", "You've allowed it to");
        assert_eq!(decided[index].replace("  detail", "detail"), row);
    }
}

/// Several calls can ask at the same time.
#[test]
fn every_question_gets_its_contents() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Go");
    for uri in ["x:/1", "x:/2", "x:/1"] {
        let id = chat.plan("shell");
        chat.act(json!({
            "type": "chat/toolCallReady",
            "turnId": chat.turn(),
            "toolCallId": id,
            "invocationMessage": "Run it",
            "toolInput": { "uri": uri, "sizeHint": 9_000 },
            "confirmationTitle": "Why",
        }));
    }
    follower.check(&chat);
    let reads = follower.document.take_wanted();
    assert_eq!(reads.len(), 2);
    for (read, command) in reads.iter().zip(["one", "two"]).rev() {
        let result = ResourceReadResult {
            data: json!({ "command": command }).to_string(),
            encoding: ContentEncoding::Utf8,
            content_type: None,
            size: None,
        };
        let changes = follower.document.loaded(read, Ok(result));
        follower.apply(changes);
    }
    let shown = show(&follower.document);
    let details: Vec<&String> = shown.iter().filter(|row| row.contains("detail")).collect();
    assert_eq!(details, [",detail one", ",detail two", ",detail one"]);
    assert_eq!(shown.iter().filter(|row| *row == ":choice").count(), 3);
}

#[test]
fn a_failure_can_be_resumed_while_it_is_the_last_thing() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Go");
    chat.say("Hel");
    chat.fail("connection", "The connection was lost.");
    follower.check(&chat);
    let failed = [
        "=> Go",
        "#text Hel",
        ":failure Resume The connection was lost.",
        ":Failed claude-opus-5.6, 4 s",
    ];
    assert_eq!(show(&follower.document), failed);
    let changes = follower.document.sent(chat.turn(), Wish::Resume, None);
    follower.apply(changes);
    assert_eq!(
        show(&follower.document)[2],
        ":failure Resume resuming The connection was lost."
    );

    // If it fails again, that's another failure, and nobody has decided anything about it.
    chat.resume();
    follower.check(&chat);
    chat.fail("connection", "Still no connection.");
    follower.check(&chat);
    let turn = chat.turn().to_owned();
    for (problem, expected) in [
        (None, ":failure Resume resuming Still no connection."),
        (
            Some("No host"),
            ":failure Resume (No host) Still no connection.",
        ),
    ] {
        let problem = problem.map(str::to_owned);
        let changes = follower.document.sent(&turn, Wish::Resume, problem);
        follower.apply(changes);
        let rows = show(&follower.document);
        assert_eq!(rows[2], ":failure Over The connection was lost.");
        assert_eq!(rows[3], expected);
    }

    chat.resume();
    follower.check(&chat);
    chat.say("Hello.");
    chat.end(5_000);
    follower.check(&chat);
    let expected = [
        "=> Go",
        "#text Hel",
        ":failure Over The connection was lost.",
        ":failure Over Still no connection.",
        ":text Hello.",
        ":Done claude-opus-5.6, 5 s",
    ];
    assert_eq!(show(&follower.document), expected);

    chat.prompt("More");
    chat.fail("signInNeeded", "Please sign in.");
    follower.check(&chat);
    let last = |follower: &Follower| show(&follower.document)[7].clone();
    assert_eq!(last(&follower), "#failure SignIn Please sign in.");
    chat.prompt("Again");
    follower.check(&chat);
    assert_eq!(last(&follower), "#failure Over Please sign in.");
}

#[test]
fn notes_say_what_happened() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    let fresh =
        |why| json!({ "kind": "freshStretch", "why": why, "cleared": 1, "summarised": true });
    chat.note("The older part was summarised.", fresh("full"));
    chat.note("The agent has other tools.", fresh("newTools"));
    chat.note("It wasn't accepted any more.", fresh("repair"));
    chat.note("Go on.", json!({ "kind": "cutOff" }));
    chat.note("The model declined.", json!({ "kind": "refused" }));
    chat.note("Tools of extensions: …", json!({ "kind": "news" }));
    chat.activity(Some("Trying again in 5 s."));
    let mut expected = vec![
        "=> Go",
        "#Quiet The older part was summarised.",
        ":Quiet The agent has other tools.",
        ":Warning It wasn't accepted any more.",
        ":Quiet Go on.",
        ":Warning The model declined.",
        ":working Trying again in 5 s.",
    ];
    assert_eq!(show(&Document::new(&chat.state)), expected);

    // The turn isn't really over, so it doesn't look as if it was.
    chat.note("The agent goes on.", json!({ "kind": "steered" }));
    chat.end(1_000);
    expected[6] = ":Steered claude-opus-5.6, 1 s";
    assert_eq!(show(&Document::new(&chat.state)), expected);

    // For AHP it was cancelled, but nobody has stopped it.
    let mut chat = Chat::default();
    chat.prompt("Go");
    chat.note("Still at work.", json!({ "kind": "unfinished" }));
    chat.stop(1_000);
    let expected = [
        "=> Go",
        "#Quiet Still at work.",
        ":Unfinished claude-opus-5.6, 1 s",
    ];
    assert_eq!(show(&Document::new(&chat.state)), expected);
}

/// Parts without a name are counted. So the first one can be something else than before.
#[test]
fn a_note_can_come_again_as_another_one() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Go");
    chat.note("It repeats itself.", json!({ "kind": "repeating" }));
    follower.check(&chat);
    chat.start_again(1);
    chat.note("The model declined.", json!({ "kind": "refused" }));
    follower.check(&chat);
    assert_eq!(show(&follower.document)[1], "#Warning The model declined.");
}

/// A host can take turns back, for example if somebody goes on from an older prompt.
#[test]
fn turns_can_disappear_anywhere() {
    let mut chat = Chat::default();
    for index in 0..12 {
        chat.prompt(&format!("Prompt {index}"));
        chat.say("Reply");
        chat.end(1_000);
    }
    let all = chat.state.turns.clone();
    let mut random = Random(13);
    let mut follower = Follower::new();
    for _ in 0..300 {
        let mut turns = all.clone();
        turns.retain(|_| random.below(4) > 0);
        if random.below(4) == 0 && turns.len() > 1 {
            // That's not what a host should do, but it mustn't break anything.
            let first = turns.remove(0);
            turns.push(first);
        }
        chat.state.turns = turns;
        follower.check(&chat);
    }
}

#[test]
fn older_turns_come_before_the_others() {
    let mut chat = Chat::default();
    for index in 0..10 {
        chat.prompt(&format!("Prompt {index}"));
        chat.say("Reply");
        chat.end(1_000);
    }
    chat.forget_older(2);
    let mut follower = Follower::new();
    follower.check(&chat);
    let prompts = |document: &Document| {
        let prompts = document.prompts();
        let rows = prompts.map(|row| show_row(&document.rows()[row]));
        rows.collect::<Vec<_>>()
    };
    assert_eq!(show(&follower.document)[0], "older Waiting");
    assert_eq!(prompts(&follower.document), ["=> Prompt 8", "=> Prompt 9"]);
    assert_eq!(follower.document.wants_older(), Some("before 8"));

    let changes = follower.document.older(Older::Loading);
    follower.apply(changes);
    assert_eq!(follower.document.wants_older(), None);
    let last = follower.document.rows().last().unwrap().key;
    chat.load_older(3);
    follower.check(&chat);
    assert_eq!(prompts(&follower.document).len(), 5);
    assert_eq!(
        follower.document.find(last),
        Some(follower.document.rows().len() - 1)
    );
    assert_eq!(follower.document.wants_older(), Some("before 5"));
    chat.load_older(10);
    follower.check(&chat);
    assert_eq!(prompts(&follower.document).len(), 10);
    assert_eq!(follower.document.wants_older(), None);
}

#[test]
fn a_reply_that_starts_again_keeps_what_is_still_true() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Go");
    chat.command("one", "", 0, 100);
    chat.say("Hel");
    follower.check(&chat);
    let kept = follower.document.rows()[1].clone();
    let mut middle = Chat::default();
    middle.state.clone_from(&chat.state);
    middle
        .state
        .active_turn
        .as_mut()
        .unwrap()
        .response_parts
        .clear();
    assert!(follower.document.is_starting_again(&middle.state));

    chat.start_again(1);
    chat.say("Hello");
    assert!(!follower.document.is_starting_again(&chat.state));
    follower.check(&chat);
    assert!(kept.is_same(&follower.document.rows()[1]));
    let expected = [
        "=> Go",
        "#> Done: Run one 100 ms",
        ":text Hello",
        ":working",
    ];
    assert_eq!(show(&follower.document), expected);
}

/// The app only loads a few turns at first, and nothing is open.
#[test]
fn a_position_is_right_after_a_restart() {
    let mut chat = Chat::default();
    for turn in 0..6 {
        chat.prompt(&"line\n".repeat(turn * 20));
        let thought = chat.think("Hm");
        chat.thought(&thought, "", Some(3_000));
        chat.say("First\n\n# Title\n\n- one\n- two");
        for name in ["a", "b", "c", "d"] {
            chat.command(name, "text", 0, 100);
        }
        chat.say("Done.");
        chat.end(1_000);
    }
    let all = chat.state.clone();
    let mut before = Document::new(&all);
    let restart = |position: &Position| {
        let saved = serde_json::to_string(position).unwrap();
        let position: Position = serde_json::from_str(&saved).unwrap();
        let mut chat = Chat::default();
        chat.state.clone_from(&all);
        chat.forget_older(1);
        let mut after = Document::new(&chat.state);
        while after.find_position(&position).is_none() {
            assert!(after.older_cursor().is_some());
            chat.load_older(1);
            after.update(&chat.state);
        }
        let (row, share) = after.find_position(&position).unwrap();
        (show_row(&after.rows()[row]), share)
    };
    for row in 0..before.rows().len() {
        let position = before.position(row, 0.25).unwrap();
        assert_eq!(before.find_position(&position), Some((row, 0.25)));
        assert_eq!(restart(&position), (show_row(&before.rows()[row]), 0.25));
    }

    // What was open isn't any more, so it's at the line that stands for it.
    let is_group = |row: &Row| show_row(row).contains("group");
    let group = before.rows().iter().rposition(is_group).unwrap();
    let closed = show_row(&before.rows()[group]);
    before.toggle(before.rows()[group].key);
    before.toggle(before.rows()[group + 2].key);
    let expected = [
        ".  > Done: Run a 100 ms",
        ".  v Done: Run b 100 ms",
        ",    detail b",
        ",    detail text",
    ];
    for (row, expected) in (group + 1..).zip(expected) {
        assert_eq!(show_row(&before.rows()[row]), expected);
        let position = before.position(row, 0.25).unwrap();
        assert_eq!(restart(&position), (closed.clone(), 0.0));
    }

    let gone = before.position(0, 0.0).unwrap();
    chat.state.turns.remove(0);
    assert_eq!(Document::new(&chat.state).find_position(&gone), None);
    assert_eq!(before.position(1_000, 0.0), None);
}

/// Some models begin with an empty text. Then a group of steps has the number of that.
#[test]
fn a_position_in_a_group_is_right() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    chat.say("");
    for name in ["a.png", "b.png", "c.png"] {
        chat.look_at(name, &format!("x:/{name}"));
    }
    chat.end(1_000);
    let document = Document::new(&chat.state);
    assert!(show(&document)[2].contains("Strip"));
    for row in 0..document.rows().len() {
        let position = document.position(row, 0.25).unwrap();
        assert_eq!(document.find_position(&position), Some((row, 0.25)));
    }
}

/// Whatever happens in a chat, and however much of it comes at once.
#[test]
fn following_a_chat_is_the_same_as_reading_it() {
    let mut random = Random(7);
    for _ in 0..60 {
        let mut chat = Chat::default();
        let mut follower = Follower::new();
        follower.set_painters([Some(Painters::new()), painters(1), None][random.below(3)].clone());
        let mut talk = Talk::default();
        for _ in 0..80 {
            for _ in 0..1 + random.below(4) {
                talk.go_on(&mut chat, &mut random);
            }
            follower.check(&chat);
        }
    }
}

/// The same while the user opens and closes things. There's nothing to compare it with, but the
/// changes still have to be right.
#[test]
fn things_can_be_opened_at_any_time() {
    let mut random = Random(11);
    for _ in 0..40 {
        let mut chat = Chat::default();
        let mut follower = Follower::new();
        let mut talk = Talk::default();
        for _ in 0..80 {
            talk.go_on(&mut chat, &mut random);
            follower.update(&chat);
            let rows = follower.document.rows().iter();
            let lines = rows.filter(
                |row| matches!(&*row.content, Content::Line(line) if line.is_open.is_some()),
            );
            let lines: Vec<Key> = lines.map(|row| row.key).collect();

            if !lines.is_empty() && random.below(3) == 0 {
                let key = lines[random.below(lines.len())];
                let changes = follower.document.toggle(key);
                follower.apply(changes);
                // What's closed again may be only a part of its group from then on.
                let is_open = follower.document.is_open(key);
                assert!(follower.document.find(key).is_some() || !is_open);
            }
            let reads = follower.document.take_wanted();
            for read in reads.iter().filter(|read| read.uri.starts_with("x:/list")) {
                let result = ResourceReadResult {
                    data: any_list(&mut random).to_string(),
                    encoding: ContentEncoding::Utf8,
                    content_type: None,
                    size: None,
                };
                let changes = follower.document.loaded(read, Ok(result));
                follower.apply(changes);
            }
        }
    }
}

#[test]
fn unchanged_rows_keep_their_contents() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    for _ in 0..3 {
        chat.prompt("Go");
        for _ in 0..200 {
            chat.command("one", "text", 0, 100);
        }
        chat.say("Reply\n\nwith more");
        chat.end(1_000);
    }
    chat.prompt("Go");
    let id = chat.say("First\n\nSec");
    follower.update(&chat);
    let before = follower.document.rows().to_vec();
    chat.more(&id, "ond");
    let changes = follower.document.update(&chat.state);
    let last = before.len() - 2;
    let expected = Change {
        old: last..last + 1,
        new: 1,
    };
    assert_eq!(changes, [expected]);
    for (index, (old, new)) in before.iter().zip(follower.document.rows()).enumerate() {
        assert_eq!(Arc::ptr_eq(&old.content, &new.content), index != last);
    }
}
