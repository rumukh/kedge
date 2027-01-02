//! What's kept, how it comes back, and what becomes of it later.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    thread,
    time::{Duration, Instant, SystemTime},
};

use sepulkit_saved::{
    Back, Drives, Found, How, Loss, Names, NotSaved, Settled, Store, find, pattern::Pattern,
};
use tempfile::TempDir;

use crate::{
    drive::Drive,
    world::{Files, World, about, kept, loss},
};

const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Keeps something, and does this to it.
fn after(world: &World, losses: &[Loss], command: impl FnOnce()) -> Settled {
    let pending = world.keep(losses);
    command();
    world.store().settle(pending)
}

fn delete(world: &World, name: &str) -> Settled {
    let path = world.path(name);
    after(world, &[loss(path.clone(), How::Deletes)], || {
        let deleted = fs::remove_dir_all(&path).or_else(|_| fs::remove_file(&path));
        deleted.unwrap();
    })
}

/// Brings back everything that's kept.
fn bring_back(store: &Store) -> Vec<Back> {
    let entries = store.list().into_iter().zip(100..);
    let back =
        entries.flat_map(|(mut entry, number)| store.restore(&mut entry, |_| true, about(number)));
    back.map(|(_, back)| back).collect()
}

/// What would be lost.
fn found(world: &World, losses: &[Loss]) -> Vec<String> {
    let found = look(world, losses);
    let root = world.path("");
    let name = |path: &Path| {
        path.strip_prefix(&root)
            .unwrap()
            .to_str()
            .unwrap()
            .replace('\\', "/")
    };
    let mut names: Vec<String> = found.files.iter().map(|file| name(&file.path)).collect();
    names.sort();
    names
}

fn look(world: &World, losses: &[Loss]) -> Found {
    let git = || world.command();
    find(losses, &git, Instant::now() + HOUR)
}

fn link_folder(folder: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(folder, link).unwrap();
    #[cfg(windows)]
    {
        // Unlike other links, this kind needs no special rights.
        let mut make = std::process::Command::new("cmd");
        make.args(["/d", "/c", "mklink", "/j"]).args([link, folder]);
        assert!(make.output().unwrap().status.success());
    }
}

/// A program that only starts another one and waits for it, as the `git` in the `PATH` does on Windows. That one writes
/// something into `alive` for as long as it lives. Whatever else it's asked, it doesn't care.
fn endless(folder: PathBuf) -> Command {
    let mut program;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        program = Command::new("cmd");
        program.raw_arg(
            "/d /c cmd /d /c \"for /l %i in (1,1,60) do @(echo x>>alive & ping -n 2 127.0.0.1 >nul)\" & rem",
        );
    }
    #[cfg(unix)]
    {
        program = Command::new("sh");
        let inner = "for i in $(seq 300); do echo x >> alive; sleep 0.2; done";
        program.args(["-c", &format!("sh -c '{inner}'; true"), "git"]);
    }
    program.current_dir(folder);
    program
}

#[test]
fn a_git_that_takes_too_long_ends_with_everything_that_it_has_started() {
    let world = World::new();
    world.write("shop/a.txt", "a");
    world.git("shop", &["init", "-q"]);
    let git = || endless(world.path("own"));
    let losses = [loss(world.path("shop/a.txt"), How::Deletes)];
    let found = find(&losses, &git, Instant::now() + Duration::from_secs(8));
    assert_eq!(found.files.len(), 1, "then it counts as lost");
    let written = || fs::metadata(world.path("own/alive")).unwrap().len();
    let before = written();
    thread::sleep(Duration::from_secs(3));
    assert_eq!(written(), before, "it still goes on");
}

#[test]
fn a_file_comes_back_as_it_was() {
    let world = World::new();
    let long = format!(
        "other/{}a.txt",
        "a long name that needs its room/".repeat(12)
    );
    world.write(&long, "a");
    world.write("other/read only.txt", "b");
    world.write("other/in use.txt", "");
    fs::create_dir(world.path("other/nothing")).unwrap();
    let time = SystemTime::now() - 100 * DAY;
    let file = world.path("other/read only.txt");
    let open = fs::OpenOptions::new().write(true).open(&file).unwrap();
    open.set_modified(time).unwrap();
    drop(open);
    let mut rights = fs::metadata(&file).unwrap().permissions();
    rights.set_readonly(true);
    fs::set_permissions(&file, rights.clone()).unwrap();
    // On Windows, nobody else could even read this one.
    #[cfg(windows)]
    let _in_use = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_DELETE: u32 = 4;
        let mut options = fs::OpenOptions::new();
        let options = options.read(true).share_mode(FILE_SHARE_DELETE);
        options.open(world.path("other/in use.txt")).unwrap()
    };
    let settled = delete(&world, "other");
    assert_eq!((settled.saved.len(), settled.not_saved), (3, Vec::new()));
    assert!(!world.path("other").exists());
    assert_eq!(bring_back(&world.store()), vec![Back::Restored; 3]);
    assert_eq!(fs::read(world.path(&long)).unwrap(), b"a");
    assert!(world.path("other/nothing").is_dir());
    let about = fs::metadata(&file).unwrap();
    assert_eq!(about.modified().unwrap(), time);
    assert!(about.permissions().readonly());
    assert!(world.store().list().is_empty());
    let left = fs::read_dir(world.path("own/saved")).unwrap();
    assert_eq!(left.count(), 0);
    // Otherwise, nobody could delete it on Windows.
    #[expect(
        clippy::permissions_set_readonly_false,
        reason = "it's gone in a moment"
    )]
    rights.set_readonly(false);
    fs::set_permissions(&file, rights).unwrap();
}

/// The next content can begin with this one. For a command, nothing would be lost then.
#[test]
fn whoever_replaces_a_file_can_keep_exactly_what_was_in_it() {
    let world = World::new();
    let (store, path) = (world.store(), world.path("other/a.txt"));
    world.write("other/a.txt", "old\n");
    store.keep_content(about(1), &path, b"old\n").unwrap();
    world.write("other/a.txt", "old\nand more\n");
    let versions = store.versions(&path);
    let contents = versions.iter().map(|it| fs::read(&it.place).unwrap());
    assert_eq!(contents.collect::<Vec<_>>(), [b"old\n"]);
    assert!(store.versions(&world.path("other/b.txt")).is_empty());
    assert_eq!(bring_back(&store), [Back::Exchanged]);
    assert_eq!(fs::read(&path).unwrap(), b"old\n");

    // If nothing comes of it, nothing stays.
    let before = store.list().len();
    let entry = store.keep_content(about(2), &path, b"old\n").unwrap();
    store.delete(&entry);
    assert_eq!(store.list().len(), before);
    assert!(
        store
            .keep_content(about(3), &world.path("other/b.txt"), b"")
            .is_err()
    );
    assert_eq!(store.list().len(), before);
}

#[test]
fn a_file_goes_away_in_one_step() {
    for name in ["other/a.txt", "drives/x/a.txt"] {
        let world = World::new();
        let (store, path) = (world.store(), world.path(name));
        world.write(name, "a");
        let taken = store.take(about(1), &path, |content| content == b"a");
        assert!(taken.unwrap().is_some() && !path.exists());
        assert_eq!(store.versions(&path).len(), 1);
        assert_eq!(bring_back(&store), [Back::Restored]);
        assert_eq!(fs::read(&path).unwrap(), b"a");
        assert!(store.list().is_empty());

        // Somebody was faster.
        let taken = store.take(about(2), &path, |content| content == b"b");
        assert!(taken.unwrap().is_none() && store.list().is_empty());
        assert_eq!(fs::read(&path).unwrap(), b"a");

        // And then once more.
        let taken = store.take(about(3), &path, |_| {
            world.write(name, "c");
            false
        });
        assert!(taken.unwrap().is_none());
        assert_eq!(fs::read(&path).unwrap(), b"c");
        let kept = store.versions(&path);
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::read(&kept[0].place).unwrap(), b"a");

        assert!(
            store
                .take(about(4), &world.path("other/none"), |_| true)
                .is_err()
        );
        assert!(
            store
                .take(about(5), path.parent().unwrap(), |_| true)
                .is_err()
        );
        assert_eq!(store.list().len(), 1);
    }
}

/// On Unix, nobody can hold on to a name.
#[cfg(windows)]
#[test]
fn a_file_that_a_program_needs_stays() {
    let world = World::new();
    world.write("other/a.txt", "a");
    let path = world.path("other/a.txt");
    let in_use = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let mut options = fs::OpenOptions::new();
        options.read(true).share_mode(FILE_SHARE_READ).open(&path)
    };
    assert!(world.store().take(about(1), &path, |_| true).is_err());
    drop(in_use);
    assert_eq!(fs::read(&path).unwrap(), b"a");
    assert!(world.store().list().is_empty());
}

/// A program of a stranger can turn a folder into a link at any moment.
#[cfg(windows)]
#[test]
fn nothing_is_taken_through_a_link() {
    let world = World::new();
    world.write("theirs/a.txt", "a");
    link_folder(&world.path("theirs"), &world.path("shop"));
    let path = world.path("shop/a.txt");
    assert!(world.store().take(about(1), &path, |_| true).is_err());
    assert!(path.exists() && world.store().list().is_empty());
}

/// `index.ts` is only the one that's here, although others have the same name.
#[test]
fn a_name_means_the_file_that_it_leads_to() {
    let world = World::new();
    for name in ["index.ts", "lib/index.ts", "lib/main.ts"] {
        world.write(&format!("other/{name}"), name);
    }
    delete(&world, "other");
    let mut entry = world.store().list().remove(0);
    // Where the command has run.
    entry.about.folder = world.path("other");
    let named = |name: &str, from: &str| {
        let mut found = entry.named(name, &world.path(from));
        found.sort();
        found
    };
    let path = |name: &str| world.path(&format!("other/{name}"));
    assert_eq!(named("index.ts", "other"), [path("index.ts")]);
    assert_eq!(named("index.ts", "other/lib"), [path("lib/index.ts")]);
    assert_eq!(named("index.ts", "own"), [path("index.ts")]);
    let both = [path("lib/index.ts"), path("lib/main.ts")];
    assert_eq!(named("lib", "other"), both);
    assert_eq!(named("main.ts", "own"), [path("lib/main.ts")]);
    assert!(named("n.ts", "own").is_empty());
}

/// If somebody goes on with a file, they'd change both.
#[test]
fn what_is_still_there_has_no_second_name() {
    for (how, is_guess) in [
        (How::Deletes, false),
        (How::Moves, false),
        (How::Replaces, false),
        (How::Replaces, true),
    ] {
        let world = World::new();
        let anywhere = Names {
            pattern: Pattern::new("*"),
            is_deep: true,
            last: None,
        };
        let lost = Loss {
            names: Some(anywhere),
            is_guess,
            ..loss(world.path("other"), how)
        };
        for name in [
            "there", "busy", "moved", "again", "changed", "longer", "gone",
        ] {
            world.write(&format!("other/{name}.txt"), name);
        }
        let settled = after(&world, &[lost], || {
            fs::rename(world.path("other/moved.txt"), world.path("moved.txt")).unwrap();
            // Somebody else goes on with it.
            fs::write(world.path("other/busy.txt"), "data").unwrap();
            let new = [
                ("again", "again"),
                ("changed", "new"),
                ("longer", "longer now"),
                ("gone", ""),
            ];
            for (name, content) in new {
                let name = format!("other/{name}.txt");
                fs::remove_file(world.path(&name)).unwrap();
                if !content.is_empty() {
                    world.write(&name, content);
                }
            }
        });
        // If it goes to where it can be gone soon, it's lost.
        let mut expected = vec!["changed", "gone"];
        expected.extend((how == How::Replaces).then_some("busy"));
        expected.extend((how == How::Replaces && !is_guess).then_some("moved"));
        assert_eq!(
            (settled.saved.len(), settled.not_saved),
            (expected.len(), Vec::new())
        );
        let expected = expected.iter().map(|name| {
            let path = world.path(&format!("other/{name}.txt"));
            (path, name.as_bytes().to_vec())
        });
        assert_eq!(kept(&world.store()), expected.collect::<Files>());
    }
}

/// A second name belongs to the same file. So nobody may take what's in there now for what was in it.
#[test]
fn a_new_content_isnt_the_old_one() {
    let world = World::new();
    world.write("other/a.txt", "old");
    world.write("other/b.txt", "old");
    let losses =
        ["a", "b"].map(|name| loss(world.path(&format!("other/{name}.txt")), How::Deletes));
    let write = || {
        fs::write(world.path("other/a.txt"), "new content").unwrap();
        fs::remove_dir_all(world.path("other")).unwrap();
    };
    let settled = after(&world, &losses, write);
    assert_eq!(settled.saved.len(), 1);
    assert_eq!(settled.not_saved.len(), 1);
    assert_eq!(settled.not_saved[0].path, world.path("other/a.txt"));

    // If somebody knows it before, it's a copy.
    let world = World::new();
    world.write("other/c.txt", "old");
    let losses = [How::Deletes, How::Replaces].map(|how| loss(world.path("other/c.txt"), how));
    let settled = after(&world, &losses, || {
        world.write("other/c.txt", "new content")
    });
    assert_eq!((settled.saved.len(), settled.not_saved), (1, Vec::new()));
}

/// Otherwise, an agent could put a file where it's not allowed to: it deletes one that it has made, puts a
/// link in the place of its folder, and brings it back.
#[test]
fn nothing_comes_back_through_a_link() {
    let world = World::new();
    world.write("other/a/a.txt", "a");
    world.write("other/b/c/a.txt", "a");
    world.write("precious/a/a.txt", "precious");
    delete(&world, "other");
    link_folder(&world.path("precious"), &world.path("other"));
    let back = bring_back(&world.store());
    let is_none = back.iter().all(|it| matches!(it, Back::Failed(_)));
    assert!(back.len() == 2 && is_none, "{back:?}");
    let read = |name: &str| fs::read(world.path(name)).unwrap();
    assert_eq!(read("precious/a/a.txt"), b"precious");
    assert!(!world.path("precious/b").exists());
    let link = world.path("other");
    fs::remove_file(&link)
        .or_else(|_| fs::remove_dir(&link))
        .unwrap();
    assert_eq!(bring_back(&world.store()), [Back::Restored, Back::Restored]);
    assert_eq!(read("other/a/a.txt"), b"a");
}

/// The same with a program that's still at work in there. Between a look at the folder and its end, there's only a moment.
#[cfg(windows)]
#[test]
fn nobody_leads_a_file_elsewhere_at_the_last_moment() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let world = World::new();
    for number in 0..300 {
        world.write(&format!("shop/a/{number}.txt"), "made up");
    }
    assert_eq!(delete(&world, "shop/a").saved.len(), 300);
    let [place, aside, link, theirs] =
        ["shop/a", "shop/aside", "shop/link", "theirs"].map(|name| world.path(name));
    fs::create_dir(&aside).unwrap();
    fs::create_dir(&theirs).unwrap();
    link_folder(&theirs, &link);
    let is_over = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            for number in 0.. {
                let _ = fs::create_dir(&place);
                let _ = fs::rename(&place, aside.join(number.to_string()));
                let _ = fs::rename(&link, &place);
                let _ = fs::rename(&place, &link);
                if is_over.load(Ordering::Relaxed) {
                    break;
                }
            }
        });
        let back = bring_back(&world.store());
        is_over.store(true, Ordering::Relaxed);
        assert!(back.contains(&Back::Restored), "{:?}", back[0]);
    });
    assert_eq!(fs::read_dir(&theirs).unwrap().count(), 0);
}

#[test]
fn nothing_is_overwritten_when_something_comes_back() {
    let world = World::new();
    for name in ["a", "b", "c", "d/e", "f", "saved.json"] {
        world.write(&format!("other/{name}"), "old");
    }
    delete(&world, "other");
    world.write("other/a", "older");
    world.write("other/f", "");
    fs::create_dir_all(world.path("other/b")).unwrap();
    world.write("other/c", "old");
    world.write("other/d", "a file now");
    let store = world.store();
    let bring_back = |number: u32| {
        let mut all = store.list().into_iter();
        let mut entry = all.find(|entry| entry.about.id == about(1).id).unwrap();
        let done = store.restore(&mut entry, |_| true, about(number));
        let done = done.into_iter().map(|(kept, back)| {
            let name = kept
                .path
                .strip_prefix(world.path("other"))
                .unwrap()
                .to_owned();
            let back = match back {
                Back::Failed(_) => "failed".into(),
                back => format!("{back:?}"),
            };
            format!("{} {back}", name.display()).replace('\\', "/")
        });
        let mut done: Vec<String> = done.collect();
        done.sort();
        done
    };
    let expected = [
        "a Exchanged",
        "b failed",
        "c IsThere",
        "d/e failed",
        // Nobody misses an empty file.
        "f Restored",
        "saved.json Restored",
    ];
    assert_eq!(bring_back(2), expected);
    let read = |name: &str| fs::read_to_string(world.path(name)).unwrap();
    assert_eq!(
        (&*read("other/a"), &*read("other/d")),
        ("old", "a file now")
    );
    // What was in the way is there now, and what didn't work can be tried again.
    let mut all = store.list().into_iter();
    let last = all.find(|entry| entry.about.id == about(2).id).unwrap();
    let last: Vec<_> = last
        .files()
        .map(|kept| fs::read(&kept.place).unwrap())
        .collect();
    assert_eq!(last, [b"older"]);
    fs::remove_file(world.path("other/d")).unwrap();
    fs::remove_dir(world.path("other/b")).unwrap();
    assert_eq!(bring_back(3), ["b Restored", "d/e Restored"]);
    assert_eq!((&*read("other/b"), &*read("other/d/e")), ("old", "old"));
}

#[test]
fn what_a_build_makes_again_isnt_lost() {
    const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# made by a build";
    for (folder, files, is_lost) in [
        ("x", &[("CACHEDIR.TAG", TAG), ("a.o", "a")][..], false),
        ("x", &[("CACHEDIR.TAG", "a"), ("a.o", "a")], true),
        ("x", &[("pyvenv.cfg", ""), ("lib/a.py", "a")], false),
        // Somebody has made the environment right in their project.
        (
            "x",
            &[("pyvenv.cfg", ""), ("lib/a.py", "a"), ("my work.py", "a")],
            true,
        ),
        ("node_modules", &[("a/package.json", "{}")], false),
        (
            "dist",
            &[
                ("../.gitignore", "dist"),
                ("../package.json", "{}"),
                ("a.js", "a"),
            ],
            false,
        ),
        // Git doesn't ignore it, or there's nothing that could make it.
        (
            "dist",
            &[
                ("../.gitignore", "x"),
                ("../package.json", "{}"),
                ("a.js", "a"),
            ],
            true,
        ),
        ("dist", &[("../.gitignore", "dist"), ("a.js", "a")], true),
        (
            "mine",
            &[
                ("../.gitignore", "mine"),
                ("../package.json", "{}"),
                ("a.js", "a"),
            ],
            true,
        ),
    ] {
        let world = World::new();
        fs::create_dir(world.path("shop")).unwrap();
        world.git("shop", &["init", "-q"]);
        for (name, content) in files {
            let name = match name.strip_prefix("../") {
                Some(name) => format!("shop/{name}"),
                None => format!("shop/{folder}/{name}"),
            };
            world.write(&name, content);
        }
        let last = format!("shop/{folder}/{}", files.last().unwrap().0);
        for (name, how) in [
            ("shop", How::Cleans),
            (&*format!("shop/{folder}"), How::Deletes),
            (&*last, How::Deletes),
        ] {
            let found = found(&world, &[loss(world.path(name), how)]);
            let is_found = found.contains(&last);
            assert_eq!(is_found, is_lost, "{name} of {files:?}: {found:?}");
        }
    }
}

/// What git has isn't lost, unless its repository goes as well.
#[test]
fn git_has_what_was_committed() {
    let world = World::new();
    for name in ["a.txt", "B.txt", "src/c.txt"] {
        world.write(&format!("shop/{name}"), "a");
    }
    world.git("shop", &["init", "-q"]);
    world.git("shop", &["add", "-A"]);
    world.git("shop", &["commit", "-qm", "a"]);
    world.git("shop", &["worktree", "add", "-q", "-b", "b", "../fix"]);
    for name in [
        "shop/a.txt",
        "shop/new/b.txt",
        "shop/src/d.log",
        "fix/a.txt",
    ] {
        world.write(name, "changed");
    }
    let finds = |losses: &[Loss], expected: &[&str]| {
        assert_eq!(found(&world, losses), expected, "{losses:?}");
    };
    let gone = |name: &str| loss(world.path(name), How::Deletes);
    finds(&[gone("shop/src")], &["shop/src/d.log"]);
    finds(&[gone("shop/a.txt"), gone("shop/B.txt")], &["shop/a.txt"]);
    let is_blind = world.path("shop/b.TXT").exists();
    if is_blind {
        world.write("shop/B.txt", "changed");
        finds(
            &[loss(world.path("shop/b.TXT"), How::Replaces)],
            &["shop/B.txt"],
        );
        world.git("shop", &["checkout", "B.txt"]);
    }
    world.write("shop/.git/info/exclude", "*.log");
    let all = ["shop/a.txt", "shop/new/b.txt", "shop/src/d.log"];
    // It doesn't go through a link.
    world.write("precious/a.txt", "precious");
    link_folder(&world.path("precious"), &world.path("shop/link"));
    finds(&[loss(world.path("shop/src"), How::Resets)], &all);
    finds(&[loss(world.path("shop/src"), How::Cleans)], &all);
    // It refuses to throw away anything but what it should ignore.
    finds(
        &[loss(world.path("shop"), How::Switches)],
        &["shop/src/d.log"],
    );
    finds(&[gone("fix")], &["fix/a.txt"]);
    let names = |folder: &str, pattern: &str, is_deep| Loss {
        names: Some(Names {
            pattern: Pattern::new(pattern),
            is_deep,
            last: None,
        }),
        ..gone(folder)
    };
    finds(&[names("shop", "*.txt", false)], &["shop/a.txt"]);
    let texts = ["shop/a.txt", "shop/new/b.txt"];
    finds(&[names("shop", "*.txt", true)], &texts);
    finds(&[names("shop", "s*", false)], &["shop/src/d.log"]);
    // The repository of a worktree is somewhere else.
    for (folder, is_deep, missed) in [("shop", true, 1), ("fix", true, 0), ("fix", false, 0)] {
        let missing = look(&world, &[names(folder, "*", is_deep)]).others;
        assert_eq!(missing.len(), missed, "{folder}: {missing:?}");
    }
    // Something that was moved can be gone soon.
    for how in [How::Deletes, How::Replaces] {
        let both = found(&world, &[loss(world.path("shop"), how), gone("fix/B.txt")]);
        let has = |name: &str| both.iter().any(|it| it == name);
        assert!(
            has("shop/src/c.txt") && has("shop/.git/HEAD") && has("fix/B.txt"),
            "{both:?}"
        );
    }

    // Its settings could make git run a program, or sign in somewhere.
    for line in [
        "[include]\npath = //server/a",
        "[filter \"a\"]\nclean = b",
        "[a][filter \"a\"]clean = b",
        "[core]\nworktree = /",
        "[core] worktree = /",
        "[core]\nexcludesfile = /\"/server/a\"",
        "[core]\nexcludesfile = /\\\n/server/a",
    ] {
        let config = world.path("shop/.git/config");
        let before = fs::read_to_string(&config).unwrap();
        fs::write(&config, format!("{before}\n{line}\n")).unwrap();
        finds(&[gone("shop/src")], &["shop/src/c.txt", "shop/src/d.log"]);
        fs::write(&config, before).unwrap();
    }
    let own = "shop/.git/worktrees/fix/config.worktree";
    world.write(own, "[filter \"a\"]\nclean = b");
    finds(&[gone("fix/B.txt")], &["fix/B.txt"]);

    // Git takes the next one further up if this isn't a real one.
    fs::create_dir_all(world.path("shop/damaged/.git")).unwrap();
    let name = "shop/damaged/mine.txt";
    world.write(name, "mine");
    finds(&[gone(name)], &[name]);
}

/// It only knows which commit they're at, and says nothing as long as that doesn't change.
#[test]
fn git_says_nothing_about_other_repositories() {
    let world = World::new();
    let make = |name: &str| {
        world.write(&format!("{name}/a.txt"), "a");
        world.git(name, &["init", "-q"]);
        world.git(name, &["add", "-A"]);
        world.git(name, &["commit", "-qm", "a"]);
    };
    make("lib");
    make("shop/src/deep/mine");
    make("shop");
    let add = ["submodule", "--quiet", "add", "../lib", "src/lib"];
    world.git("shop", &add);
    world.git("shop", &["commit", "-qm", "lib"]);
    let finds = |names: Option<Names>| {
        let loss = Loss {
            names,
            ..loss(world.path("shop/src"), How::Deletes)
        };
        let found = found(&world, &[loss]);
        let is_head = |name: &String| name.ends_with(".git/HEAD");
        let is_file = |name: &String| !name.contains("/.git/") || is_head(name);
        found.into_iter().filter(is_file).collect::<Vec<_>>()
    };
    let mine = ["shop/src/deep/mine/.git/HEAD", "shop/src/deep/mine/a.txt"];
    assert_eq!(finds(None), mine);
    world.write("shop/src/lib/a.txt", "changed");
    world.write("shop/src/lib/b.txt", "new");
    let theirs = ["shop/src/lib/a.txt", "shop/src/lib/b.txt"];
    assert_eq!(finds(None), [mine, theirs].concat());
    let names = |pattern: &str, is_deep| Names {
        pattern: Pattern::new(pattern),
        is_deep,
        last: None,
    };
    assert_eq!(finds(Some(names("*", false))), [mine, theirs].concat());
    assert_eq!(finds(Some(names("b*", true))), ["shop/src/lib/b.txt"]);
}

/// Windows and macOS don't care about upper and lower case, but git's list does.
#[test]
fn a_name_can_have_another_case_in_gits_list() {
    let world = World::new();
    world.write("shop/src/a.txt", "a");
    world.write("shop/b.txt", "b");
    world.git("shop", &["init", "-q"]);
    world.git("shop", &["add", "-A"]);
    world.git("shop", &["commit", "-qm", "a"]);
    for (from, to) in [("src", "SRC"), ("b.txt", "B.txt")] {
        let folder = world.path("shop");
        fs::rename(folder.join(from), folder.join(to)).unwrap();
    }
    world.write("shop/SRC/a.txt", "changed");
    world.write("shop/B.txt", "changed");
    for (name, expected) in [
        ("shop/SRC", "shop/SRC/a.txt"),
        ("shop/SRC/a.txt", "shop/SRC/a.txt"),
        ("shop/B.txt", "shop/B.txt"),
    ] {
        let found = found(&world, &[loss(world.path(name), How::Deletes)]);
        let found: Vec<String> = found.iter().map(|it| it.to_uppercase()).collect();
        assert_eq!(found, [expected.to_uppercase()], "{name}");
    }
}

#[test]
fn everything_goes_after_14_days() {
    const HALF: &str = "01234567-89ab-cdef-0123-456789abcdef";
    let world = World::new();
    world.write("other/a.txt", "a");
    delete(&world, "other");
    // Somebody was killed before there was a list, or had a folder with this name before.
    world.write(&format!("own/saved/{HALF}/1-a.txt"), "a");
    world.write("own/saved/games/1.sav", "a year of playing");
    let store = world.store();
    let left = |days: u32| {
        store.clean(SystemTime::now() + days * DAY + HOUR, |_| false);
        let left = fs::read_dir(world.path("own/saved")).unwrap();
        let left = left.map(|it| it.unwrap().file_name().into_string().unwrap());
        let mut left: Vec<String> = left.collect();
        left.sort();
        left
    };
    assert_eq!(left(13), [about(1).id, HALF.into(), "games".into()]);
    assert_eq!(left(14), ["games"]);
}

/// Sepulkit can end at any moment, and so can the computer.
#[test]
fn what_nobody_has_finished_is_finished_later() {
    let world = World::new();
    world.write("other/gone.txt", "gone");
    world.write("other/there.txt", "there");
    drop(world.keep(&[loss(world.path("other"), How::Deletes)]));
    fs::remove_file(world.path("other/gone.txt")).unwrap();
    let store = world.store();
    let now = SystemTime::now();
    store.clean(now + HOUR / 2, |_| false);
    assert_eq!(kept(&store).len(), 2, "it can still be running");
    store.clean(now + 2 * HOUR, |id| id == about(1).id);
    assert_eq!(kept(&store).len(), 2, "it's still running");
    store.clean(now + 2 * HOUR, |_| false);
    assert_eq!(kept(&store).into_values().collect::<Vec<_>>(), [b"gone"]);
}

/// It says what to move and what to delete. Whatever is in there, nothing outside may be touched.
#[test]
fn a_damaged_list_does_no_harm() {
    let world = World::new();
    world.write("precious.txt", "precious");
    let (precious, to) = (world.path("precious.txt"), world.path("to.txt"));
    let folder = world.path("own/saved/x");
    let list = |id: &str, path: &Path, place: PathBuf| {
        let files =
            serde_json::json!([{ "path": path, "place": place, "size": 8, "is_copy": false }]);
        let list = serde_json::json!({
            "id": id, "command": "", "folder": "", "at": 0, "owner": world.path("own/saved"),
            "is_over": true, "files": files,
        });
        list.to_string()
    };
    for text in [
        String::new(),
        "{".into(),
        "[]".into(),
        list("other", &to, folder.join("1-a.txt")),
        list("x", &to, precious.clone()),
        list("x", &to, folder.join("../../../precious.txt")),
        list("x", &to, folder.join("..")),
        list("x", &to, folder.clone()),
        list("x", Path::new("to.txt"), folder.join("1-a.txt")),
        list("../x", &to, folder.join("1-a.txt")),
    ] {
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("saved.json"), &text).unwrap();
        for back in bring_back(&world.store()) {
            assert!(matches!(back, Back::Failed(_)), "{text}");
        }
        world.store().clean(SystemTime::now() + 15 * DAY, |_| false);
        assert_eq!(fs::read(&precious).unwrap(), b"precious", "{text}");
        assert!(!to.exists(), "{text}");
        let _ = fs::remove_dir_all(&folder);
    }
}

/// Git can be slow, and so can a disk.
#[test]
fn if_there_was_no_time_to_look_it_says_so() {
    let world = World::new();
    world.write("other/a.txt", "a");
    let git = || world.command();
    let path = world.path("other");
    for (how, is_guess, missed) in [
        (How::Deletes, false, 1),
        (How::Replaces, true, 1),
        (How::Moves, true, 0),
    ] {
        let losses = [Loss {
            is_guess,
            ..loss(path.clone(), how)
        }];
        let pending = world
            .store()
            .keep(about(1), find(&losses, &git, Instant::now()));
        let settled = world.store().settle(pending);
        assert_eq!((settled.saved.len(), settled.not_saved.len()), (0, missed));
    }
    // Nobody waits for a copy only because of a guess. Then a second name has to be enough, and if it isn't,
    // somebody hears of it.
    let guess = Loss {
        is_guess: true,
        ..loss(path.clone(), How::Replaces)
    };
    let certain = loss(path.clone(), How::Deletes);
    for (losses, content, is_another, expected) in [
        (vec![guess.clone()], "new", false, (0, 1)),
        (vec![guess.clone()], "new", true, (1, 0)),
        (vec![certain, guess], "newer than that", false, (0, 1)),
    ] {
        world.write("other/a.txt", "a");
        let mut found = find(&losses, &git, Instant::now() + HOUR);
        found.guesses_end = Some(Instant::now());
        let pending = world.store().keep(about(1), found);
        if is_another {
            fs::remove_file(path.join("a.txt")).unwrap();
        }
        fs::write(path.join("a.txt"), content).unwrap();
        let settled = world.store().settle(pending);
        assert_eq!((settled.saved.len(), settled.not_saved.len()), expected);
        bring_back(&world.store());
    }
}

/// Whoever deletes a lot may need the space.
#[test]
fn there_is_only_so_much_room() {
    let world = World::new();
    for (name, size) in [("large", (1 << 30) + 1), ("film", 101 << 20), ("notes", 5)] {
        world.write(&format!("other/{name}"), "");
        let file = fs::OpenOptions::new()
            .write(true)
            .open(world.path(&format!("other/{name}")));
        file.unwrap().set_len(size).unwrap();
    }
    let settled = after(&world, &[loss(world.path("other"), How::Replaces)], || {
        fs::remove_dir_all(world.path("other")).unwrap();
    });
    let too_much = NotSaved {
        path: world.path("other/large"),
        why: "too much to save".into(),
    };
    // One of them is too large for a copy, but nobody has written into it.
    assert_eq!(
        (settled.saved.len(), settled.not_saved),
        (2, vec![too_much])
    );

    let world = World::new();
    for number in 0..5_001 {
        world.write(&format!("many/{number}"), "");
    }
    let old = world.path("many/77");
    let file = fs::OpenOptions::new().write(true).open(&old).unwrap();
    file.set_modified(SystemTime::now() - DAY).unwrap();
    let pending = world.keep(&[loss(world.path("many"), How::Deletes)]);
    let missed: Vec<&NotSaved> = pending.missed().collect();
    // If git couldn't tell, the one that nobody has changed for the longest time is most likely in a commit.
    let too_many = NotSaved {
        path: old,
        why: "more than 5000 files".into(),
    };
    assert_eq!(missed, [&too_many]);
    // What isn't gone isn't worth a word.
    assert_eq!(world.store().settle(pending).not_saved, []);
}

/// A drive for 1,000 KB. It only has this much left, until somebody deletes something.
struct Full(u64, PathBuf);

impl Drives for Full {
    fn top(&self, _: &Path) -> Option<PathBuf> {
        None
    }

    fn tops(&self) -> Vec<PathBuf> {
        Vec::new()
    }

    fn space(&self, _: &Path) -> std::io::Result<(u64, u64)> {
        let free = if self.1.exists() { self.0 } else { 100 };
        Ok((free << 10, 1_000 << 10))
    }
}

#[test]
fn the_oldest_go_if_a_drive_is_nearly_full() {
    let world = World::new();
    let own = world.path("own/saved");
    for number in 1..=4 {
        world.write("other/a.txt", &number.to_string().repeat(1 << 10));
        let git = || world.command();
        let losses = [loss(world.path("other"), How::Deletes)];
        let mut about = about(number);
        about.at += u64::from(number);
        let pending = world
            .store()
            .keep(about, find(&losses, &git, Instant::now() + HOUR));
        fs::remove_dir_all(world.path("other")).unwrap();
        world.store().settle(pending);
    }
    // All of it together is only a small part of what's left, so that wouldn't help anybody.
    let store = |free, until: u32| {
        let full = Full(free, own.join(about(until).id));
        Store::with_drives(own.clone(), Arc::new(full))
    };
    store(50, 1).clean(SystemTime::now(), |_| false);
    assert_eq!(world.store().list().len(), 4);
    store(5, 2).clean(SystemTime::now(), |_| false);
    let left = world.store().list().into_iter();
    let left: Vec<String> = left.map(|entry| entry.about.id).collect();
    assert_eq!(left, [about(4).id, about(3).id]);
    // Bringing something back needs some space, too, but it doesn't take the place of that.
    world.write("other/a.txt", "new");
    let back = bring_back(&store(50, 3));
    assert_eq!(back, [Back::Exchanged, Back::Exchanged]);
}

/// Second names only work on the same drive. Nothing of Sepulkit stays at the top of another one.
#[test]
fn each_drive_has_a_folder_of_its_own() {
    let world = World::new();
    for name in ["drives/x/a.txt", "drives/stick/b.txt", "c.txt"] {
        world.write(name, name);
    }
    let names = ["drives/x/a.txt", "drives/stick/b.txt", "c.txt"];
    let losses = names.map(|name| loss(world.path(name), How::Deletes));
    let throw_away = || {
        let gone = || {
            names
                .iter()
                .for_each(|name| drop(fs::remove_file(world.path(name))))
        };
        after(&world, &losses, gone)
    };
    let settled = throw_away();
    let expected = NotSaved {
        path: world.path("drives/stick/b.txt"),
        why: "on a drive where nothing can be saved".into(),
    };
    assert_eq!(
        (settled.saved.len(), settled.not_saved),
        (2, vec![expected])
    );
    let top = world.path("drives/x/.sepulkit-saved");
    assert!(top.exists() && !world.path("drives/stick/.sepulkit-saved").exists());
    // It's one command, wherever its files are.
    let store = world.store();
    assert_eq!(store.list().len(), 1);
    assert_eq!(bring_back(&store), [Back::Restored, Back::Restored]);
    assert_eq!(fs::read(world.path(names[0])).unwrap(), names[0].as_bytes());
    assert!(!top.exists());

    // Somebody else's are there, too.
    throw_away();
    let other = Store::with_drives(
        world.path("another"),
        Arc::new(Tops(world.path("drives/x"))),
    );
    assert!(other.list().is_empty());
    other.clean(SystemTime::now() + 15 * DAY, |_| false);
    assert_eq!(store.list().len(), 1);
    store.list().iter().for_each(|entry| store.delete(entry));
    assert!(!top.exists());

    // `git add` would take it along.
    fs::create_dir(world.path("drives/x/.git")).unwrap();
    world.write(names[0], "a");
    assert_eq!(throw_away().saved.len(), 0);
    assert!(!top.exists());
    fs::remove_dir(world.path("drives/x/.git")).unwrap();

    // A link could lead to what the system runs when it starts.
    fs::create_dir(world.path("elsewhere")).unwrap();
    link_folder(&world.path("elsewhere"), &top);
    world.write(names[0], "a");
    assert_eq!(throw_away().saved.len(), 0);
    assert_eq!(fs::read_dir(world.path("elsewhere")).unwrap().count(), 0);
}

struct Tops(PathBuf);

impl Drives for Tops {
    fn top(&self, _: &Path) -> Option<PathBuf> {
        None
    }

    fn tops(&self) -> Vec<PathBuf> {
        vec![self.0.clone()]
    }
}

/// On somebody's desk, this would write to the top of their drives.
#[cfg(windows)]
#[test]
fn a_real_drive_has_one_that_only_the_user_can_open() {
    use std::os::windows::fs::MetadataExt;
    if std::env::var_os("CI").is_none() {
        return;
    }
    let world = World::new();
    let letter = |path: &Path| path.to_str().unwrap()[..1].to_uppercase();
    let own = letter(&world.path(""));
    let Some(top) = ["C", "D"].into_iter().find(|it| *it != own) else {
        return;
    };
    let folder = PathBuf::from(format!(r"{top}:\sepulkit-test-{}", std::process::id()));
    if fs::create_dir(&folder).is_err() {
        return;
    }
    fs::write(folder.join("a.txt"), "a").unwrap();
    let store = Store::new(world.path("own/saved"));
    let git = || world.command();
    let found = find(
        &[loss(folder.clone(), How::Deletes)],
        &git,
        Instant::now() + HOUR,
    );
    let pending = store.keep(about(1), found);
    fs::remove_dir_all(&folder).unwrap();
    assert_eq!(store.settle(pending).saved.len(), 1);
    let saved = PathBuf::from(format!(r"{top}:\.sepulkit-saved"));
    const HIDDEN: u32 = 2;
    assert_ne!(fs::metadata(&saved).unwrap().file_attributes() & HIDDEN, 0);
    let rights = std::process::Command::new("icacls")
        .arg(&saved)
        .output()
        .unwrap();
    let rights = String::from_utf8_lossy(&rights.stdout).into_owned();
    // And the system and administrators, who can open everything.
    assert_eq!(rights.matches(":(").count(), 3, "{rights}");
    assert_eq!(bring_back(&store), [Back::Restored]);
    assert_eq!(fs::read(folder.join("a.txt")).unwrap(), b"a");
    assert!(!saved.exists());
    fs::remove_dir_all(folder).unwrap();
}

/// Otherwise, a web server couldn't read a page any more that has come back.
#[cfg(windows)]
#[test]
fn whoever_may_read_a_folder_may_read_what_comes_back() {
    for how in [How::Replaces, How::Deletes] {
        let world = World::new();
        world.write("web/a.html", "a");
        let icacls = |name: &str, more: &[&str]| {
            let mut icacls = std::process::Command::new("icacls");
            let done = icacls.arg(world.path(name)).args(more).output().unwrap();
            String::from_utf8_lossy(&done.stdout).into_owned()
        };
        // Everybody.
        icacls("web", &["/grant", "*S-1-1-0:(OI)(CI)R"]);
        let rights = icacls("web/a.html", &[]);
        let file = world.path("web/a.html");
        after(&world, &[loss(file.clone(), how)], || match how {
            How::Deletes => fs::remove_file(&file).unwrap(),
            _ => fs::write(&file, "b").unwrap(),
        });
        bring_back(&world.store());
        assert_eq!(fs::read(&file).unwrap(), b"a");
        assert_eq!(icacls("web/a.html", &[]), rights, "{how:?}");
    }
}

/// Nobody knows any more who could open a folder that's gone.
#[cfg(unix)]
#[test]
fn only_the_user_can_open_a_folder_that_comes_back() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new();
    world.write("other/closed/a.txt", "a");
    delete(&world, "other");
    let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(world.path("own/saved")), 0o700);
    bring_back(&world.store());
    assert_eq!(mode(world.path("other/closed")), 0o700);
}

#[test]
fn a_full_disk_leaves_nothing_behind() {
    let Some(drive) = Drive::new(20) else {
        return;
    };
    let world = World::at(TempDir::new_in(drive.path()).unwrap());
    let content = "a".repeat(1_000);
    world.write("other/a.txt", &content);
    fs::create_dir(world.path("own/saved")).unwrap();
    // Until there's no room for a single byte.
    let mut size = 4 << 20;
    let mut number = 0;
    while size > 0 {
        number += 1;
        if fs::write(world.path("").join(format!("full {number}")), vec![1; size]).is_err() {
            size /= 2;
        }
    }
    let path = world.path("other/a.txt");
    for how in [How::Deletes, How::Replaces] {
        let settled = after(&world, &[loss(path.clone(), how)], || {});
        assert_eq!((settled.saved.len(), settled.not_saved), (0, Vec::new()));
        assert_eq!(fs::read_dir(world.path("own/saved")).unwrap().count(), 0);
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
    }
}
