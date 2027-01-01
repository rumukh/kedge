//! The copy of what was said in all sessions.

use std::{fs, path::Path, time::Duration};

use rusqlite::Connection;
use sepulkit_core::{id::SessionId, time::Timestamp};
use sepulkit_store::{
    Store, StoreError,
    said::{News, SaidText, Speaker},
};
use tempfile::TempDir;
use uuid::Uuid;

fn temporary_folder() -> TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

fn open(folder: &Path) -> Store {
    Store::open(folder, Duration::from_secs(5)).unwrap()
}

fn session(number: u128) -> SessionId {
    SessionId(Uuid::from_u128(number))
}

fn text(text: &str) -> SaidText {
    SaidText {
        at: Timestamp(1_800_000_000_000),
        who: Speaker::User,
        branch: None,
        turn: "turn 1".into(),
        part: None,
        text: text.into(),
    }
}

fn news(is_all: bool, texts: &[&str]) -> News {
    News {
        is_all,
        texts: texts.iter().map(|it| text(it)).collect(),
        mark: format!("{texts:?}"),
        state: "{}".into(),
    }
}

/// The sessions with their texts, in the order of their numbers.
fn all(store: &Store) -> Vec<(SessionId, String)> {
    let mut all = Vec::new();
    let read = store.said().read_all(|session, number, head, text| {
        all.push((session, text.to_owned()));
        assert!(number > 0 && head.at > Timestamp(0));
    });
    read.unwrap();
    all
}

/// Whether one of the files still has this anywhere.
fn is_on_disk(folder: &Path, text: &str) -> bool {
    let files = fs::read_dir(folder).unwrap().map(|file| file.unwrap());
    let mut files = files.filter(|file| file.file_name().to_string_lossy().starts_with("said.db"));
    files.any(|file| {
        let content = fs::read(file.path()).unwrap();
        content.windows(text.len()).any(|it| it == text.as_bytes())
    })
}

#[test]
fn what_was_said_is_there_until_its_session_goes() {
    let folder = temporary_folder();
    let store = open(folder.path());
    let said = store.said();
    assert_eq!(said.state(session(1)).unwrap(), None);

    let of_agent = SaidText {
        who: Speaker::Agent,
        branch: Some(session(9)),
        part: Some("reply.0".into()),
        ..text("an answer")
    };
    let mut first = news(false, &["a pearl"]);
    first.texts.push(of_agent.clone());
    let numbers = said.add(session(1), &first, || true).unwrap().unwrap();
    said.add(session(2), &news(false, &["a shell"]), || true)
        .unwrap();
    assert_eq!(said.text(session(1), numbers[1]).unwrap(), Some(of_agent));
    assert_eq!(said.text(session(2), numbers[1]).unwrap(), None);
    said.add(session(1), &news(false, &["a crab"]), || true)
        .unwrap();
    // It was deleted in the meantime.
    let late = said.add(session(3), &news(false, &["a squid"]), || false);
    assert_eq!(late.unwrap(), None);
    drop(store);

    let store = open(folder.path());
    let said = store.said();
    let marks = said.marks().unwrap();
    assert_eq!((marks.len(), &*marks[&session(1)]), (2, "[\"a crab\"]"));
    let expected = [
        (1, "a pearl"),
        (1, "an answer"),
        (2, "a shell"),
        (1, "a crab"),
    ];
    let expected = expected.map(|(number, text)| (session(number), text.to_owned()));
    assert_eq!(all(&store), expected);

    // Somebody has read all of it once more.
    said.add(session(1), &news(true, &["a pearl", "a whale"]), || true)
        .unwrap();
    let texts: Vec<String> = all(&store).into_iter().map(|(_, text)| text).collect();
    assert_eq!(texts, ["a shell", "a pearl", "a whale"]);

    // The store has no file for it, as for a session that's only in another program.
    assert!(is_on_disk(folder.path(), "a pearl"));
    assert!(matches!(
        store.delete(session(1)),
        Err(StoreError::NotFound)
    ));
    assert_eq!(all(&store), [(session(2), "a shell".to_owned())]);
    assert!(!is_on_disk(folder.path(), "a pearl"));
    assert!(!is_on_disk(folder.path(), "a whale"));
    assert_eq!(said.state(session(1)).unwrap(), None);
}

#[test]
fn a_copy_that_nobody_can_read_is_written_again() {
    for damage in [
        |file: &Path| fs::write(file, "a pearl ".repeat(1_000)).unwrap(),
        // From a newer version of Sepulkit.
        |file: &Path| {
            let db = Connection::open(file).unwrap();
            db.execute_batch("PRAGMA user_version = 99").unwrap();
        },
        |file: &Path| {
            let db = Connection::open(file).unwrap();
            db.execute_batch("DROP TABLE texts").unwrap();
        },
    ] {
        let folder = temporary_folder();
        let store = open(folder.path());
        let add = |store: &Store, word: &str| {
            let added = store.said().add(session(1), &news(false, &[word]), || true);
            added.map(|numbers| numbers.unwrap().len())
        };
        assert_eq!(add(&store, "a pearl").unwrap(), 1);
        drop(store);
        damage(&folder.path().join("said.db"));

        let store = open(folder.path());
        match add(&store, "a crab") {
            Ok(added) => assert_eq!(added, 1),
            // It only shows now, and then the next attempt works.
            Err(error) => {
                assert!(matches!(error, StoreError::Damaged(_)), "{error}");
                assert_eq!(store.said().marks().unwrap().len(), 0);
                assert_eq!(add(&store, "a crab").unwrap(), 1);
            }
        }
        assert_eq!(all(&store), [(session(1), "a crab".to_owned())]);
        assert!(!is_on_disk(folder.path(), "a pearl"));
    }
}
