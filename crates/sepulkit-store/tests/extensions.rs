//! Versions of extensions and their states.

use std::{fs, time::Duration};

use sepulkit_core::{id::SessionId, time::Timestamp};
use sepulkit_store::{
    Care, Store,
    extensions::{Change, Code, Extensions, NewVersion, SavedState, Term},
};
use tempfile::TempDir;

fn open(folder: &TempDir) -> (Store, Extensions) {
    let store = Store::open(folder.path(), Duration::from_secs(5)).unwrap();
    let extensions = store.extensions().unwrap();
    (store, extensions)
}

/// Publishes a version whose code is its number.
fn publish(extensions: &Extensions, known: Option<u32>) -> Option<u32> {
    let number = known.unwrap_or(0) + 1;
    let code = Code {
        source: format!("source {number}"),
        javascript: format!("javascript {number}"),
        map: format!("map {number}"),
    };
    let new = NewVersion {
        name: "todo",
        author: "me",
        change: "something",
        manifest: "{}",
        checked: "1",
        code: &code,
    };
    extensions
        .publish(&new, known, Timestamp(u64::from(number)))
        .unwrap()
}

/// The time in which a version counts at the moment.
fn term(extensions: &Extensions) -> Term {
    let now = extensions.get("todo").unwrap().unwrap();
    Term {
        version: now.version,
        since: now.since,
    }
}

fn save_as(extensions: &Extensions, term: Term, owner: &str, [before, after]: [&str; 2]) -> bool {
    let before = Some(before).filter(|before| !before.is_empty());
    let changes = [Change {
        owner,
        before,
        after,
    }];
    extensions
        .save_states("todo", term, &changes, true, Care::Quick, Timestamp(9))
        .unwrap()
}

/// Saves something that a version has made of what's there now.
fn save(extensions: &Extensions, version: u32, owner: &str, json: &str) -> bool {
    let before = state(extensions, owner).map_or(String::new(), |(_, json)| json);
    let term = Term {
        version,
        ..term(extensions)
    };
    save_as(extensions, term, owner, [&before, json])
}

fn state(extensions: &Extensions, owner: &str) -> Option<(u32, String)> {
    let state = extensions.state("todo", owner).unwrap();
    state.map(|state| (state.version, state.json))
}

/// The state that all sessions share.
const SHARED: &str = "";
const PROJECT: &str = "project:/shop";

fn some(version: u32, json: &str) -> Option<(u32, String)> {
    Some((version, json.to_owned()))
}

#[test]
fn versions_stay_as_they_are() {
    let folder = tempfile::tempdir().unwrap();
    let (store, extensions) = open(&folder);
    assert_eq!(publish(&extensions, None), Some(1));
    assert_eq!(publish(&extensions, Some(1)), Some(2));
    // Somebody else was faster.
    assert_eq!(publish(&extensions, Some(1)), None);
    assert_eq!(publish(&extensions, None), None);

    drop((extensions, store));
    let (_store, extensions) = open(&folder);
    let all = extensions.all().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!((all[0].version, all[0].newest), (2, 2));
    assert_eq!(all[0].since, Timestamp(2));
    let first = extensions.code("todo", 1).unwrap().unwrap();
    assert_eq!(first.source, "source 1");
    assert_eq!(extensions.code("todo", 3).unwrap(), None);

    // Going back doesn't lose anything, and the next version comes after all of them.
    extensions.switch("todo", 1, None, Timestamp(5)).unwrap();
    let now = extensions.get("todo").unwrap().unwrap();
    assert_eq!((now.version, now.newest), (1, 2));
    assert_eq!(publish(&extensions, Some(2)), Some(3));
    let versions = extensions.versions("todo").unwrap();
    let follows: Vec<_> = versions.iter().map(|it| (it.number, it.follows)).collect();
    assert_eq!(follows, [(3, Some(1)), (2, Some(1)), (1, None)]);
}

#[test]
fn a_broken_version_takes_its_changes_with_it() {
    let folder = tempfile::tempdir().unwrap();
    let (_store, extensions) = open(&folder);
    let [new, idle] = [(); 2].map(|()| SessionId::new().to_string());
    let (old, new, idle) = (PROJECT, &*new, &*idle);
    publish(&extensions, None);
    assert!(save(&extensions, 1, SHARED, "shared 1"));
    assert!(save(&extensions, 1, old, "old 1"));
    assert!(save(&extensions, 1, idle, "idle 1"));

    publish(&extensions, Some(1));
    assert!(!save(&extensions, 1, old, "too late"));
    for json in ["old 2", "old 3"] {
        assert!(save(&extensions, 2, old, json));
    }
    assert!(save(&extensions, 2, new, "new 2"));
    assert!(save(&extensions, 2, SHARED, "shared 1"));

    let take_back = |undo| {
        let now = Timestamp(20);
        extensions.take_back("todo", 2, Some(1), undo, "It crashed.", now)
    };
    let mut lost = take_back(true).unwrap().unwrap();
    lost.sort_by(|a, b| a.json.cmp(&b.json));
    let expected = [(new, "new 2"), (old, "old 3")].map(|(owner, json)| SavedState {
        owner: owner.into(),
        version: 2,
        json: json.into(),
    });
    assert_eq!(lost, expected);
    assert_eq!(state(&extensions, SHARED), some(1, "shared 1"));
    assert_eq!(state(&extensions, old), some(1, "old 1"));
    assert_eq!(state(&extensions, idle), some(1, "idle 1"));
    assert_eq!(state(&extensions, new), None);
    let now = extensions.get("todo").unwrap().unwrap();
    assert_eq!((now.version, now.off), (1, None));
    assert_eq!(now.trouble.as_deref(), Some("It crashed."));
    let versions = extensions.versions("todo").unwrap();
    assert_eq!(versions[0].broken.as_deref(), Some("It crashed."));
    assert_eq!(versions[1].broken, None);
    // It doesn't count any more, so there's nothing to take back.
    assert_eq!(take_back(true).unwrap(), None);

    // Somebody tries it again, and in the end, it works.
    let broken = |why: &str| [("todo".to_owned(), 2, why.to_owned())];
    assert_eq!(extensions.broken().unwrap(), broken("It crashed."));
    extensions.set_broken("todo", 2, "It's too new.").unwrap();
    assert_eq!(extensions.broken().unwrap(), broken("It's too new."));
    extensions.mend("todo", 2, "2").unwrap();
    assert_eq!(extensions.broken().unwrap(), []);
    assert_eq!(extensions.versions("todo").unwrap()[0].checked, "2");
}

#[test]
fn without_a_good_version_the_extension_is_off() {
    let folder = tempfile::tempdir().unwrap();
    let (_store, extensions) = open(&folder);
    publish(&extensions, None);
    save(&extensions, 1, SHARED, "kept");
    let lost = extensions
        .take_back("todo", 1, None, false, "It crashed.", Timestamp(3))
        .unwrap();
    assert_eq!(lost, Some(Vec::new()));
    let now = extensions.get("todo").unwrap().unwrap();
    assert_eq!((now.version, now.off.as_deref()), (1, Some("It crashed.")));
    // The next version is on again, and it has the state.
    publish(&extensions, Some(1));
    let now = extensions.get("todo").unwrap().unwrap();
    assert_eq!((now.version, now.off, now.trouble), (2, None, None));
    assert_eq!(state(&extensions, SHARED), some(1, "kept"));
}

#[test]
fn the_states_of_a_session_go_with_it() {
    let folder = tempfile::tempdir().unwrap();
    let (_store, extensions) = open(&folder);
    let [a, b] = [(); 2].map(|()| SessionId::new());
    let [of_a, of_b] = [a, b].map(|id| id.to_string());
    publish(&extensions, None);
    for owner in [SHARED, PROJECT, &of_a, &of_b] {
        save(&extensions, 1, owner, &format!("of {owner}"));
    }
    extensions.set_known(a, "[1]").unwrap();
    extensions.set_known(a, "[2]").unwrap();
    assert_eq!(extensions.known(a).unwrap().as_deref(), Some("[2]"));
    assert_eq!(
        extensions.recent_states("todo", 2).unwrap()[0].owner,
        SHARED
    );
    assert_eq!(extensions.recent_states("todo", 9).unwrap().len(), 4);

    extensions.forget_session(a).unwrap();
    assert_eq!(state(&extensions, &of_a), None);
    assert_eq!(state(&extensions, &of_b), some(1, &format!("of {of_b}")));
    assert_eq!(state(&extensions, PROJECT), some(1, "of project:/shop"));
    assert_eq!(extensions.known(a).unwrap(), None);

    assert!(!extensions.is_known().unwrap());
    extensions.set_known(b, "[1]").unwrap();
    assert!(extensions.is_known().unwrap());

    extensions.remove("todo").unwrap();
    assert_eq!(extensions.all().unwrap(), []);
    assert_eq!(state(&extensions, PROJECT), None);
    // Somebody may still know version 1.
    assert_eq!(publish(&extensions, None), Some(2));
    assert_eq!(state(&extensions, SHARED), None);
    assert_eq!(extensions.versions("todo").unwrap().len(), 1);
}

#[test]
fn a_damaged_file_is_set_aside() {
    let folder = tempfile::tempdir().unwrap();
    let (store, extensions) = open(&folder);
    publish(&extensions, None);
    drop((extensions, store));
    let file = folder.path().join("extensions.db");
    fs::write(
        &file,
        "This isn't a database, and it's long enough to be noticed. ".repeat(99),
    )
    .unwrap();
    let (_store, extensions) = open(&folder);
    assert!(extensions.problem().is_some());
    assert_eq!(extensions.all().unwrap(), []);
    assert!(folder.path().join("extensions.db.damaged").exists());
    assert_eq!(publish(&extensions, None), Some(1));
}

#[test]
fn a_file_that_cant_be_used_keeps_nobody_from_starting() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path(), Duration::from_secs(5)).unwrap();
    fs::create_dir(folder.path().join("extensions.db")).unwrap();
    let extensions = store.extensions().unwrap();
    let problem = extensions.problem().unwrap();
    assert!(
        problem.contains("runs without your extensions"),
        "{problem}"
    );
    assert_eq!(extensions.all().unwrap(), []);
    // Whatever somebody publishes now is there until the host ends.
    assert_eq!(publish(&extensions, None), Some(1));
}

#[test]
fn switching_off_and_on_keeps_what_there_was_before() {
    let folder = tempfile::tempdir().unwrap();
    let (_store, extensions) = open(&folder);
    publish(&extensions, None);
    save(&extensions, 1, SHARED, "five");
    publish(&extensions, Some(1));
    save(&extensions, 2, SHARED, "seven");
    let switch = |version, off| {
        extensions
            .switch("todo", version, off, Timestamp(5))
            .unwrap()
    };
    switch(2, Some(""));
    // The user doesn't want it any more, so it stays off, whatever goes wrong now.
    let back = |now| extensions.take_back("todo", 2, Some(1), true, "It crashed.", Timestamp(now));
    assert_eq!(back(6).unwrap(), None);
    assert_eq!(
        extensions.get("todo").unwrap().unwrap().off.as_deref(),
        Some("")
    );
    switch(2, None);
    let lost = back(7).unwrap().unwrap();
    assert_eq!(lost[0].json, "seven");
    assert_eq!(state(&extensions, SHARED), some(1, "five"));
}

#[test]
fn an_older_version_can_only_save_what_nobody_else_has_changed() {
    let folder = tempfile::tempdir().unwrap();
    let (_store, extensions) = open(&folder);
    let [a, b] = [(); 2].map(|()| SessionId::new().to_string());
    let (a, b) = (&*a, &*b);
    publish(&extensions, None);
    save(&extensions, 1, a, "a");
    save(&extensions, 1, b, "b");
    let first = term(&extensions);
    publish(&extensions, Some(1));
    save(&extensions, 2, b, "new b");
    assert!(!save_as(&extensions, first, a, ["a", "late a"]));
    extensions
        .switch("todo", 2, Some(""), Timestamp(5))
        .unwrap();
    assert!(save_as(&extensions, first, a, ["a", "late a"]));
    assert!(save_as(&extensions, first, SHARED, ["", "late"]));
    assert!(!save_as(&extensions, first, b, ["b", "late b"]));
    assert_eq!(state(&extensions, a), some(1, "late a"));
    assert_eq!(state(&extensions, b), some(2, "new b"));
}

/// Whoever runs it now has read the states anew, so a process from before can't change them any more.
#[test]
fn a_version_that_counts_again_is_another_one() {
    let folder = tempfile::tempdir().unwrap();
    let (_store, extensions) = open(&folder);
    // Everything happens at the same time.
    let switch = |version, off| {
        extensions
            .switch("todo", version, off, Timestamp(5))
            .unwrap()
    };
    publish(&extensions, None);
    save(&extensions, 1, SHARED, "one");
    publish(&extensions, Some(1));
    switch(1, None);
    let first = term(&extensions);
    // Nothing changes, so whoever runs it goes on.
    switch(1, None);
    assert_eq!(term(&extensions), first);
    switch(2, None);
    switch(1, None);
    let second = term(&extensions);
    assert_eq!((first.version, second.version), (1, 1));
    assert!(!save_as(&extensions, first, SHARED, ["one", "late"]));
    assert!(save_as(&extensions, second, SHARED, ["one", "two"]));
    // Now nobody runs it, but there's something that the first one doesn't know.
    switch(1, Some(""));
    assert!(!save_as(&extensions, first, SHARED, ["one", "late"]));
    assert!(save_as(&extensions, second, SHARED, ["two", "three"]));
    assert_eq!(state(&extensions, SHARED), some(1, "three"));
}
