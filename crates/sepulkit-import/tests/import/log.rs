//! Reading a log without importing it.

use sepulkit_core::{
    agent::{Entry, Record},
    id::SessionId,
};
use sepulkit_import::LogPlace;
use std::sync::atomic::AtomicBool;

use super::*;

/// A record in which somebody has said something, and the sub-agent if it's from the chat with one.
type Said = (Option<SessionId>, Value);

fn said(branch: Option<SessionId>, entry: &Entry) -> Option<Said> {
    let is_it = matches!(
        entry.record,
        Record::TurnStarted { .. } | Record::Replied { .. }
    );
    let mut said = json!(entry);
    if let Some(reply) = said["record"]["replied"].as_object_mut() {
        // Nobody looks for images here.
        reply.remove("pictures");
    }
    is_it.then_some((branch, said))
}

impl Sepulkit {
    /// Everything that was said since this place, and the next one. Also whether that's all of it.
    fn follow(&self, id: SessionId, place: Option<LogPlace>) -> (Vec<Said>, LogPlace, bool) {
        let mut log = self.importer.log(id, place).unwrap();
        let mut all = Vec::new();
        let go_on = |_| ControlFlow::Continue(());
        log.read(&AtomicBool::new(true), go_on, |branch, entry| {
            all.extend(said(branch, &entry));
        })
        .unwrap();
        // Somebody saves it in between.
        let place = serde_json::to_string(&log.place()).unwrap();
        let place = serde_json::from_str(&place).unwrap();
        (all, place, log.is_from_start())
    }

    /// The same from the files of an imported session.
    fn imported(&self, id: SessionId) -> Vec<Said> {
        let reader = self.store.read(id).unwrap();
        let records = |branch: Option<SessionId>, reader: &Reader| {
            let all = reader.said(0, usize::MAX).unwrap();
            let all = all.into_iter().filter_map(|(_, it)| said(branch, &it));
            all.collect::<Vec<_>>()
        };
        let mut all = records(None, &reader);
        for branch in reader.branches().unwrap() {
            let reader = self.store.branch(id, branch.id).unwrap();
            all.extend(records(Some(branch.id), &reader));
        }
        all
    }
}

fn sorted(mut all: Vec<Said>) -> Vec<Said> {
    all.sort_by_key(|(branch, said)| (*branch, said["at"].as_u64(), said.to_string()));
    all
}

#[test]
fn a_log_has_the_same_records_as_its_import() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    write_everything(&mut log);
    let sepulkit = Sepulkit::new(&copilot);
    let (all, _, is_from_start) = sepulkit.follow(log.id, None);
    assert!(is_from_start && all.len() > 15, "{}", all.len());
    assert!(all.iter().any(|(branch, _)| branch.is_some()));
    assert_eq!(sepulkit.store.list().unwrap(), []);
    sepulkit.import(log.id).unwrap();
    assert_eq!(sorted(all.clone()), sorted(sepulkit.imported(log.id)));

    // The same comes out if somebody looks again after each line.
    let text = log.text();
    log.go_back_to(b"");
    let (mut parts, mut place) = (Vec::new(), None);
    for line in text.split_inclusive(|byte| *byte == b'\n') {
        let stamp = sepulkit.importer.stamp(log.id).unwrap();
        log.raw(line);
        assert_ne!(sepulkit.importer.stamp(log.id).unwrap(), stamp);
        let is_first = place.is_none();
        let (more, next, is_from_start) = sepulkit.follow(log.id, place);
        assert_eq!(is_from_start, is_first);
        parts.extend(more);
        place = Some(next);
    }
    assert_eq!(parts, all);
    let (nothing, ..) = sepulkit.follow(log.id, place);
    assert_eq!(nothing, []);
}

#[test]
fn whoever_goes_back_is_followed_from_the_start() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("Use a pearl.");
    log.reply("Done.");
    let before = log.text();
    log.prompt("Or rather a shell.");
    let sepulkit = Sepulkit::new(&copilot);
    let (all, place, _) = sepulkit.follow(log.id, None);
    assert_eq!(all.len(), 3);

    log.go_back_to(&before);
    log.prompt("And a crab.");
    let (again, place, is_from_start) = sepulkit.follow(log.id, Some(place));
    assert!(is_from_start);
    assert_eq!((&again[..2], again.len()), (&all[..2], 3));

    // A larger log goes on in another file.
    log.rotate();
    log.reply("Here it is.");
    let (more, _, is_from_start) = sepulkit.follow(log.id, Some(place));
    assert!(!is_from_start);
    let parts = more
        .iter()
        .map(|(_, it)| &it["record"]["replied"]["reply"]["parts"]);
    let parts: Vec<_> = parts.map(Value::to_string).collect();
    assert_eq!(parts, [r#"[{"text":"Here it is."}]"#]);
}

/// Otherwise, it would end again and again, and nobody could use it any more.
#[test]
fn sepulkit_leaves_a_log_alone_that_it_cant_survive() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    log.prompt("Hi.");
    let sepulkit = Sepulkit::new(&copilot);
    let sepulkit = sepulkit.restart(&copilot, |folder| {
        let begun =
            json!({ "version": env!("CARGO_PKG_VERSION"), "begun": { log.id.to_string(): 3 } });
        fs::write(folder.join("import/attempts.json"), begun.to_string()).unwrap();
    });
    let mut open = sepulkit.importer.log(log.id, None).unwrap();
    let go_on = |_| ControlFlow::Continue(());
    let read = open.read(&AtomicBool::new(true), go_on, |_, _| {
        panic!("nobody reads it")
    });
    assert!(matches!(read, Err(ImportError::TooManyAttempts)));
}
