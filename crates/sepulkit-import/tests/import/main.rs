//! What the importer makes of a made-up Copilot folder.

mod copilot;
mod images;
mod kill;
mod log;

use std::{
    fs,
    ops::ControlFlow,
    path::Path,
    slice,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant, UNIX_EPOCH},
};

use rusqlite::{Connection, types::ValueRef};
use sepulkit_core::{
    agent::{
        Action, CallState, Delivery, Input, Item, Limits, ModelChoice, Prompt, Setup, Status, Turn,
        TurnEnd,
    },
    id::{PromptId, SessionId},
    message::{AssistantMessage, AssistantPart, Author, Message, Part, StopReason, UserMessage},
    model::{ModelRequest, ReplyEvent},
    time::Timestamp,
};
use sepulkit_import::{
    Client, FoundState, ImportError, Imported, Importer, News, Progress, Source, Starter, Totals,
    What,
};
use sepulkit_store::{Branch, Care, Origin, Reader, Session, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

use copilot::{Copilot, Log, blob, write_everything};

/// A Sepulkit that knows this Copilot.
struct Sepulkit {
    store: Store,
    importer: Importer,
    /// Comes last, because on Windows it can only be deleted when nobody uses it any more.
    folder: TempDir,
}

impl Sepulkit {
    fn new(copilot: &Copilot) -> Self {
        let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        Self::start(folder, copilot)
    }

    fn start(folder: TempDir, copilot: &Copilot) -> Self {
        let store = Store::open_for_simulation(folder.path(), 1).unwrap();
        let own = folder.path().join("import");
        let importer = Importer::with_home(store.clone(), &own, copilot.home()).unwrap();
        Self {
            folder,
            store,
            importer,
        }
    }

    /// Sepulkit is closed, something happens to its files, and it starts again. The list of sessions is
    /// rebuilt from them.
    fn restart(self, copilot: &Copilot, change: impl FnOnce(&Path)) -> Self {
        let Self {
            folder,
            store,
            importer,
        } = self;
        drop((store, importer));
        change(folder.path());
        fs::remove_file(folder.path().join("index.db")).unwrap();
        Self::start(folder, copilot)
    }

    /// As if another version of Sepulkit had imported this session.
    fn with_version(self, version: u32, copilot: &Copilot, id: SessionId) -> Self {
        self.restart(copilot, |folder| {
            set_version(&folder.join(format!("sessions/{id}.db")), version);
        })
    }

    fn import(&self, id: SessionId) -> Result<Imported, ImportError> {
        self.importer.import(id, |_| ControlFlow::Continue(()))
    }

    fn show(&self, id: SessionId) -> Vec<String> {
        show(&self.store.read(id).unwrap())
    }
}

fn set_version(session: &Path, version: u32) {
    let db = Connection::open(session).unwrap();
    let sql = "UPDATE info SET value = json_replace(value, '$.version', ?1, '$.state', 'other')
        WHERE key IN ('import', 'extra:import')";
    assert_eq!(db.execute(sql, [version]).unwrap(), 2);
}

/// Everything that a user can see.
fn show(reader: &Reader) -> Vec<String> {
    let heads = reader.heads(None, usize::MAX).unwrap();
    let turns = heads.iter().map(|head| {
        let turn = reader.turn(head.id).unwrap().unwrap();
        assert_eq!(turn.head, *head);
        turn
    });
    turns.flat_map(|turn| show_turn(&turn)).collect()
}

fn show_parts(parts: &[Part]) -> String {
    let parts = parts.iter().map(|part| match part {
        Part::Text(text) => {
            let line = text.replace('\n', "/");
            line.chars().take(60).collect()
        }
        Part::Image { blob, .. } | Part::File { blob, .. } => format!("<{}>", &blob.0[..4]),
    });
    parts.collect::<Vec<_>>().join(" ")
}

fn show_message(message: &UserMessage) -> String {
    let author = match message.author {
        Author::User => "",
        Author::Sepulkit => "Sepulkit: ",
    };
    format!("{author}{}", show_parts(&message.parts))
}

fn show_turn(turn: &Turn) -> Vec<String> {
    let head = &turn.head;
    let effort = head.effort.as_deref().unwrap_or("-");
    let mut lines = vec![format!(
        "{} [{} {effort}]",
        show_message(&head.message),
        head.model
    )];
    lines.extend(turn.items.iter().map(|item| match item {
        Item::Text { text, .. } => format!("  {text}"),
        Item::Thinking { text, .. } => format!("  thinks: {text}"),
        Item::Note { message, why } => format!("  {why:?}: {}", show_message(message)),
        Item::FreshStretch { why, .. } => format!("  fresh: {why:?}"),
        Item::Failed(failure) => format!("  failed: {}", failure.message),
        Item::Changed(changed) => panic!("nobody has looked at this: {changed:?}"),
        Item::Call(call) => {
            let CallState::Ended(result) = &call.state else {
                panic!("{call:?} hasn't ended");
            };
            let title = call.title.as_deref().unwrap_or(&call.tool);
            let error = if result.is_error { " error" } else { "" };
            let end = format!("{:?}{error}", result.end);
            let details = match result.details.is_null() {
                true => String::new(),
                false => format!(" {}", result.details),
            };
            format!(
                "  > {title} | {end}: {}{details}",
                show_parts(&result.parts)
            )
        }
    }));
    let ended = head.ended.as_ref().expect("it has an end");
    lines.push(match &ended.end {
        TurnEnd::Failed(failure) => format!("= Failed: {}", failure.message),
        end => format!("= {end:?} after {}s", ended.took.as_secs()),
    });
    lines
}

#[test]
fn everything_that_can_be_shown() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    write_everything(&mut log);
    let sepulkit = Sepulkit::new(&copilot);
    let imported = sepulkit.import(log.id).unwrap();
    assert_eq!((imported.session, imported.what), (log.id, What::New));

    let [screenshot, picture] = [b"screenshot".as_slice(), b"picture"].map(blob);
    let unknown = "Outcome unknown: Copilot has no result for this. It may have";
    let expected = [
        format!(
            "Look at this./Please./Attached: C:\\work\\a.txt <{}> Attached: C:\\work\\gone.png \
             [An image was here, but Copilot hasn't kept it.] [m-1 high]",
            &screenshot.0[..4]
        ),
        "  thinks: Hm.".into(),
        "  I'll look.".into(),
        format!(
            "  > Read src\\main.rs | Finished: fn main() {{}} <{}> [An image was here, but Copilot \
             hasn't kept it.]",
            &picture.0[..4]
        ),
        "  > Run tests | Finished error: 1 test failed It failed. {\"exit_code\":101}".into(),
        "  > Edit b.rs | Finished: Done {\"diff\":\"diff --git a/b.rs b/b.rs\\n+x\"}".into(),
        "  It's fine.".into(),
        "= Completed after 12s".into(),
        "Now the other one. [m-1 high]".into(),
        format!("  > Wait | Unknown error: {unknown}"),
        "= Steered after 2s".into(),
        "Faster! [m-1 high]".into(),
        "= Stopped after 1s".into(),
        "Ask the others. [m-2 -]".into(),
        "  > Start an agent: Look for bugs | Finished: No bugs.".into(),
        "  > Start an agent: Write tests | Finished: Written.".into(),
        "  Prompt: Sepulkit: A shell is done.".into(),
        "  failed: No network.".into(),
        "  Both are done.".into(),
        "  fresh: Full".into(),
        "= Completed after 21s".into(),
        "How is it going? [m-2 -]".into(),
        "  CutOff: Sepulkit: Copilot told the agent to go on, because it wasn't done yet.".into(),
        "  > Finish the task | Finished: (No output.)".into(),
        "  All tests pass.".into(),
        "= Completed after 5s".into(),
        "One more thing. [m-2 -]".into(),
        "  > Do it | Unfinished error: This was still running in Copilot when Sepulkit looked."
            .into(),
        "  Unfinished: Sepulkit: The agent was still working on this in Copilot when Sepulkit"
            .into(),
        "= Unfinished after 2s".into(),
    ];
    let shown = sepulkit.show(log.id);
    assert_eq!(shown, expected, "\n{}", shown.join("\n"));
    for (content, blob) in [("screenshot", screenshot), ("picture", picture)] {
        assert_eq!(sepulkit.store.blobs().read(&blob).unwrap(), content);
    }

    let reader = sepulkit.store.read(log.id).unwrap();
    let branches = reader.branches().unwrap();
    let shown = branches.iter().map(|branch| {
        let reader = sepulkit.store.branch(log.id, branch.id).unwrap();
        (branch.title.as_str(), show(&reader))
    });
    let expected = [
        (
            "Bug hunter",
            vec!["Look. [ -]", "  No bugs.", "= Completed after 4s"],
        ),
        (
            "general-purpose",
            vec![
                "Write. [m-3 -]",
                "  > Search for test | Finished: 3 matches",
                "= Failed: Too many tests.",
            ],
        ),
        (
            "Sub-agent",
            vec![
                "Sepulkit: The agent went on by itself. [ -]",
                "  Hello.",
                "= Completed after 1s",
            ],
        ),
    ];
    let shown: Vec<_> = shown.collect();
    for ((title, shown), expected) in shown.iter().zip(expected) {
        assert_eq!(
            (*title, shown.iter().map(String::as_str).collect()),
            expected
        );
    }
    assert_eq!(shown.len(), 3);
    let calls = branches.iter().map(|branch| match branch.origin {
        Origin::Agent { call, caller } => {
            assert_eq!(caller, None);
            call.is_some()
        }
        Origin::Left { .. } => panic!("nobody has gone back"),
    });
    assert_eq!(calls.collect::<Vec<_>>(), [true, true, false]);

    let info = reader.info().unwrap();
    assert_eq!(info.title, "Session 1");
    assert_eq!(info.folder, Path::new("C:\\work\\project"));
    let source = Source::of(&info).unwrap();
    assert_eq!(
        (source.from.as_str(), source.client),
        ("copilot", Client::Cli)
    );
    let totals = source.totals;
    assert_eq!(totals, imported.totals);
    assert_eq!(
        totals.missing().unwrap(),
        "Missing: 2 images that Copilot hasn't kept."
    );
    assert_eq!(Totals::default().missing(), None);
    let left_out = totals
        .left_out
        .iter()
        .map(|(kind, count)| (kind.as_str(), *count));
    let expected = [
        ("hidden messages", 1),
        ("hook.start", 1),
        ("something.new", 1),
        ("system.message", 1),
    ];
    assert_eq!(left_out.collect::<Vec<_>>(), expected);
    let expected = Totals {
        events: 56,
        turns: 9,
        replies: 11,
        calls: 9,
        notes: 2,
        summaries: 1,
        images: 2,
        agents: 3,
        empty_replies: 2,
        calls_without_result: 2,
        images_missing: 2,
        left_out: totals.left_out.clone(),
        ..Totals::default()
    };
    assert_eq!(totals, expected);
}

/// Nothing has failed if Copilot is still at work, or if it was closed before the agent was done.
#[test]
fn an_unfinished_turn_isnt_a_failure() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("Build it.");
    let run = json!({ "command": "build", "description": "Build" });
    log.call("1", "powershell", run);
    let (sepulkit, id) = (Sepulkit::new(&copilot), log.id);
    let import = || {
        sepulkit.import(id).unwrap();
        let status = sepulkit.store.read(id).unwrap().info().unwrap().status;
        assert_eq!(status, Status::Idle);
        sepulkit.show(id)[1..].to_vec()
    };
    let running = [
        "  > Build | Unfinished error: This was still running in Copilot when Sepulkit looked.",
        "  Unfinished: Sepulkit: The agent was still working on this in Copilot when Sepulkit",
        "= Unfinished after 2s",
    ];
    assert_eq!(import(), running);

    log.add("session.shutdown", json!({}));
    let closed = [
        "  > Build | Unknown error: Outcome unknown: Copilot has no result for this. It may have",
        "  Unfinished: Sepulkit: Copilot was closed while the agent was working on this.",
        "= Unfinished after 2s",
    ];
    assert_eq!(import(), closed);

    log.add("session.resume", json!({}));
    log.prompt("Go on.");
    log.reply("It's built.");
    let shown = import();
    assert_eq!(shown[..3], closed);
    assert_eq!(shown[4..], ["  It's built.", "= Completed after 1s"]);
}

/// All rows of all sessions and branches, except for what an import leaves for the next one in a
/// branch. That one counts the events until the branch last changed.
fn dump(folder: &Path) -> Vec<String> {
    let mut files = vec![folder.join("sessions"), folder.join("branches")];
    let mut lines = Vec::new();
    while let Some(path) = files.pop() {
        if path.is_dir() {
            let entries = fs::read_dir(&path).unwrap();
            files.extend(entries.map(|entry| entry.unwrap().path()));
            files.sort();
            continue;
        }
        if path.extension().is_none_or(|end| end != "db") {
            continue;
        }
        let is_branch = path.components().any(|part| part.as_os_str() == "branches");
        lines.push(path.file_name().unwrap().to_str().unwrap().to_owned());
        let db = Connection::open(&path).unwrap();
        for table in [
            "log", "turns", "prompts", "calls", "blobs", "info", "branches",
        ] {
            let mut rows = db.prepare(&format!("SELECT * FROM {table}")).unwrap();
            let columns = rows.column_count();
            let mut rows = rows.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                let values = (0..columns).map(|column| match row.get_ref(column).unwrap() {
                    ValueRef::Text(text) => String::from_utf8(text.to_vec()).unwrap(),
                    value => format!("{value:?}"),
                });
                let line = format!("{table} {}", values.collect::<Vec<_>>().join(" | "));
                if !(is_branch && line.starts_with("info import |")) {
                    lines.push(line);
                }
            }
        }
    }
    lines
}

fn assert_same(found: &Sepulkit, expected: &Sepulkit, when: &str) {
    let [found, expected] = [found, expected].map(|sepulkit| dump(sepulkit.folder.path()));
    assert_same_rows(&found, &expected, when);
}

fn assert_same_rows(found: &[String], expected: &[String], when: &str) {
    for (found, expected) in found.iter().zip(expected) {
        assert_eq!(found, expected, "{when}");
    }
    assert_eq!(found.len(), expected.len(), "{when}");
}

/// At any moment, someone could import a session that Copilot is still writing.
#[test]
fn two_imports_are_as_good_as_one() {
    import_twice(|_, log| write_everything(log));
}

fn import_twice(write: impl Fn(&Copilot, &mut Log)) {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    write(&copilot, &mut log);
    let text = log.text();
    let at_once = Sepulkit::new(&copilot);
    at_once.import(log.id).unwrap();
    let modified = fs::metadata(log.file()).unwrap().modified().unwrap();

    let ends = text.iter().enumerate().filter(|(_, byte)| **byte == b'\n');
    // Before or after the end of a line, or in the middle of the next one.
    let cuts = ends
        .zip([0, 1, 90].into_iter().cycle())
        .map(|((end, _), more)| end + more);
    for cut in cuts.filter(|cut| cut + 1 < text.len()) {
        fs::write(log.file(), &text[..cut]).unwrap();
        let sepulkit = Sepulkit::new(&copilot);
        let first = sepulkit.import(log.id);
        // Without a prompt, there's nothing to list.
        let is_empty = matches!(first, Err(ImportError::NotFound | ImportError::Empty));
        assert!(is_empty || first.is_ok(), "{first:?} at {cut}");

        // The recent part already shows the same as what's imported then.
        if first.is_ok() {
            let recent = sepulkit.importer.recent(log.id).unwrap();
            let reader = sepulkit.store.read(log.id).unwrap();
            let turns = recent.turns.len();
            let heads = reader.heads(None, turns).unwrap();
            assert_eq!(
                recent.has_older,
                reader.heads(None, 99).unwrap().len() > turns
            );
            let imported = heads.iter().map(|it| reader.turn(it.id).unwrap().unwrap());
            assert_eq!(recent.turns, imported.collect::<Vec<_>>(), "at {cut}");
        }

        fs::write(log.file(), &text).unwrap();
        fs::File::options()
            .write(true)
            .open(log.file())
            .unwrap()
            .set_modified(modified)
            .unwrap();
        let second = sepulkit.import(log.id).unwrap();
        let what = if is_empty { What::New } else { What::Updated };
        assert_eq!(second.what, what);
        assert_same(&sepulkit, &at_once, &format!("at {cut}"));
        assert_eq!(sepulkit.import(log.id).unwrap().what, What::Unchanged);
    }
}

/// The host dies after it has saved what the sub-agents did, but before it has saved the session.
#[test]
fn a_crash_between_the_files_does_no_harm() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    write_everything(&mut log);
    let text = log.text();
    let modified = fs::metadata(log.file()).unwrap().modified().unwrap();
    // The first import ends while two of them are at work.
    let part = first_part(&text);
    fs::write(log.file(), part).unwrap();
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(log.id).unwrap();
    let own = [format!("sessions/{}.db", log.id), "index.db".into()];
    let own = own.map(|name| sepulkit.folder.path().join(name));
    let half = own.each_ref().map(|file| fs::read(file).unwrap());
    fs::write(log.file(), &text).unwrap();
    sepulkit.import(log.id).unwrap();
    let Sepulkit {
        folder,
        store,
        importer,
    } = sepulkit;
    drop((store, importer));
    for (file, content) in own.iter().zip(half) {
        fs::write(file, content).unwrap();
    }
    fs::write(folder.path().join(format!("branches/{}/torn", log.id)), "").unwrap();
    let scratch = folder.path().join("import/scratch/left over");
    fs::create_dir(&scratch).unwrap();

    let file = fs::File::options().write(true).open(log.file()).unwrap();
    file.set_modified(modified).unwrap();
    let at_once = Sepulkit::new(&copilot);
    at_once.import(log.id).unwrap();
    let sepulkit = Sepulkit::start(folder, &copilot);
    assert!(!scratch.exists());
    assert_eq!(sepulkit.import(log.id).unwrap().what, What::Updated);
    assert_same(&sepulkit, &at_once, "");
}

/// `versions/*.jsonl` are logs, and `versions/*.json` is what earlier versions of Sepulkit had left
/// for the next import when only a part of the log was there. **Never change these files.** If
/// this fails, count up `VERSION` in `import.rs`, so that everything is imported again.
///
/// After that, or when there's more to remember, add another pair:
///
/// ```sh
/// SEPULKIT_WRITE_VERSION=2027-01-31 cargo test -p sepulkit-import --test import
/// ```
#[test]
fn what_earlier_versions_have_left_is_understood() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/import/versions");
    let left = |sepulkit: &Sepulkit, id| {
        let session = sepulkit.folder.path().join(format!("sessions/{id}.db"));
        Connection::open(session).unwrap()
    };
    if let Ok(name) = std::env::var("SEPULKIT_WRITE_VERSION") {
        let copilot = Copilot::new();
        let mut log = copilot.session(1);
        write_everything(&mut log);
        let text = log.text();
        // Both sub-agents are still at work then.
        let part = first_part(&text);
        fs::write(log.file(), part).unwrap();
        let sepulkit = Sepulkit::new(&copilot);
        sepulkit.import(log.id).unwrap();
        let sql = "SELECT value FROM info WHERE key = 'import'";
        let state: String = left(&sepulkit, log.id)
            .query_row(sql, [], |row| row.get(0))
            .unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(format!("{name}.jsonl")), text).unwrap();
        fs::write(folder.join(format!("{name}.json")), state).unwrap();
    }

    let mut current = 0;
    for file in fs::read_dir(&folder).unwrap() {
        let file = file.unwrap().path();
        if file.extension().is_none_or(|end| end != "jsonl") {
            continue;
        }
        println!("{}", file.display());
        let text = fs::read(&file).unwrap();
        let state = fs::read_to_string(file.with_extension("json")).unwrap();
        let copilot = Copilot::new();
        let log = copilot.session(1);
        fs::write(log.file(), &text).unwrap();
        let modified = fs::metadata(log.file()).unwrap().modified().unwrap();
        let at_once = Sepulkit::new(&copilot);
        at_once.import(log.id).unwrap();

        let part = first_part(&text);
        fs::write(log.file(), part).unwrap();
        let sepulkit = Sepulkit::new(&copilot);
        sepulkit.import(log.id).unwrap();
        let session = left(&sepulkit, log.id);
        let sql = "SELECT value FROM info WHERE key = 'import'";
        let own: String = session.query_row(sql, [], |row| row.get(0)).unwrap();
        let own: Value = serde_json::from_str(&own).unwrap();
        let mut state: Value = serde_json::from_str(&state).unwrap();
        let is_current = state["version"] == own["version"];
        if !is_current {
            // This version may have written more or fewer records.
            state["last"] = own["last"].clone();
        }
        let sql = "UPDATE info SET value = ?1 WHERE key = 'import'";
        session.execute(sql, [state.to_string()]).unwrap();
        drop(session);
        fs::write(log.file(), &text).unwrap();
        let file = fs::File::options().write(true).open(log.file()).unwrap();
        file.set_modified(modified).unwrap();
        let mut start = None;
        let watch = |progress: Progress| {
            start = start.or(Some(progress.done));
            ControlFlow::Continue(())
        };
        sepulkit.importer.import(log.id, watch).unwrap();
        // What another version of the converter has made of it is made again.
        let expected = if is_current { part.len() as u64 } else { 0 };
        assert_eq!(start, Some(expected));
        assert_same(&sepulkit, &at_once, "");
        current += usize::from(is_current);
    }
    assert!(current > 0, "write down what this version leaves");
}

/// Another version may understand more of a log, or remember something else.
#[test]
fn an_import_of_another_version_is_replaced_or_left_alone() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    write_everything(&mut log);
    let at_once = Sepulkit::new(&copilot);
    at_once.import(log.id).unwrap();
    let as_from = |version| {
        let sepulkit = Sepulkit::new(&copilot);
        sepulkit.import(log.id).unwrap();
        sepulkit.with_version(version, &copilot, log.id)
    };
    let state = |sepulkit: &Sepulkit| sepulkit.importer.list().unwrap().sessions[0].state.clone();

    let sepulkit = as_from(0);
    assert_eq!(state(&sepulkit), FoundState::Outdated);
    assert_eq!(sepulkit.import(log.id).unwrap().what, What::Updated);
    assert_same(&sepulkit, &at_once, "");

    let sepulkit = as_from(99);
    assert_eq!(state(&sepulkit), FoundState::Imported);
    assert_eq!(sepulkit.import(log.id).unwrap().what, What::Unchanged);
    let shown = sepulkit.show(log.id);
    log.prompt("New");
    assert!(matches!(sepulkit.import(log.id), Err(ImportError::Newer)));
    assert_eq!(sepulkit.show(log.id), shown);
}

fn long_context(sepulkit: &Sepulkit, id: SessionId) -> Option<bool> {
    sepulkit.open(id).agent().model().long_context
}

#[test]
fn a_session_keeps_the_context_that_it_had_in_copilot() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    let sepulkit = Sepulkit::new(&copilot);
    let mut import = |kind: &str, data: Value| {
        log.add(kind, data);
        log.prompt("Go on");
        log.reply("OK");
        sepulkit.import(log.id).unwrap();
        long_context(&sepulkit, log.id)
    };
    let change = |tier: Value| json!({ "newModel": "m-1", "contextTier": tier });
    let resume = |tier: Value| json!({ "selectedModel": "m-1", "contextTier": tier });

    assert_eq!(import("hook.start", json!({})), None);
    let long = import("session.model_change", change("long_context".into()));
    assert_eq!(long, Some(true));
    // Without a model, it doesn't say anything about it.
    let same = json!({ "contextTier": "default" });
    assert_eq!(import("session.resume", same), Some(true));
    let normal = import("session.resume", resume("default".into()));
    assert_eq!(normal, Some(false));
    // Nobody has chosen anything here.
    assert_eq!(import("session.resume", resume(Value::Null)), None);
    let new = import("session.model_change", change("something new".into()));
    assert_eq!(new, None);
}

/// Earlier versions didn't look at this. Nothing else changes, and what the user has gone on with
/// stays as it is.
#[test]
fn sessions_from_earlier_versions_get_their_context() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    let resume = json!({ "selectedModel": "m-1", "contextTier": "long_context" });
    log.add("session.resume", resume);
    log.prompt("One");
    log.reply("OK");
    let id = log.id;
    let at_once = Sepulkit::new(&copilot);
    at_once.import(id).unwrap();
    let as_before = || {
        let sepulkit = Sepulkit::new(&copilot);
        sepulkit.import(id).unwrap();
        sepulkit.restart(&copilot, |folder| {
            let db = Connection::open(folder.join(format!("sessions/{id}.db"))).unwrap();
            // The rest of the log stays as it is, so there's no point in changing it here.
            for sql in [
                "UPDATE log SET body = replace(body, ',\"long_context\":true', ''),
                    bulk = replace(bulk, ',\"long_context\":true', '')
                    WHERE kind = 'stretch_started'",
                "UPDATE info SET value = json_remove(value, '$.state.main.long_context')
                    WHERE key = 'import'",
                "UPDATE info SET value = json_replace(value, '$.version', 2)
                    WHERE key = 'extra:import'",
            ] {
                assert!(db.execute(sql, []).unwrap() > 0, "{sql}");
            }
        })
    };
    let state = |sepulkit: &Sepulkit| sepulkit.importer.list().unwrap().sessions[0].state.clone();

    let sepulkit = as_before();
    assert_eq!(long_context(&sepulkit, id), None);
    assert_eq!(state(&sepulkit), FoundState::Outdated);
    assert_eq!(sepulkit.import(id).unwrap().what, What::Unchanged);
    assert_same(&sepulkit, &at_once, "");
    assert_eq!(state(&sepulkit), FoundState::Imported);

    let sepulkit = as_before();
    sepulkit.prompt(id, "In Sepulkit");
    for _ in 0..2 {
        let imported = sepulkit.import(id).unwrap();
        assert_eq!((imported.session, imported.what), (id, What::Unchanged));
        assert_eq!(state(&sepulkit), FoundState::Imported);
        // It's new, but nobody sees it.
        log.add("session.shutdown", json!({}));
        assert_eq!(state(&sepulkit), FoundState::Outdated);
    }
    assert_eq!(sepulkit.store.list().unwrap().len(), 1);
}

/// A newer Sepulkit would import everything once more. That's no reason to have a session twice.
#[test]
fn an_update_of_sepulkit_makes_no_copies() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    let id = log.id;
    log.prompt("One");
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(id).unwrap();
    sepulkit.prompt(id, "In Sepulkit");
    let sepulkit = sepulkit.restart(&copilot, |folder| {
        let db = Connection::open(folder.join(format!("sessions/{id}.db"))).unwrap();
        let sql = "UPDATE info SET value = json_replace(value, '$.version', 2)
            WHERE key IN ('import', 'extra:import')";
        assert_eq!(db.execute(sql, []).unwrap(), 2);
    });
    log.add("session.shutdown", json!({}));
    let imported = sepulkit.import(id).unwrap();
    assert_eq!((imported.session, imported.what), (id, What::Unchanged));
    log.prompt("Two");
    assert_eq!(sepulkit.import(id).unwrap().what, What::Copied);
}

#[test]
fn the_newest_choice_in_copilot_counts_for_new_sessions() {
    let copilot = Copilot::new();
    let choices = [json!("default"), json!("long_context"), Value::Null];
    for (number, tier) in (1..).zip(choices) {
        let mut log = copilot.session(number);
        let change = json!({ "newModel": "m-1", "contextTier": tier });
        log.add("session.model_change", change);
        log.prompt("Hi");
        let time = UNIX_EPOCH + Duration::from_secs(1_700_000_000 + number as u64);
        let file = fs::File::options().append(true).open(log.file()).unwrap();
        file.set_modified(time).unwrap();
    }
    let sepulkit = Sepulkit::new(&copilot);
    let (sender, news) = mpsc::channel();
    let background = sepulkit
        .importer
        .start(false, move |news| sender.send(news).unwrap());
    let mut found = Vec::new();
    loop {
        match news.recv_timeout(Duration::from_secs(60)).unwrap() {
            News::LongContext(is_wanted) => found.push(is_wanted),
            News::Finished { .. } => break,
            _ => {}
        }
    }
    drop(background);
    assert_eq!(found, [true]);
}

/// Everything before the first sub-agent has said what it found.
fn first_part(text: &[u8]) -> &[u8] {
    let is_it = |line: &&[u8]| line.windows(9).any(|part| part == b"No bugs.\"");
    let lines = text.split_inclusive(|byte| *byte == b'\n');
    let length = lines.take_while(|line| !is_it(line)).map(<[u8]>::len).sum();
    &text[..length]
}

#[test]
fn nothing_in_a_log_can_stop_an_import() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("Hi");
    log.raw("nonsense\n\n{\"type\":\"user.message\",\"data\":\n[]\n");
    log.raw(b"\xff\xfe\n");
    log.raw("{\"type\":\"assistant.message\",\"data\":{\"content\":\"Half \\ud83d of it\"}}\n");
    log.raw(b"{\"data\":{\"content\":\"A bad \xff byte\"},\"type\":\"assistant.message\"}\r\n");
    log.add(
        "assistant.message",
        json!({ "content": "Fine", "toolRequests": { "a": 1 } }),
    );
    log.add(
        "user.message",
        json!({ "content": [1], "attachments": [7], "delivery": {} }),
    );
    log.add(
        "tool.execution_complete",
        json!({ "toolCallId": "never", "result": 5 }),
    );
    log.add(
        "tool.execution_start",
        json!({ "toolCallId": "x", "toolName": "view" }),
    );
    log.add("assistant.message", json!(null));
    log.add(
        "session.binary_asset",
        json!({ "assetId": "sha256:0", "data": "?" }),
    );
    // Somebody is writing this at the moment.
    let line = log.line(None, "assistant.message", json!({ "content": "Later" }));
    log.raw(&line[..60]);

    let sepulkit = Sepulkit::new(&copilot);
    let totals = sepulkit.import(log.id).unwrap().totals;
    let expected = [
        "Hi [m-1 high]",
        "  Half \u{fffd} of it",
        "  A bad \u{fffd} byte",
        "  Fine",
        "= Completed after 1s",
        "(An empty message.) [m-1 high]",
        "  > View | Unknown error: Outcome unknown: Copilot has no result for this. It may have",
        "= Completed after 3s",
    ];
    let shown = sepulkit.show(log.id);
    assert_eq!(shown, expected, "\n{}", shown.join("\n"));
    assert_eq!((totals.unreadable, totals.late_results), (4, 1));
    assert_eq!(totals.surprises, 5);

    log.raw(&line[60..]);
    assert_eq!(sepulkit.import(log.id).unwrap().what, What::Updated);
    let shown = sepulkit.show(log.id);
    assert_eq!(shown[7..], ["  Later", "= Completed after 5s"]);
}

const NOW: Timestamp = Timestamp(1_900_000_000_000);

impl Sepulkit {
    /// Opens a session as the host does.
    fn open(&self, id: SessionId) -> Session {
        let setup = Setup {
            system: "You are Sepulkit.".into(),
            trust: Default::default(),
            tools: Arc::from([]),
            earlier: Arc::default(),
            limits: Limits::default(),
        };
        let (mut session, _) = self.store.session(id, setup, NOW).unwrap();
        session.handle(NOW, Input::Release).unwrap();
        session
    }

    /// The user goes on with a session. Returns what the model got.
    fn prompt(&self, id: SessionId, text: &str) -> ModelRequest {
        let mut session = self.open(id);
        let prompt = Prompt {
            id: PromptId(Uuid::from_u128(NOW.0.into())),
            message: UserMessage {
                author: Author::User,
                parts: vec![Part::Text(text.into())],
            },
            delivery: Delivery::Queue,
            model: None,
            extra: Value::Null,
            work: None,
            from_agent: false,
            by: None,
            ended: None,
            silent: None,
            missing: None,
        };
        let output = session.handle(NOW, Input::Prompt(prompt)).unwrap();
        let mut asks = output
            .actions
            .into_iter()
            .filter_map(|action| match action {
                Action::Ask { id, request } => Some((id, request)),
                _ => None,
            });
        let (request, sent) = asks.next().expect("it asks the model");
        let reply = AssistantMessage {
            model: "k".into(),
            parts: vec![AssistantPart::Text("Sure.".into())],
            native: None,
            stop: StopReason::EndTurn,
            usage: None,
        };
        let event = ReplyEvent::Finished(Box::new(reply));
        session
            .handle(NOW, Input::Reply { request, event })
            .unwrap();
        sent
    }

    /// Only the prompts.
    fn prompts(&self, id: SessionId) -> Vec<String> {
        let shown = self.show(id).into_iter();
        let heads = shown.filter(|line| !line.starts_with([' ', '=']));
        heads
            .map(|line| line.split(" [").next().unwrap().to_owned())
            .collect()
    }
}

#[test]
fn the_model_knows_what_has_happened() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    write_everything(&mut log);
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(log.id).unwrap();
    let request = sepulkit.prompt(log.id, "Go on.");
    assert_eq!(&*request.system, "You are Sepulkit.");
    let history = request.history.iter().map(|message| match &**message {
        Message::User(message) => show_message(message),
        Message::Assistant(reply) => match &reply.parts[..] {
            [AssistantPart::Text(text)] => format!("> {text}"),
            parts => panic!("{parts:?}"),
        },
        Message::ToolResult(result) => panic!("{result:?}"),
    });
    let history: Vec<String> = history.collect();
    let way_back = format!("run `sepulkit image {}`", &blob(b"screenshot").0[..8]);
    let Message::User(first) = &*request.history[0] else {
        panic!("{:?}", request.history[0]);
    };
    let has_way_back = |part: &Part| matches!(part, Part::Text(text) if text.contains(&way_back));
    assert!(first.parts.iter().any(has_way_back), "{first:?}");
    // `show_parts` leaves out the end of each text.
    let expected = [
        "Look at this./Please./Attached: C:\\work\\a.txt \
         [You saw an image here. To see it again, run `sepulkit image \
         Attached: C:\\work\\gone.png [An image was here, but Copilot hasn't kept it.]",
        "Now the other one.",
        "Faster!",
        "Sepulkit: The user stopped you here. Don't go on with this unless they",
        "Ask the others.",
        "Sepulkit: This conversation began in GitHub Copilot, and now it goes o",
        "[From another agent, \"Boss\":] How is it going?",
        "Sepulkit: Copilot told the agent to go on, because it wasn't done yet.",
        "> All tests pass.",
        "Sepulkit: What the tools of GitHub Copilot did next://- Finish the tas",
        "One more thing.",
        "Sepulkit: What the tools of GitHub Copilot did next://- Do it/`powersh",
        "Sepulkit: The agent was still working on this in Copilot when Sepulkit",
        "Go on.",
    ];
    assert_eq!(history, expected, "\n{}", history.join("\n"));
    let summary = request.history.iter().find_map(|message| match &**message {
        Message::User(UserMessage { parts, .. }) => match &parts[0] {
            Part::Text(text) if text.starts_with("This conversation") => Some(text),
            _ => None,
        },
        _ => None,
    });
    assert!(summary.unwrap().contains("All is well so far."));
}

/// A session that's too long for any model. At its start, the user has decided some things.
fn write_too_much(copilot: &Copilot) -> Log {
    let mut log = copilot.session(1);
    log.prompt("Use UTC for all charts.");
    let mut ask = |id: &str, arguments: Value, answer: &str| {
        log.call(id, "ask_user", arguments);
        log.result(id, answer);
    };
    let question = json!({ "question": "Which format?", "choices": ["PNG", "SVG"] });
    ask("1", question, "User selected: SVG");
    let size = json!({ "type": "string", "title": "Size", "description": "In pixels",
        "oneOf": [{ "const": "s", "title": "Small" }, { "const": "l", "title": "Large" }] });
    let form = json!({ "properties": { "size": size } });
    let form = json!({ "message": "How large?", "requestedSchema": form });
    ask("2", form, "User responded: l");
    // Copilot answers these by itself while it works alone.
    let alone = "The user is not available to respond and will review your work later.";
    ask("3", json!({ "question": "Which color?" }), alone);
    let alone = format!("User responded: {alone}");
    ask("4", json!({ "question": "Which font?" }), &alone);
    log.reply("Done.");
    for number in 0..150 {
        log.prompt(&format!("Now chart number {number}."));
        log.reply(&"lorem ipsum ".repeat(500));
    }
    log
}

/// The messages with which the next request begins.
fn beginning(sepulkit: &Sepulkit, id: SessionId) -> Vec<String> {
    let request = sepulkit.prompt(id, "Go on.");
    let users = request
        .history
        .iter()
        .map_while(|message| match &**message {
            Message::User(UserMessage { author, parts }) => match &parts[..] {
                [Part::Text(text)] => Some(format!("{author:?}: {text}")),
                parts => panic!("{parts:?}"),
            },
            _ => None,
        });
    users.collect()
}

const DECIDED: [&str; 6] = [
    "User: Use UTC for all charts.",
    "Sepulkit: Before the user's next prompt, you had asked:\nWhich format?\n- PNG\n- SVG",
    "User: SVG",
    "Sepulkit: Before the user's next prompt, you had asked:\nHow large?\nsize: Size. In pixels\n- s: \
     Small\n- l: Large",
    "User: l",
    "User: Now chart number 0.",
];

#[test]
fn what_the_user_has_decided_is_never_too_old() {
    let copilot = Copilot::new();
    let log = write_too_much(&copilot);
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(log.id).unwrap();
    assert_eq!(beginning(&sepulkit, log.id)[..DECIDED.len()], DECIDED);
}

/// Nothing is new in Copilot, but earlier versions of Sepulkit had left these prompts out.
#[test]
fn sessions_from_earlier_versions_get_all_prompts_back() {
    let copilot = Copilot::new();
    let id = write_too_much(&copilot).id;
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(id).unwrap();
    let sepulkit = sepulkit.restart(&copilot, |folder| {
        let db = Connection::open(folder.join(format!("sessions/{id}.db"))).unwrap();
        for sql in [
            "UPDATE log SET bulk = replace(bulk, 'Use UTC for all charts.', 'Gone.')
                WHERE kind = 'stretch_started'",
            "UPDATE info SET value = json_replace(value, '$.version', 4)
                WHERE key = 'extra:import'",
        ] {
            assert_eq!(db.execute(sql, []).unwrap(), 1, "{sql}");
        }
    });
    let state = || sepulkit.importer.list().unwrap().sessions[0].state.clone();
    assert_eq!(state(), FoundState::Outdated);
    assert_eq!(sepulkit.import(id).unwrap().what, What::Unchanged);
    assert_eq!(state(), FoundState::Imported);
    assert_eq!(beginning(&sepulkit, id)[..DECIDED.len()], DECIDED);
}

#[test]
fn going_on_in_both_programs_makes_two_sessions() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    let mut say = |text: &str| {
        log.prompt(text);
        log.reply("OK");
    };
    let id = SessionId(Uuid::from_u128(1));
    say("One");
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(id).unwrap();

    // Only choosing another model isn't going on.
    let model = ModelChoice::unknown("k");
    sepulkit
        .open(id)
        .handle(NOW, Input::UseModel(model.clone()))
        .unwrap();
    say("One and a half");
    sepulkit.import(id).unwrap();
    say("Two");
    assert_eq!(sepulkit.import(id).unwrap().what, What::Updated);
    assert_eq!(sepulkit.prompts(id), ["One", "One and a half", "Two"]);
    assert_eq!(*sepulkit.open(id).agent().model(), model);

    sepulkit.prompt(id, "In Sepulkit");
    let mine = sepulkit.show(id);
    assert_eq!(sepulkit.prompts(id)[2..], ["Two", "In Sepulkit"]);
    let imported = sepulkit.import(id).unwrap();
    assert_eq!((imported.session, imported.what), (id, What::Unchanged));

    say("Three");
    // It doesn't matter that the user still has it open.
    let open = sepulkit.open(id);
    let imported = sepulkit.import(id).unwrap();
    drop(open);
    let copy = imported.session;
    assert_eq!(imported.what, What::Copied);
    assert_ne!(copy, id);
    assert_eq!(sepulkit.prompts(copy)[2..], ["Two", "Three"]);
    assert_eq!(sepulkit.show(id), mine);
    let info = sepulkit.store.read(copy).unwrap().info().unwrap();
    assert_eq!(info.title, "Session 1 (from Copilot)");

    // From now on, the copy gets what's new. Its ID is as good as the one of the original.
    assert_eq!(sepulkit.import(copy).unwrap().what, What::Unchanged);
    say("Four");
    let imported = sepulkit.import(copy).unwrap();
    assert_eq!((imported.session, imported.what), (copy, What::Updated));
    assert_eq!(sepulkit.prompts(copy)[2..], ["Two", "Three", "Four"]);
    assert_eq!(sepulkit.show(id), mine);
    assert_eq!(
        sepulkit.importer.list().unwrap().sessions[0].state,
        FoundState::Imported
    );

    // What nobody sees isn't worth another copy.
    sepulkit.prompt(copy, "In Sepulkit");
    drop(say);
    log.add("session.shutdown", json!({}));
    let imported = sepulkit.import(id).unwrap();
    assert_eq!((imported.session, imported.what), (copy, What::Unchanged));
    assert_eq!(
        sepulkit.importer.list().unwrap().sessions[0].state,
        FoundState::Imported
    );
    assert_eq!(sepulkit.store.list().unwrap().len(), 2);
}

/// There's one session from Sepulkit and one from Copilot, and the user only wants one of them.
#[test]
fn one_of_two_copies_can_be_deleted() {
    for wants_the_copy in [true, false] {
        let copilot = Copilot::new();
        let mut log = copilot.session(1);
        let id = log.id;
        log.prompt("One");
        let sepulkit = Sepulkit::new(&copilot);
        sepulkit.import(id).unwrap();
        sepulkit.prompt(id, "In Sepulkit");
        log.prompt("Two");
        let copy = sepulkit.import(id).unwrap().session;
        let delete = |id| {
            sepulkit.importer.leave_out(id, true).unwrap();
            sepulkit.store.delete(id).unwrap();
        };
        let found = || sepulkit.importer.list().unwrap().sessions.remove(0);
        assert_eq!((found().id, found().state), (copy, FoundState::Imported));

        if wants_the_copy {
            // It still gets what's new.
            delete(id);
            log.prompt("Three");
            assert_eq!((found().id, found().is_left_out), (copy, false));
            assert_eq!(sepulkit.import(id).unwrap().session, copy);
        }
        let everything = sepulkit.prompts(copy);
        delete(copy);
        assert_eq!((found().id, found().is_left_out), (id, true));
        assert!(matches!(sepulkit.import(id), Err(ImportError::Stopped)));
        let left = sepulkit.store.list().unwrap().len();
        assert_eq!(left, if wants_the_copy { 0 } else { 1 });

        // On second thoughts, the user wants it back.
        sepulkit.importer.leave_out(copy, false).unwrap();
        assert!(!found().is_left_out);
        assert_ne!(found().state, FoundState::Imported);
        let back = sepulkit.import(copy).unwrap().session;
        assert_eq!(back, if wants_the_copy { id } else { copy });
        assert_eq!(sepulkit.prompts(back), everything);
    }
}

/// If the user deletes a session that can't be read any more, Copilot still has it.
#[test]
fn a_damaged_session_can_be_replaced() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("One");
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(log.id).unwrap();
    let file = format!("sessions/{}.db", log.id);
    fs::write(sepulkit.folder.path().join(file), "nonsense").unwrap();
    log.prompt("Two");
    let state = || sepulkit.importer.list().unwrap().sessions.remove(0).state;
    assert!(sepulkit.import(log.id).is_err());
    assert!(matches!(state(), FoundState::Failed(_)));

    sepulkit.importer.leave_out(log.id, true).unwrap();
    sepulkit.store.delete(log.id).unwrap();
    sepulkit.importer.leave_out(log.id, false).unwrap();
    assert_eq!(state(), FoundState::New);
    sepulkit.import(log.id).unwrap();
    assert_eq!(sepulkit.prompts(log.id), ["One", "Two"]);
}
#[test]
fn going_back_in_copilot_loses_nothing() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    let start = log.text();
    log.prompt("One");
    log.reply("1");
    let one = log.text();
    log.prompt("Two");
    log.call(
        "1",
        "task",
        json!({ "description": "Look", "prompt": "Look." }),
    );
    log.add_for("a", "subagent.started", json!({ "toolCallId": "1" }));
    log.add_for("a", "assistant.message", json!({ "content": "Nothing." }));
    log.result("1", "Nothing.");
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(log.id).unwrap();
    let before = sepulkit.show(log.id);
    let agents = sepulkit.store.read(log.id).unwrap().branches().unwrap();
    assert_eq!(agents.len(), 1);
    sepulkit
        .open(log.id)
        .set_title("Mine".into(), Care::Sync)
        .unwrap();

    log.go_back_to(&one);
    log.prompt("Three");
    log.reply("3");
    assert_eq!(sepulkit.import(log.id).unwrap().what, What::Updated);
    assert_eq!(sepulkit.prompts(log.id), ["One", "Three"]);
    let reader = sepulkit.store.read(log.id).unwrap();
    assert_eq!(reader.info().unwrap().title, "Mine");
    let branches = reader.branches().unwrap();
    let first = reader.heads(None, 5).unwrap()[0].id;
    // What the sub-agent did in there is still there, too.
    let (agent, left) = branches
        .iter()
        .partition::<Vec<_>, _>(|it| it.id == agents[0].id);
    assert_eq!((agent.len(), left.len()), (1, 1));
    assert_eq!(left[0].origin, Origin::Left { after: Some(first) });
    let agent = sepulkit.store.branch(log.id, agent[0].id).unwrap();
    assert_eq!(show(&agent)[..2], ["Look. [ -]", "  Nothing."]);
    let left = sepulkit.store.branch(log.id, left[0].id).unwrap();
    assert_eq!(show(&left), before);
    drop((reader, agent, left));

    // Once more, to before the first prompt.
    log.go_back_to(&start);
    log.prompt("Four");
    sepulkit.import(log.id).unwrap();
    assert_eq!(sepulkit.prompts(log.id), ["Four"]);
    let branches = sepulkit.store.read(log.id).unwrap().branches().unwrap();
    let origins: Vec<_> = branches.into_iter().map(|branch| branch.origin).collect();
    assert_eq!(origins.len(), 3);
    for after in [None, Some(first)] {
        assert!(origins.contains(&Origin::Left { after }));
    }
}

/// A session in which a sub-agent is at work during both prompts. Also returns how the log was
/// before the second one.
fn with_a_sub_agent(copilot: &Copilot) -> (Log, Vec<u8>) {
    let mut log = copilot.session(1);
    log.prompt("One");
    log.call(
        "1",
        "task",
        json!({ "description": "Look", "prompt": "Look." }),
    );
    log.result("1", "It has started.");
    let started = json!({ "toolCallId": "1", "agentName": "explore" });
    log.add_for("a", "subagent.started", started);
    find(&mut log, "First");
    log.reply("1");
    let one = log.text();
    log.prompt("Two");
    find(&mut log, "Second");
    (log, one)
}

fn find(log: &mut Log, what: &str) {
    log.add_for("a", "assistant.message", json!({ "content": what }));
}

/// The sub-agent is still there after that, but some of what it did isn't.
#[test]
fn going_back_while_a_sub_agent_works() {
    for version in [None, Some(0)] {
        let copilot = Copilot::new();
        let (mut log, one) = with_a_sub_agent(&copilot);
        let id = log.id;
        let mut sepulkit = Sepulkit::new(&copilot);
        sepulkit.import(id).unwrap();
        if let Some(version) = version {
            sepulkit = sepulkit.with_version(version, &copilot, id);
        }
        // Somebody looks at it all the time.
        let reader = sepulkit.store.read(id).unwrap();
        let agent = reader.branches().unwrap()[0].clone();
        let open = |branch| show(&sepulkit.store.branch(id, branch).unwrap());
        let agent_reader = sepulkit.store.branch(id, agent.id).unwrap();
        let before = show(&agent_reader);
        assert_eq!(before[1..3], ["  First", "  Second"]);

        log.go_back_to(&one);
        log.prompt("Three");
        find(&mut log, "Third");
        sepulkit.import(id).unwrap();
        assert_eq!(sepulkit.prompts(id), ["One", "Three"]);
        assert_eq!(show(&agent_reader)[1..3], ["  First", "  Third"]);
        let branches = reader.branches().unwrap();
        let kept = "explore (before going back)";
        let kept = branches.iter().find(|it| it.title == kept).unwrap();
        assert_eq!(kept.origin, agent.origin);
        assert_eq!(open(kept.id), before);
        let is_left = |it: &&Branch| matches!(it.origin, Origin::Left { .. });
        let left = branches.iter().find(is_left).unwrap();
        assert_eq!(branches.len(), 3);
        let left = sepulkit.store.branch(id, left.id).unwrap();
        assert_eq!(left.branches().unwrap(), slice::from_ref(kept));

        // Once more. What was kept before stays, too.
        log.go_back_to(&one);
        sepulkit.import(id).unwrap();
        assert_eq!(sepulkit.prompts(id), ["One"]);
        assert_eq!(reader.branches().unwrap().len(), 5);
        assert_eq!(open(kept.id), before);
    }
}

/// Going back takes several steps. Whatever Sepulkit has done before it dies, the next import ends up
/// with the same.
#[test]
fn a_crash_after_going_back_loses_nothing() {
    let copilot = Copilot::new();
    let (mut log, one) = with_a_sub_agent(&copilot);
    let id = log.id;
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(id).unwrap();
    let agent = sepulkit.store.read(id).unwrap().branches().unwrap()[0].id;
    let names = [
        format!("sessions/{id}.db"),
        format!("branches/{id}/{agent}.db"),
    ];
    let read = |sepulkit: &Sepulkit| {
        names
            .each_ref()
            .map(|name| fs::read(sepulkit.folder.path().join(name)))
    };
    let old = read(&sepulkit).map(Result::unwrap);
    log.go_back_to(&one);
    log.prompt("Three");
    find(&mut log, "Third");
    sepulkit.import(id).unwrap();
    let expected = dump(sepulkit.folder.path());
    let mut sepulkit = Some(sepulkit);
    let mut import_after = |change: &dyn Fn(&Path)| {
        let old = sepulkit.take().unwrap().restart(&copilot, change);
        let new = sepulkit.insert(old);
        new.import(id).unwrap();
        // What was left says which version has imported it.
        let found = dump(new.folder.path()).into_iter();
        let found = found.map(|line| {
            let version = match line.starts_with("info extra:") {
                true => "\"version\":6",
                false => "\"version\":5",
            };
            line.replace("\"version\":0", version)
        });
        assert_same_rows(&found.collect::<Vec<_>>(), &expected, "");
    };

    for is_of_another_version in [false, true] {
        let set_version = |session: &Path| {
            if is_of_another_version {
                set_version(session, 0);
            }
        };
        // The copies are there, but nothing was replaced.
        import_after(&|folder| {
            for (name, content) in names.iter().zip(&old) {
                fs::write(folder.join(name), content).unwrap();
            }
            set_version(&folder.join(&names[0]));
        });

        // The old session knows them, and the file of the sub-agent is already the new one.
        import_after(&|folder| {
            let session = folder.join(&names[0]);
            let new = folder.join("new.db");
            fs::rename(&session, &new).unwrap();
            fs::write(&session, &old[0]).unwrap();
            set_version(&session);
            let db = Connection::open(&session).unwrap();
            let new = new.to_str().unwrap();
            db.execute("ATTACH ?1 AS new", [new]).unwrap();
            let sql = "INSERT INTO branches SELECT * FROM new.branches WHERE true
                ON CONFLICT (id) DO NOTHING";
            assert_eq!(db.execute(sql, []).unwrap(), 2);
            fs::write(folder.join(format!("branches/{id}/torn")), "").unwrap();
        });
    }
}

/// The sub-agent has started before the place that the user goes back to, but it has only said
/// something after that. A summary isn't something that it has said.
#[test]
fn a_sub_agent_can_start_once_more() {
    for has_summary in [false, true] {
        start_once_more(has_summary);
    }
}

fn start_once_more(has_summary: bool) {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("One");
    log.add_for("a", "subagent.started", json!({ "agentName": "explore" }));
    if has_summary {
        let summary = json!({ "success": true, "summaryContent": "Nothing so far." });
        log.add_for("a", "session.compaction_complete", summary);
    }
    let one = log.text();
    find(&mut log, "First");
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(log.id).unwrap();
    // On Windows, nobody can delete a file that somebody else has open.
    let agent = sepulkit.store.read(log.id).unwrap().branches().unwrap()[0].id;
    let _reader = sepulkit.store.branch(log.id, agent).unwrap();
    log.go_back_to(&one);
    sepulkit.import(log.id).unwrap();
    find(&mut log, "Second");
    sepulkit.import(log.id).unwrap();
    let branches = sepulkit.store.read(log.id).unwrap().branches().unwrap();
    let shown = branches.iter().map(|branch| {
        let shown = show(&sepulkit.store.branch(log.id, branch.id).unwrap());
        (branch.title.as_str(), shown[1..shown.len() - 1].join("/"))
    });
    let mut shown: Vec<_> = shown.collect();
    shown.sort();
    let expected = [
        ("explore", "  Second".to_owned()),
        ("explore (before going back)", "  First".to_owned()),
    ];
    assert_eq!(shown, expected);
}

#[test]
fn a_sub_agent_can_have_one_of_its_own() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("One");
    log.call("1", "task", json!({ "prompt": "Look." }));
    let started = |call: &str, name: &str| json!({ "toolCallId": call, "agentName": name });
    log.add_for("a", "subagent.started", started("1", "outer"));
    let request =
        json!({ "toolCallId": "2", "name": "task", "arguments": { "prompt": "Closer." } });
    let calls = json!({ "content": "", "toolRequests": [request] });
    log.add_for("a", "assistant.message", calls);
    log.add_for("b", "subagent.started", started("2", "inner"));
    log.add_for("b", "assistant.message", json!({ "content": "Hello." }));
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(log.id).unwrap();

    let main = sepulkit.store.read(log.id).unwrap();
    let mut branches = main.branches().unwrap();
    branches.sort_by(|a, b| b.title.cmp(&a.title));
    let [outer, inner] = &branches[..] else {
        panic!("{branches:?}");
    };
    let started_by = |branch: &Branch| match branch.origin {
        Origin::Agent { call, caller } => (call.unwrap(), caller),
        Origin::Left { .. } => panic!("nobody has gone back"),
    };
    let (call, caller) = started_by(outer);
    assert!(caller.is_none() && main.call(call).unwrap().is_some());
    let (call, caller) = started_by(inner);
    assert!(caller == Some(outer.id) && main.call(call).unwrap().is_none());
    let outer = sepulkit.store.branch(log.id, outer.id).unwrap();
    assert!(outer.call(call).unwrap().is_some());
}

/// The file of the sub-agent can't be read any more, and that must not keep the rest away.
#[test]
fn a_damaged_branch_is_replaced() {
    fn spoil_all(file: &Path) {
        fs::write(file, "nonsense").unwrap();
    }
    /// It can still be opened.
    fn spoil_the_middle(file: &Path) {
        let mut content = fs::read(file).unwrap();
        // The pages with records start like this. The others may have remains of old ones.
        let has_records = |page: &&mut [u8]| page[0] == 13;
        let pages = content.chunks_mut(4096).filter(has_records);
        let is_it = |page: &&mut [u8]| page.windows(7).any(|it| it == b"50 more");
        pages.filter(is_it).for_each(|page| page.fill(7));
        fs::write(file, content).unwrap();
    }

    let copilot = Copilot::new();
    let (mut log, one) = with_a_sub_agent(&copilot);
    let id = log.id;
    let mut sepulkit = Sepulkit::new(&copilot);
    for (goes_back, can_open) in [(false, false), (true, false), (true, true)] {
        let spoil = if can_open {
            spoil_the_middle
        } else {
            spoil_all
        };
        for number in 0..100 {
            find(&mut log, &format!("{number} {}", "more ".repeat(50)));
        }
        sepulkit.import(id).unwrap();
        let agent = sepulkit.store.read(id).unwrap().branches().unwrap()[0].id;
        sepulkit = sepulkit.restart(&copilot, |folder| {
            spoil(&folder.join(format!("branches/{id}/{agent}.db")));
        });
        assert_eq!(sepulkit.store.branch(id, agent).is_ok(), can_open);

        if goes_back {
            log.go_back_to(&one);
        }
        find(&mut log, "Last");
        sepulkit.import(id).unwrap();
        let shown = show(&sepulkit.store.branch(id, agent).unwrap());
        assert_eq!(shown[1], "  First");
        assert_eq!(shown[shown.len() - 2], "  Last");
    }
}

/// The older files of a log can be deleted at any time. What was imported from them stays, even if
/// the new one repeats the prompts and everything seems to be there.
#[test]
fn starting_again_loses_nothing_that_copilot_has_deleted() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("One");
    log.reply("1");
    log.rotate();
    log.prompt("Two");
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(log.id).unwrap();
    fs::remove_file(log.folder.join("events.1.jsonl")).unwrap();
    // That's no reason to do anything.
    log.prompt("Three");
    sepulkit.import(log.id).unwrap();
    let branches = |sepulkit: &Sepulkit| sepulkit.store.read(log.id).unwrap().branches().unwrap();
    assert_eq!(branches(&sepulkit), []);
    let before = sepulkit.show(log.id);
    assert_eq!(before[1], "  1");

    let sepulkit = sepulkit.with_version(0, &copilot, log.id);
    sepulkit.import(log.id).unwrap();
    assert_eq!(sepulkit.prompts(log.id), ["One", "Two", "Three"]);
    assert_eq!(sepulkit.show(log.id).len(), before.len() - 1);
    let [left] = &branches(&sepulkit)[..] else {
        panic!("{:?}", branches(&sepulkit));
    };
    assert_eq!(
        show(&sepulkit.store.branch(log.id, left.id).unwrap()),
        before
    );
}

/// The user has gone back to the very start and hasn't written anything new yet.
#[test]
fn an_empty_log_changes_nothing() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    let empty = log.text();
    log.prompt("One");
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(log.id).unwrap();
    log.go_back_to(&empty);
    let before = dump(sepulkit.folder.path());
    assert!(matches!(sepulkit.import(log.id), Err(ImportError::Empty)));
    assert_eq!(dump(sepulkit.folder.path()), before);
    log.prompt("Two");
    sepulkit.import(log.id).unwrap();
    assert_eq!(sepulkit.prompts(log.id), ["Two"]);
    let branches = sepulkit.store.read(log.id).unwrap().branches().unwrap();
    assert_eq!(branches.len(), 1);
}

/// Copilot can be told to start a new file now and then.
#[test]
fn a_log_in_several_files_is_one_session() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("One");
    log.call("1", "view", json!({ "path": "a" }));
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(log.id).unwrap();
    log.result("1", "A");
    log.rotate();
    log.reply("It's A.");
    log.prompt("Two");
    log.reply("2");

    let expected = [
        "One [m-1 high]",
        "  > Read a | Finished: A",
        "  It's A.",
        "= Completed after 5s",
        "Two [m-1 high]",
        "  2",
        "= Completed after 1s",
    ];
    assert_eq!(sepulkit.import(log.id).unwrap().what, What::Updated);
    assert_eq!(sepulkit.show(log.id), expected);
    let new = Sepulkit::new(&copilot);
    new.import(log.id).unwrap();
    assert_eq!(new.show(log.id), expected);

    // Without the old file, what the new one repeats is better than nothing.
    fs::remove_file(log.folder.join("events.1.jsonl")).unwrap();
    let new = Sepulkit::new(&copilot);
    let recent = new.importer.recent(log.id).unwrap();
    new.import(log.id).unwrap();
    let expected = [&expected[..1], &expected[2..]].concat();
    assert_eq!(new.show(log.id), expected);
    let recent = recent.turns.iter().flat_map(show_turn);
    assert_eq!(recent.collect::<Vec<_>>(), expected);
}

#[test]
fn titles_and_archived_sessions() {
    let copilot = Copilot::new();
    let ids = [1, 2, 3, 4].map(|number| {
        let mut log = copilot.session(number);
        log.prompt(&format!(
            "\n  Prompt {number} {}\nand more",
            "with many words ".repeat(5)
        ));
        if number == 4 {
            fs::write(
                log.folder.join("workspace.yaml"),
                "client_name: github/autopilot",
            )
            .unwrap();
        }
        log.id
    });
    let app = copilot.database();
    let sql = format!(
        "INSERT INTO sessions VALUES ('{}', 'A chat', NULL), ('{}', 'Another title', NULL);
         INSERT INTO workspaces VALUES ('{}', 'A project', '2026-01-01T00:00:00Z');",
        ids[0], ids[1], ids[1]
    );
    app.execute_batch(&sql).unwrap();
    let sepulkit = Sepulkit::new(&copilot);
    let list = sepulkit.importer.list().unwrap();
    assert!(list.problems.is_empty());
    let mut found: Vec<_> = list.sessions.iter().collect();
    found.sort_by_key(|found| found.id);
    let found = found
        .iter()
        .map(|it| (it.title.as_str(), it.is_archived, it.client));
    let expected = [
        ("A chat", false, Client::Cli),
        ("A project", true, Client::Cli),
        ("Session 3", false, Client::Cli),
        ("", false, Client::Desktop),
    ];
    assert_eq!(found.collect::<Vec<_>>(), expected);
    for id in ids {
        sepulkit.import(id).unwrap();
    }
    let title = |id| sepulkit.store.read(id).unwrap().info().unwrap().title;
    assert_eq!(
        title(ids[3]),
        "Prompt 4 with many words with many words with many words…"
    );

    // A new title counts as something new, but the user's own title in Sepulkit counts more.
    sepulkit
        .open(ids[1])
        .set_title("Mine".into(), Care::Sync)
        .unwrap();
    app.execute_batch("UPDATE sessions SET title = 'New'; UPDATE workspaces SET name = 'New'")
        .unwrap();
    let list = sepulkit.importer.list().unwrap();
    let outdated = list
        .sessions
        .iter()
        .filter(|it| it.state == FoundState::Outdated);
    assert_eq!(outdated.count(), 2);
    for id in ids {
        sepulkit.import(id).unwrap();
    }
    assert_eq!(ids.map(title)[..3], ["New", "Mine", "Session 3"]);

    // So does it if the user archives a session or wants it back.
    let is_archived = |id| {
        let info = sepulkit.store.read(id).unwrap().info().unwrap();
        Source::of(&info).unwrap().is_archived
    };
    assert_eq!(ids.map(is_archived), [false, true, false, false]);
    app.execute_batch("UPDATE workspaces SET archived_at = NULL")
        .unwrap();
    sepulkit.importer.list().unwrap();
    sepulkit.import(ids[1]).unwrap();
    assert!(!is_archived(ids[1]));
}

/// The folder of a session is often a worktree that's gone by now. The repository tells more.
#[test]
fn every_session_knows_its_repository() {
    let copilot = Copilot::new();
    let about = [
        "cwd: /trees/a",
        "cwd: /trees/b\ngit_root: /trees/b\nrepository: Me/Tools",
        "cwd: /own/web/src\ngit_root: /own/web\nrepository: me/website",
        "cwd: /own/x/y\ngit_root: /own/x",
        "cwd: /own",
    ];
    let mut number = 0;
    let ids = about.map(|about| {
        number += 1;
        let mut log = copilot.session(number);
        log.prompt("Hi");
        fs::write(log.folder.join("workspace.yaml"), about).unwrap();
        log.id
    });
    let app = copilot.database();
    let sql = format!(
        "ALTER TABLE workspaces ADD COLUMN project_id TEXT;
         CREATE TABLE projects (id TEXT, name TEXT, main_repo_path TEXT, github_owner TEXT,
             github_repo TEXT);
         INSERT INTO projects VALUES ('p', 'My tools', '/main/tools', 'me', 'tools');
         INSERT INTO sessions VALUES ('{0}', NULL, NULL);
         INSERT INTO workspaces VALUES ('{0}', 'A', NULL, 'p');",
        ids[0]
    );
    app.execute_batch(&sql).unwrap();
    let sepulkit = Sepulkit::new(&copilot);
    let project = |id| {
        sepulkit.importer.list().unwrap();
        sepulkit.import(id).unwrap();
        let info = sepulkit.store.read(id).unwrap().info().unwrap();
        let project = Source::of(&info).unwrap().project?;
        Some((project.folder.to_str().unwrap().to_owned(), project.name))
    };
    let expected = [
        Some(("/main/tools", "My tools")),
        Some(("/main/tools", "My tools")),
        Some(("/own/web", "website")),
        Some(("/own/x", "x")),
        None,
    ];
    let expected = expected.map(|it| it.map(|(folder, name)| (folder.to_owned(), name.to_owned())));
    assert_eq!(ids.map(project), expected);
    app.execute_batch("UPDATE projects SET name = 'Tools'")
        .unwrap();
    assert_eq!(project(ids[1]).unwrap().1, "Tools");
}

/// That changes nothing in a session, so it's no reason for an import.
#[test]
fn a_look_finds_out_who_has_started_a_session() {
    let copilot = Copilot::new();
    let clients = ["github/autopilot", "github/autopilot", "github/cli"];
    let mut number = 0;
    let ids = clients.map(|client| {
        number += 1;
        let mut log = copilot.session(number);
        log.prompt("Hi");
        let about = format!("cwd: /work\nclient_name: {client}");
        fs::write(log.folder.join("workspace.yaml"), about).unwrap();
        log.id
    });
    let [parent, child, of_cli] = ids;
    let app = copilot.database();
    let sql = format!(
        "ALTER TABLE workspaces ADD COLUMN creator_session_id TEXT;
         INSERT INTO sessions VALUES ('{parent}', 'Parent', NULL), ('{child}', NULL, NULL),
             ('{of_cli}', NULL, NULL);
         INSERT INTO workspaces VALUES ('{child}', 'Child', NULL, '{parent}');",
    );
    app.execute_batch(&sql).unwrap();
    let sepulkit = Sepulkit::new(&copilot);
    let look = || {
        let list = sepulkit.importer.list().unwrap();
        let find = |id| list.sessions.iter().find(|it| it.id == id).unwrap();
        ids.map(|id| {
            let starter = find(id).started_by.clone()?;
            Some((starter.session, starter.title))
        })
    };
    let news = || sepulkit.importer.starters().take_news();
    let by_parent = Some((parent, "Parent".to_owned()));
    assert_eq!(look(), [None, by_parent.clone(), None]);
    assert_eq!(news(), [child.to_string()].into());

    // The app also knows this one, but not that somebody has started it.
    let own = Starter {
        session: SessionId(Uuid::from_u128(9)),
        name: None,
        title: "Own".into(),
    };
    let starters = sepulkit.importer.starters();
    starters.note(&of_cli.to_string(), own.clone());
    let by_own = Some((own.session, own.title));
    assert_eq!(look(), [None, by_parent.clone(), by_own.clone()]);
    assert_eq!(news(), [of_cli.to_string()].into());

    sepulkit.import(child).unwrap();
    app.execute_batch("UPDATE workspaces SET creator_session_id = NULL")
        .unwrap();
    // Without this table, it may be another version that keeps all of it somewhere else.
    assert_eq!(look(), [None, by_parent, by_own.clone()]);
    app.execute_batch("CREATE TABLE chat_parent_links (session_id TEXT, parent_session_id TEXT)")
        .unwrap();
    assert_eq!(look(), [None, None, by_own]);
    assert_eq!(news(), [child.to_string()].into());
    let found = sepulkit.importer.look_at(child).unwrap().unwrap();
    assert_eq!(found.state, FoundState::Imported);
}

/// It's only the first prompt for as long as nobody has named the session.
#[test]
fn a_session_without_a_title_gets_one_later() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    let about = log.folder.join("workspace.yaml");
    fs::write(&about, "cwd: here").unwrap();
    let start = log.text();
    log.prompt("One");
    let sepulkit = Sepulkit::new(&copilot);
    let id = log.id;
    let title = || {
        sepulkit.importer.list().unwrap();
        sepulkit.import(id).unwrap();
        sepulkit.store.read(id).unwrap().info().unwrap().title
    };
    assert_eq!(title(), "One");
    log.go_back_to(&start);
    let line = log.line(None, "user.message", json!({ "content": "Two" }));
    log.raw(line);
    assert_eq!(title(), "Two");
    fs::write(&about, "cwd: here\nname: Named").unwrap();
    assert_eq!(title(), "Named");
}

/// What's known doesn't get lost when something can't be read for a while.
#[test]
fn a_look_that_fails_halfway_changes_no_titles() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("One");
    let app = copilot.database();
    let sql = format!(
        "INSERT INTO sessions VALUES ('{}', 'From the app', NULL)",
        log.id
    );
    app.execute(&sql, []).unwrap();
    drop(app);
    let sepulkit = Sepulkit::new(&copilot);
    let look = || {
        let list = sepulkit.importer.list().unwrap();
        (list.problems.len(), list.sessions[0].state.clone())
    };
    let id = log.id;
    let info = || sepulkit.store.read(id).unwrap().info().unwrap();
    assert_eq!(look(), (0, FoundState::New));
    sepulkit.import(log.id).unwrap();
    let before = info();
    assert_eq!(before.title, "From the app");

    let database = copilot.home().join("data.db");
    let good = fs::read(&database).unwrap();
    fs::write(&database, "nonsense").unwrap();
    assert_eq!(look(), (1, FoundState::Imported));
    let about = log.folder.join("workspace.yaml");
    fs::remove_file(&about).unwrap();
    fs::create_dir(&about).unwrap();
    let line = log.line(None, "user.message", json!({ "content": "Two" }));
    log.raw(line);
    assert_eq!(look(), (1, FoundState::Outdated));
    assert_eq!(sepulkit.import(log.id).unwrap().what, What::Updated);
    let after = info();
    assert_eq!(after.title, before.title);
    assert_eq!(after.created, before.created);
    assert_eq!(after.folder, before.folder);
    let client = |info| Source::of(info).unwrap().client;
    assert_eq!(client(&after), client(&before));

    // A session that's new at such a moment gets the rest later.
    fs::write(&database, good).unwrap();
    assert_eq!(look(), (1, FoundState::Imported));
    let other = Sepulkit::new(&copilot);
    other.import(log.id).unwrap();
    let info = || other.store.read(log.id).unwrap().info().unwrap();
    assert_eq!(info().folder, Path::new(""));
    fs::remove_dir(&about).unwrap();
    fs::write(&about, format!("cwd: {}", before.folder.display())).unwrap();
    let list = other.importer.list().unwrap();
    assert_eq!(list.sessions[0].state, FoundState::Outdated);
    other.import(log.id).unwrap();
    assert_eq!(info().folder, before.folder);
}

#[test]
fn the_user_can_want_a_session_back_at_once() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("Hi");
    let sepulkit = Sepulkit::new(&copilot);
    let importer = &sepulkit.importer;
    let imported = importer.import(log.id, |_| {
        importer.leave_out(log.id, true).unwrap();
        importer.leave_out(log.id, false).unwrap();
        ControlFlow::Continue(())
    });
    assert_eq!(imported.unwrap().what, What::New);
}

/// The user deletes one of two while both are waiting for their turn, or in the middle of it. Then
/// somebody else may be waiting for the same session.
#[test]
fn a_session_that_the_user_deletes_stays_away() {
    for is_running in [false, true] {
        let copilot = Copilot::new();
        let ids = [1, 2].map(|number| {
            let mut log = copilot.session(number);
            log.prompt("Hi");
            log.id
        });
        let sepulkit = Sepulkit::new(&copilot);
        let (sender, news) = mpsc::channel();
        let (waits, is_waiting) = mpsc::channel();
        let importer = sepulkit.importer.clone();
        let mut other = None;
        let _background = sepulkit.importer.start(true, move |news| {
            match &news {
                News::Found { .. } if !is_running => importer.leave_out(ids[0], true).unwrap(),
                News::Progress { session, .. } if is_running && *session == ids[0] => {
                    let waits = waits.clone();
                    let wait = move |_| {
                        waits.send(()).unwrap();
                        ControlFlow::Continue(())
                    };
                    let import = {
                        let importer = importer.clone();
                        move || importer.import(ids[0], wait)
                    };
                    other = Some(thread::spawn(import));
                    is_waiting.recv().unwrap();
                    importer.leave_out(ids[0], true).unwrap();
                }
                News::Finished { .. } => {
                    if let Some(other) = other.take() {
                        let result = other.join().unwrap();
                        assert!(matches!(result, Err(ImportError::Stopped)));
                    }
                }
                _ => {}
            }
            sender.send(news).unwrap();
        });
        let is_over = |news: &News| matches!(news, News::Finished { .. });
        while !is_over(&news.recv_timeout(Duration::from_secs(60)).unwrap()) {}
        let listed = sepulkit.store.list().unwrap();
        let listed: Vec<_> = listed.iter().map(|listed| listed.info.id).collect();
        assert_eq!(listed, [ids[1]]);
    }
}

#[test]
fn a_bad_session_never_affects_the_others() {
    let copilot = Copilot::new();
    let logs = [1, 2, 3, 4].map(|number| {
        let mut log = copilot.session(number);
        log.prompt("Hi");
        // The later ones have changed later.
        let time = UNIX_EPOCH + Duration::from_secs(1_700_000_000 + number as u64);
        let file = fs::File::options().append(true).open(log.file()).unwrap();
        file.set_modified(time).unwrap();
        log
    });
    let ids = logs.each_ref().map(|log| log.id);
    let sepulkit = Sepulkit::new(&copilot);
    // Sepulkit's own copies of these two are in a bad state.
    let own = |id| sepulkit.folder.path().join(format!("sessions/{id}.db"));
    fs::write(own(ids[3]), "not a database").unwrap();
    sepulkit.import(ids[1]).unwrap();
    let db = Connection::open(own(ids[1])).unwrap();
    db.execute(
        "UPDATE info SET value = '{\"version\":[]}' WHERE key = 'import'",
        [],
    )
    .unwrap();
    drop(db);
    logs[1].raw("{\"type\":\"x\"}\n");
    // And the user doesn't want this one.
    sepulkit.importer.leave_out(ids[0], true).unwrap();

    let (sender, news) = mpsc::channel();
    let background = sepulkit
        .importer
        .start(true, move |news| sender.send(news).unwrap());
    let until_finished = || {
        let mut results = Vec::new();
        loop {
            match news.recv_timeout(Duration::from_secs(60)).unwrap() {
                News::Found { list, .. } => assert_eq!(list.sessions.len(), 4),
                News::Progress { progress, .. } => assert!(progress.done <= progress.total),
                News::LongContext(_) => panic!("nobody has chosen anything"),
                News::Imported { session, imported } => results.push((session, Ok(imported.what))),
                News::Failed { session, problem } => results.push((session.unwrap(), Err(problem))),
                News::Skipped(session) => results.push((session, Err("skipped".into()))),
                News::Finished { .. } => return results,
            }
        }
    };
    let results = until_finished();
    let order: Vec<_> = results.iter().map(|(id, _)| *id).collect();
    assert_eq!(order, [ids[1], ids[3], ids[2]], "the newest first");
    let newer = ImportError::Newer.to_string();
    assert_eq!(results[0].1, Err(newer.clone()));
    assert!(results[1].1.is_err());
    assert_eq!(results[2].1, Ok(What::New));
    let states = sepulkit.importer.list().unwrap().sessions;
    let state = |id| &states.iter().find(|found| found.id == id).unwrap().state;
    assert_eq!(*state(ids[1]), FoundState::Failed(newer));

    // Another try is only worth it if something has changed. A session that's open has to wait.
    let session = sepulkit.open(ids[2]);
    let mut logs = logs;
    logs[2].prompt("More");
    sepulkit.importer.leave_out(ids[0], false).unwrap();
    background.look_again();
    assert_eq!(
        until_finished(),
        [(ids[2], Err("skipped".into())), (ids[0], Ok(What::New))]
    );
    assert!(matches!(sepulkit.import(ids[2]), Err(ImportError::InUse)));
    drop(session);
    background.look_again();
    assert_eq!(until_finished(), [(ids[2], Ok(What::Updated))]);
    assert_eq!(sepulkit.prompts(ids[2]), ["Hi", "More"]);
}

/// Nobody could use a Sepulkit that ends whenever it has just started.
#[test]
fn what_ends_sepulkit_is_left_alone() {
    let copilot = Copilot::new();
    let ids = [1, 2].map(|number| {
        let mut log = copilot.session(number);
        log.prompt("Hi");
        log.id
    });
    // As if it had been gone so many times after it had begun with the first one.
    let after = |times: u32, version: &str| {
        let content = json!({ "version": version, "begun": { ids[0].to_string(): times } });
        Sepulkit::new(&copilot).restart(&copilot, |folder| {
            fs::write(folder.join("import/attempts.json"), content.to_string()).unwrap();
        })
    };
    let results = |sepulkit: &Sepulkit, is_asked: bool| {
        let (sender, news) = mpsc::channel();
        let background = sepulkit
            .importer
            .start(!is_asked, move |news| drop(sender.send(news)));
        let mut last = 1;
        if is_asked {
            last = background.import_all();
        }
        let mut results = Vec::new();
        loop {
            match news.recv_timeout(Duration::from_secs(60)).unwrap() {
                News::Imported { session, imported } => results.push((session, Ok(imported.what))),
                News::Failed { session, problem } => results.push((session.unwrap(), Err(problem))),
                News::Finished { round, .. } if round >= last => break,
                _ => {}
            }
        }
        results.sort_by_key(|(id, _)| *id);
        results
    };
    let version = env!("CARGO_PKG_VERSION");
    let refused = ImportError::TooManyAttempts.to_string();
    let sepulkit = after(3, version);
    let expected = [(ids[0], Err(refused)), (ids[1], Ok(What::New))];
    assert_eq!(results(&sepulkit, false), expected);

    // The user can still try, and then all is well.
    assert_eq!(sepulkit.import(ids[0]).unwrap().what, What::New);
    let left = fs::read(sepulkit.folder.path().join("import/attempts.json")).unwrap();
    let left: Value = serde_json::from_slice(&left).unwrap();
    assert_eq!(left["begun"], json!({}));

    // Twice can have other reasons, and another version may do better.
    let all = ids.map(|id| (id, Ok(What::New)));
    for (times, version, is_asked) in [(2, version, false), (9, "0.0.1", false), (9, version, true)]
    {
        assert_eq!(results(&after(times, version), is_asked), all);
    }
}

/// What a host asks when the user opens a session.
#[test]
fn a_look_at_one_session() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("One");
    let sepulkit = Sepulkit::new(&copilot);
    let state = |id| Some(sepulkit.importer.look_at(id).unwrap()?.state);
    assert_eq!(state(log.id), Some(FoundState::New));
    assert_eq!(state(SessionId::new()), None);
    sepulkit.import(log.id).unwrap();
    assert_eq!(state(log.id), Some(FoundState::Imported));
    log.prompt("Two");
    assert_eq!(state(log.id), Some(FoundState::Outdated));
    sepulkit.import(log.id).unwrap();

    // What's new in Copilot goes into a copy then, and only that one changes.
    sepulkit.prompt(log.id, "Three");
    log.prompt("Four");
    assert_eq!(state(log.id), Some(FoundState::Imported));
    let copy = sepulkit.import(log.id).unwrap();
    assert_eq!(copy.what, What::Copied);
    log.prompt("Five");
    assert_eq!(state(log.id), Some(FoundState::Imported));
    assert_eq!(state(copy.session), Some(FoundState::Outdated));

    fs::remove_dir_all(&log.folder).unwrap();
    assert_eq!([log.id, copy.session].map(state), [None, None]);
}

/// Somebody may not want a copy of everything.
#[test]
fn only_what_was_asked_for_happens_in_the_background() {
    let copilot = Copilot::new();
    let ids = [2, 1].map(|number| {
        let mut log = copilot.session(number);
        log.prompt("Hi");
        log.id
    });
    let sepulkit = Sepulkit::new(&copilot);
    let (sender, news) = mpsc::channel();
    let (go_on, may_go_on) = mpsc::channel();
    let background = sepulkit.importer.start(false, move |news| {
        let is_import = matches!(news, News::Found { imports: true, .. });
        sender.send(news).unwrap();
        if is_import {
            may_go_on.recv().unwrap();
        }
    });
    let next = || news.recv_timeout(Duration::from_secs(60)).unwrap();
    let until = |last: u64| {
        let mut imported = Vec::new();
        loop {
            match next() {
                News::Found { list, .. } => assert_eq!(list.sessions.len(), 2),
                News::Imported { session, .. } => imported.push(session),
                News::Finished { round, .. } if round >= last => return imported,
                News::Progress { .. } | News::Finished { .. } => {}
                news => panic!("{news:?}"),
            }
        }
    };
    assert_eq!(until(1), []);
    assert_eq!(until(background.look_again()), []);

    // Whoever wants to look in the middle of an import doesn't have to wait until it's done.
    let round = background.import_all();
    assert!(matches!(next(), News::Found { imports: true, .. }));
    let next_round = background.look_again();
    assert!(next_round > round);
    go_on.send(()).unwrap();
    go_on.send(()).unwrap();
    let mut imported = until(next_round);
    imported.sort();
    assert_eq!(imported, [ids[1], ids[0]]);
}

#[test]
fn the_user_can_change_their_mind_during_an_import() {
    let copilot = Copilot::new();
    for number in 1..=3 {
        copilot.session(number).prompt("Hi");
    }
    let sepulkit = Sepulkit::new(&copilot);
    let (sender, news) = mpsc::channel();
    let (go_on, may_go_on) = mpsc::channel();
    let background = sepulkit.importer.start(false, move |news| {
        let is_import = matches!(news, News::Imported { .. });
        sender.send(news).unwrap();
        if is_import {
            may_go_on.recv().unwrap();
        }
    });
    let next = || news.recv_timeout(Duration::from_secs(60)).unwrap();
    // How many were imported until the end of a round, and whether that was everything.
    let until_end = || {
        let mut count = 0;
        loop {
            match next() {
                News::Imported { .. } => {
                    count += 1;
                    go_on.send(()).unwrap();
                }
                News::Finished { has_all, .. } => return (count, has_all),
                _ => {}
            }
        }
    };
    assert_eq!(until_end(), (0, false));

    background.set_imports_all(true);
    while !matches!(next(), News::Imported { .. }) {}
    background.set_imports_all(false);
    go_on.send(()).unwrap();
    assert_eq!(until_end(), (0, false));
    background.look_again();
    assert_eq!(until_end(), (0, false));

    background.set_imports_all(true);
    assert_eq!(until_end(), (2, true));
}

/// The import would get them last.
#[test]
fn images_of_the_recent_part_come_first() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    let image = log.image(b"picture");
    log.add(
        "user.message",
        json!({ "content": "Look", "attachments": [image] }),
    );
    let drawn = copilot::drawn(4, 3);
    log.reply(&format!("![](<{}>)", copilot.file("a.png", &drawn)));
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.importer.recent(log.id).unwrap();
    let start = Instant::now();
    for image in [b"picture", &drawn[..]] {
        while sepulkit.store.blobs().read(&blob(image)).is_err() {
            assert!(start.elapsed() < Duration::from_secs(30));
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn the_model_learns_where_copilot_has_more() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("Hi");
    log.reply("Hello.");
    let introduction = |copilot: &Copilot| {
        let sepulkit = Sepulkit::new(copilot);
        sepulkit.import(log.id).unwrap();
        let sent = sepulkit.prompt(log.id, "Go on.").history;
        match &*sent[0] {
            Message::User(message) => message.parts.clone(),
            message => panic!("{message:?}"),
        }
    };
    let folder = copilot
        .home()
        .join("session-state")
        .join(log.id.to_string());
    let has = |parts: &[Part], names: &str| {
        let words = format!("{}: {names}.", folder.display());
        matches!(parts, [Part::Text(text)] if text.contains(&words))
    };
    fs::create_dir(log.folder.join("checkpoints")).unwrap();
    fs::create_dir(log.folder.join("files")).unwrap();
    fs::write(log.folder.join("checkpoints/index.md"), "None.").unwrap();
    fs::write(log.folder.join("plan.md"), "").unwrap();
    let nothing = introduction(&copilot);
    assert!(matches!(&nothing[..], [Part::Text(text)] if !text.contains("session-state")));
    fs::write(log.folder.join("checkpoints/1.md"), "").unwrap();
    assert!(has(&introduction(&copilot), "checkpoints"));
    fs::write(log.folder.join("files/a.txt"), "").unwrap();
    fs::write(log.folder.join("plan.md"), "First").unwrap();
    assert!(has(&introduction(&copilot), "plan.md, checkpoints, files"));
}

#[test]
fn what_was_cleared_stays_away_from_the_model() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("Old");
    log.reply("1");
    log.add("session.context_cleared", json!({}));
    log.prompt("New");
    log.reply("2");
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(log.id).unwrap();
    assert_eq!(sepulkit.prompts(log.id), ["Old", "New"]);
    let sent = sepulkit.prompt(log.id, "Go on.");
    let sent = serde_json::to_string(&sent.history).unwrap();
    assert!(sent.contains("New") && sent.contains("cleared") && !sent.contains("Old"));

    // A summary later on doesn't bring it back.
    let summary = json!({ "success": true, "summaryContent": "All is well." });
    log.add("session.compaction_complete", summary);
    log.prompt("Newer");
    log.reply("3");
    let sepulkit = Sepulkit::new(&copilot);
    sepulkit.import(log.id).unwrap();
    let sent = beginning(&sepulkit, log.id);
    assert_eq!(sent[0], "User: New");
    assert!(sent[1].contains("All is well."));
    assert_eq!(sent[2..], ["User: Newer"]);
}

#[test]
fn a_passing_problem_is_tried_again() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    let image = log.image(b"picture");
    log.add(
        "user.message",
        json!({ "content": "Look", "attachments": [image] }),
    );
    let sepulkit = Sepulkit::new(&copilot);
    // There's no way to create the folder for this image.
    let folder = format!("blobs/{}", &blob(b"picture").0[..2]);
    let obstacle = sepulkit.folder.path().join(folder);
    fs::write(&obstacle, "").unwrap();
    assert!(matches!(sepulkit.import(log.id), Err(ImportError::Save(_))));
    assert!(sepulkit.store.list().unwrap().is_empty());
    let state = |sepulkit: &Sepulkit| sepulkit.importer.list().unwrap().sessions[0].state.clone();
    assert_eq!(state(&sepulkit), FoundState::New);
    fs::remove_file(obstacle).unwrap();
    assert_eq!(sepulkit.import(log.id).unwrap().what, What::New);
    assert_eq!(state(&sepulkit), FoundState::Imported);
}

#[test]
fn an_import_can_be_stopped() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("One");
    let sepulkit = Sepulkit::new(&copilot);
    let stop = || sepulkit.importer.import(log.id, |_| ControlFlow::Break(()));
    assert!(matches!(stop(), Err(ImportError::Stopped)));
    assert!(sepulkit.store.list().unwrap().is_empty());
    sepulkit.import(log.id).unwrap();
    log.prompt("Two");
    let stop = || sepulkit.importer.import(log.id, |_| ControlFlow::Break(()));
    assert!(matches!(stop(), Err(ImportError::Stopped)));
    assert_eq!(sepulkit.prompts(log.id), ["One"]);
    assert_eq!(sepulkit.import(log.id).unwrap().what, What::Updated);
    assert_eq!(sepulkit.prompts(log.id), ["One", "Two"]);
}
