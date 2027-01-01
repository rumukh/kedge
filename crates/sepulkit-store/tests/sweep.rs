//! Images go with the last session that has them, and never before.

use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, SystemTime},
};

use sepulkit_core::{
    agent::{
        CallEnd, CallEnded, Delivery, Entry, Input, LeftOut, Limits, ModelChoice, Prompt, Record,
        Setup, Status, TurnEnd,
    },
    blob::BlobId,
    id::{ExecutionId, PromptId, SessionId},
    message::{Author, Part, Picture, UserMessage},
    time::Timestamp,
};
use sepulkit_store::{Branch, NewSession, Origin, Session, SessionInfo, Store, Swept};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

const NOW: Timestamp = Timestamp(1_800_000_000_000);
const HOUR: Duration = Duration::from_secs(3_600);

fn id(number: u128) -> SessionId {
    SessionId(Uuid::from_u128(number))
}

fn temporary_store() -> (TempDir, Store) {
    let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let store = Store::open(folder.path(), Duration::from_secs(5)).unwrap();
    (folder, store)
}

fn create(store: &Store, number: u128) -> Session {
    let new = NewSession {
        id: id(number),
        title: "A session".into(),
        folder: "somewhere".into(),
        model: ModelChoice::unknown("m"),
    };
    let setup = Setup {
        system: "You are Sepulkit.".into(),
        trust: Default::default(),
        tools: Arc::from([]),
        earlier: Arc::default(),
        limits: Limits::default(),
    };
    store.create(new, setup, NOW).unwrap()
}

fn with_image(blob: BlobId) -> UserMessage {
    let media_type = "image/png".into();
    UserMessage {
        author: Author::User,
        parts: vec![Part::Text("Look".into()), Part::Image { blob, media_type }],
    }
}

fn show(session: &mut Session, blob: BlobId) {
    let prompt = Prompt {
        id: PromptId(Uuid::now_v7()),
        message: with_image(blob),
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
    session.handle(NOW, Input::Prompt(prompt)).unwrap();
}

/// Writes a session as an import does, with this image in its only prompt.
fn import(store: &Store, session: SessionId, branch: Option<SessionId>, blob: BlobId) {
    import_with(store, session, branch, blob, None);
}

/// The same, and a call shows another one to the user.
fn import_with(
    store: &Store,
    session: SessionId,
    branch: Option<SessionId>,
    blob: BlobId,
    picture: Option<BlobId>,
) {
    let turn = PromptId(Uuid::now_v7());
    let started = Record::TurnStarted {
        turn,
        message: with_image(blob),
        model: "m".into(),
        effort: None,
        extra: Value::Null,
        work: None,
    };
    let shown = picture.map(|blob| {
        Record::CallEnded(CallEnded {
            call: ExecutionId(Uuid::now_v7()),
            end: CallEnd::Finished,
            is_error: false,
            parts: Vec::new(),
            details: Value::Null,
            pictures: vec![Picture {
                name: "A picture".into(),
                blob: Some(blob),
                media_type: "image/png".into(),
                size: None,
                millis: None,
            }],
            state: None,
            by: None,
            background: None,
            instructions: Vec::new(),
            left_out: LeftOut::default(),
        })
    });
    let end = TurnEnd::Completed;
    let records = [Some(started), shown, Some(Record::TurnEnded { turn, end })];
    let entries = records.into_iter().flatten();
    let entries: Vec<_> = entries.map(|record| Entry { at: NOW, record }).collect();
    let import = store.import(session).unwrap();
    let mut recording = match branch {
        Some(branch) => import.new_branch(branch).unwrap(),
        None => import.new_session().unwrap(),
    };
    recording.add(&entries).unwrap();
    let info = SessionInfo {
        id: branch.unwrap_or(session),
        title: "Imported".into(),
        folder: "somewhere".into(),
        created: NOW,
        changed: NOW,
        status: Status::Idle,
        grants: Vec::new(),
        extra: Default::default(),
    };
    recording.finish(&info, &json!({})).unwrap();
}

fn file_of(folder: &Path, blob: &BlobId) -> PathBuf {
    folder.join("blobs").join(&blob.0[..2]).join(&blob.0)
}

/// As if the image had been there for so long.
fn age(folder: &Path, blob: &BlobId, age: Duration) {
    let mut options = File::options();
    let file = options.write(true).open(file_of(folder, blob));
    let then = SystemTime::now() - age;
    file.unwrap().set_modified(then).unwrap();
}

#[test]
fn an_image_goes_with_the_last_session_that_has_it() {
    let (folder, store) = temporary_store();
    let blobs = store.blobs();
    let [own, shared, in_prompt, in_branch, shown, replaced] =
        ["own", "shared", "prompt", "branch", "shown", "replaced"]
            .map(|text| blobs.write(text.as_bytes()).unwrap());
    let is_there = |blob: &BlobId| file_of(folder.path(), blob).exists();
    let mut first = create(&store, 1);
    show(&mut first, own.clone());
    show(&mut first, shared.clone());
    drop(first);
    let mut second = create(&store, 2);
    show(&mut second, shared.clone());
    import(&store, id(3), None, replaced.clone());
    import_with(&store, id(3), None, in_prompt.clone(), Some(shown.clone()));
    let import_of_branch = store.import(id(3)).unwrap();
    let origin = Origin::Left { after: None };
    let branch = Branch {
        id: id(4),
        title: "A branch".into(),
        origin,
        created: NOW,
        changed: NOW,
    };
    import_of_branch.add_branches(&[branch]).unwrap();
    drop(import_of_branch);
    import(&store, id(3), Some(id(4)), in_branch.clone());

    // Only the import has left something behind. The first session is still there.
    assert!(store.needs_sweep());
    let one = Swept {
        files: 1,
        bytes: 8,
        left: 0,
    };
    assert_eq!(store.sweep(Duration::ZERO).unwrap(), one);
    assert!(!is_there(&replaced));
    assert!(!store.needs_sweep());

    store.delete(id(1)).unwrap();
    assert!(store.needs_sweep());
    // Whoever wants to use it again may not have saved that yet.
    let left = Swept {
        left: 1,
        ..Swept::default()
    };
    assert_eq!(store.sweep(HOUR).unwrap(), left);
    assert!(store.needs_sweep(), "it has to look again later");
    let one = Swept {
        files: 1,
        bytes: 3,
        left: 0,
    };
    assert_eq!(store.sweep(Duration::ZERO).unwrap(), one);
    assert!(!is_there(&own));
    let left = [&shared, &in_prompt, &in_branch, &shown];
    assert!(left.into_iter().all(is_there));

    // The one that's open counts, too, and so does what the next host finds.
    drop((second, store, blobs));
    let store = Store::open(folder.path(), Duration::from_secs(5)).unwrap();
    assert!(!store.needs_sweep());
    store.delete(id(2)).unwrap();
    store.delete(id(3)).unwrap();
    let all = Swept {
        files: 4,
        bytes: 23,
        left: 0,
    };
    assert_eq!(store.sweep(Duration::ZERO).unwrap(), all);
}

#[test]
fn if_one_session_cant_be_read_everything_stays() {
    let (folder, store) = temporary_store();
    let blob = store.blobs().write(b"image").unwrap();
    drop(create(&store, 1));
    drop(create(&store, 2));
    let damaged = folder.path().join(format!("sessions/{}.db", id(2)));
    fs::write(&damaged, "nonsense".repeat(1_000)).unwrap();
    store.delete(id(1)).unwrap();
    assert!(store.sweep(Duration::ZERO).is_err());
    assert!(file_of(folder.path(), &blob).exists());
    assert!(store.needs_sweep());
    store.delete(id(2)).unwrap();
    assert_eq!(store.sweep(Duration::ZERO).unwrap().files, 1);
}

/// Old images get new sessions while others are deleted, all at the same time.
#[test]
fn no_session_loses_an_image() {
    let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    // It's not about the disk, so nobody has to wait for that.
    let store = Store::open_for_simulation(folder.path(), 1).unwrap();
    let is_over = AtomicBool::new(false);
    // No hours pass while a session with an image is saved, or during a sweep.
    let clock = RwLock::new(());
    let work = &|worker: u128| {
        for round in 0..12 {
            // All of them want the same few.
            let content = format!("image {}", round % 5);
            let number = worker * 1_000 + round;
            let now = clock.read().unwrap();
            let blob = store.blobs().write(content.as_bytes()).unwrap();
            let mut session = create(&store, number);
            show(&mut session, blob.clone());
            drop((session, now));
            let later = clock.write().unwrap();
            age(folder.path(), &blob, 2 * HOUR);
            drop(later);
            thread::sleep(Duration::from_millis(5));
            assert!(store.blobs().read(&blob).is_ok(), "in round {round}");
            store.delete(id(number)).unwrap();
        }
    };
    let (worked, swept) = thread::scope(|scope| {
        let workers = [1, 2, 3, 4].map(|worker| scope.spawn(move || work(worker)));
        let sweeper = scope.spawn(|| {
            let mut files = 0;
            while !is_over.load(Ordering::Relaxed) {
                let _now = clock.read().unwrap();
                files += store.sweep(HOUR).unwrap().files;
            }
            files
        });
        let worked = workers.map(|worker| worker.join());
        is_over.store(true, Ordering::Relaxed);
        (worked, sweeper.join().unwrap())
    });
    for worked in worked {
        worked.unwrap();
    }
    assert!(swept > 0, "it had nothing to do");
    assert_eq!(store.sweep(HOUR).unwrap().left, 0);
}
