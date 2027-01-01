//! Lets the real git throw things away in random repositories, and looks whether something is lost.

use std::{
    fs,
    path::{Path, PathBuf},
};

use sepulkit_saved::{Back, How, Loss, Names, Settled, pattern::Pattern};

use crate::world::{Files, World, about, kept, loss};

/// The same numbers for the same seed.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }

    fn one<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[self.roll(all.len())]
    }
}

const TRACKED: [&str; 9] = [
    "shop/a.txt",
    "shop/b c.txt",
    "shop/src/main.rs",
    "shop/src/deep/er/x.rs",
    "shop/src/deep/y.rs",
    "shop/src/grüße 日本.txt",
    "shop/docs/-n.md",
    "shop/docs/empty.md",
    "shop/config.json",
];
const OTHERS: [&str; 7] = [
    "shop/.env",
    "shop/new.txt",
    "shop/src/new.rs",
    "shop/notes/today.md",
    "shop/logs/1.log",
    "shop/logs/deep/2.log",
    "shop/extra.txt",
];

const CHECKOUTS: [&str; 4] = ["shop", "fix", "shop/part", "shop/src/deep/part"];

/// Windows and macOS don't care about upper and lower case, but git does.
const IGNORES_CASE: bool = cfg!(any(windows, target_os = "macos"));

fn in_one_case(path: &Path) -> PathBuf {
    match IGNORES_CASE {
        true => path.to_str().unwrap().to_lowercase().into(),
        false => path.into(),
    }
}

fn all_in_one_case(files: Files) -> Files {
    let files = files.into_iter();
    files.map(|(path, it)| (in_one_case(&path), it)).collect()
}

/// Brings a repository into a random state. Returns what has happened, for whoever has to find out why
/// something went wrong.
fn mix(world: &World, dice: &mut Dice) -> Vec<String> {
    let mut story = Vec::new();
    let mut number = 0;
    let mut text = |what: &str| {
        number += 1;
        format!("{what} {number}\n")
    };
    fs::create_dir(world.path("shop")).unwrap();
    world.git("shop", &["init", "-q"]);
    let version = *dice.one(&["2", "3", "4"]);
    world.git("shop", &["config", "index.version", version]);
    world.write("shop/.gitignore", ".env\nlogs/\n");
    for name in TRACKED {
        let is_empty = name.contains("empty");
        world.write(name, &if is_empty { String::new() } else { text(name) });
    }
    world.git("shop", &["add", "-A"]);
    world.git("shop", &["commit", "-qm", "one"]);
    // Another branch has files that aren't here.
    world.git("shop", &["switch", "-qc", "other"]);
    for name in ["extra.txt", "notes/today.md", "a.txt", ".env"] {
        world.write(&format!("shop/{name}"), &text("other"));
    }
    world.git("shop", &["rm", "-q", "docs/empty.md"]);
    world.git("shop", &["add", "-Af", "."]);
    world.git("shop", &["commit", "-qm", "two"]);
    world.git("shop", &["switch", "-q", "main"]);
    world.git("shop", &["worktree", "add", "-q", "../fix", "other"]);
    if let Some(part) = CHECKOUTS[2..].get(dice.roll(4)) {
        // A repository in the repository, with something that was never pushed.
        fs::create_dir(world.path(part)).unwrap();
        world.git(part, &["init", "-q"]);
        world.write(&format!("{part}/p.txt"), &text("part"));
        world.git(part, &["add", "-A"]);
        world.git(part, &["commit", "-qm", "p"]);
        story.push(part.to_string());
        if dice.roll(2) == 0 {
            // Git only knows its last commit then, and nothing of what's in there.
            let name = part.split_once('/').unwrap().1;
            world.git("shop", &["add", name]);
            world.git("shop", &["commit", "-qm", "part"]);
            story.push("commit it".into());
        }
        if dice.roll(2) == 0 {
            world.write(&format!("{part}/q.txt"), &text("part"));
            story.push("write in there".into());
        }
    }
    if IGNORES_CASE && let Some(name) = ["src", "docs", "config.json"].get(dice.roll(9)) {
        let path = world.path(&format!("shop/{name}"));
        fs::rename(&path, path.with_file_name(name.to_uppercase())).unwrap();
        story.push(format!("{name} in upper case"));
    }
    for _ in 0..dice.roll(14) {
        let name = *match dice.roll(2) {
            0 => dice.one(&TRACKED),
            _ => dice.one(&OTHERS),
        };
        let place = *dice.one(&["shop", "shop", "shop", "fix"]);
        let name = name.replacen("shop", place, 1);
        let file = name.split_once('/').unwrap().1;
        let git = |arguments: &[&str]| {
            let arguments = [arguments, &["--", file]].concat();
            world.try_git(place, &arguments);
        };
        let done = match dice.roll(12) {
            0..=3 => {
                world.write(&name, &text("changed"));
                "write"
            }
            4 => {
                world.write(&name, &text("staged"));
                git(&["add", "-f"]);
                "write and stage"
            }
            5 => {
                world.write(&name, &text("staged"));
                git(&["add", "-f"]);
                world.write(&name, &text("and changed"));
                "write, stage and write"
            }
            6 => {
                git(&["rm", "-q", "--cached"]);
                "forget"
            }
            7 => {
                world.write(&name, &text("announced"));
                git(&["add", "-Nf"]);
                "announce"
            }
            8 => {
                let _ = fs::remove_file(world.path(&name));
                "delete"
            }
            9 => {
                world.write(&name, &text("committed"));
                git(&["add", "-f"]);
                world.try_git(place, &["commit", "-qm", "more"]);
                "write and commit"
            }
            // On Windows, git doesn't notice that either.
            10 if cfg!(unix) => {
                let path = world.path(&name);
                if let Ok(time) = fs::metadata(&path).and_then(|it| it.modified()) {
                    let content = fs::read_to_string(&path).unwrap().to_uppercase();
                    fs::write(&path, content).unwrap();
                    let file = fs::OpenOptions::new().write(true).open(&path);
                    file.unwrap().set_modified(time).unwrap();
                }
                "write, with the old time"
            }
            _ => {
                // The same content with another time.
                if let Ok(content) = fs::read(world.path(&name)) {
                    fs::write(world.path(&name), content).unwrap();
                }
                "write the same"
            }
        };
        story.push(format!("{name}: {done}"));
    }
    if dice.roll(4) == 0 {
        world.try_git("shop", &["merge", "-q", "other"]);
        story.push("merge".into());
    }
    if dice.roll(12) == 0 {
        fs::remove_file(world.path("shop/.git/index")).unwrap();
        story.push("without a list".into());
    }
    story
}

/// Throws something away. Returns what it was.
fn throw_away(world: &World, dice: &mut Dice) -> (String, Settled) {
    const COMMANDS: [&str; 24] = [
        "reset -q --hard",
        "reset -q --hard other",
        "reset -q --hard HEAD~1",
        "checkout -q -- .",
        "checkout -q -f",
        "checkout -qf --detach other",
        "checkout -q other -- .",
        "restore .",
        "restore -s other -SW .",
        "switch -qf --detach other",
        "rm -rqf src",
        "clean -qf",
        "clean -qfd",
        "clean -qfdx",
        "clean -qffdx",
        "clean -qfdX src",
        "worktree remove --force ../fix",
        "-C ../fix reset -q --hard",
        "-C ../fix clean -qfdx",
        "checkout -q --detach other",
        "checkout -qb more other",
        "switch -q --detach HEAD~1",
        "merge -q other",
        "-C ../fix merge -q main",
    ];
    if let Some(command) = COMMANDS.get(dice.roll(COMMANDS.len() + 8)) {
        let place = if command.contains("../fix") {
            "fix"
        } else {
            "shop"
        };
        let how = match command {
            it if it.starts_with("worktree") => How::Deletes,
            it if it.contains("clean") => How::Cleans,
            it if it.contains("merge") || it.contains("-q --detach") || it.contains("-qb") => {
                How::Switches
            }
            _ => How::Resets,
        };
        let pending = world.keep(&[loss(world.path(place), how)]);
        let arguments: Vec<&str> = command.split(' ').collect();
        let works = world.try_git("shop", &arguments);
        let settled = world.store().settle(pending);
        return (format!("git {command} (works: {works})"), settled);
    }
    let folders = ["src", "notes", "logs", "part", "docs"].map(|name| format!("shop/{name}"));
    let name = match dice.roll(4) {
        0 => dice.one(&TRACKED),
        1 => dice.one(&OTHERS),
        2 => dice.one(&["fix", "shop"]),
        _ => dice.one(&folders).as_str(),
    };
    // Something that was moved can be gone soon.
    let (does, how) = *dice.one(&[("delete", How::Deletes), ("move", How::Replaces)]);
    let path = world.path(name);
    let mut gone = vec![path.clone()];
    let mut lost = loss(path.clone(), how);
    let has_pattern = path.is_dir() && dice.roll(2) == 0;
    if has_pattern {
        let inside = fs::read_dir(&path).unwrap().map(|it| it.unwrap().path());
        gone = inside.filter(|it| !it.ends_with(".git")).collect();
        let names = Names {
            pattern: Pattern::new("*"),
            is_deep: false,
            last: None,
        };
        lost = Loss {
            names: Some(names),
            ..lost
        };
    }
    let pending = world.keep(&[lost]);
    for (path, number) in gone.iter().zip(0..) {
        let _ = match how {
            How::Replaces => fs::rename(path, world.path(&format!("moved {number}"))),
            _ => fs::remove_dir_all(path).or_else(|_| fs::remove_file(path)),
        };
    }
    let all = if has_pattern { "/*" } else { "" };
    let what = format!("{does} {name}{all}");
    (what, world.store().settle(pending))
}

fn number(name: &str, usual: u64) -> u64 {
    let given = std::env::var(name).ok();
    given.map_or(usual, |number| number.parse().unwrap())
}

/// `SEPULKIT_ROUNDS` and `SEPULKIT_SEED` try others.
#[test]
fn nothing_gets_lost() {
    let first = number("SEPULKIT_SEED", 1);
    let rounds = number("SEPULKIT_ROUNDS", 12);
    let (mut most, mut all) = (0, 0);
    for seed in first..first + rounds {
        let world = World::new();
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let story = mix(&world, &mut dice);
        let files = || all_in_one_case(world.files(&["shop", "fix"]));
        let before = files();
        let had = world.contents(&CHECKOUTS);
        let (what, settled) = throw_away(&world, &mut dice);
        let after = files();
        let has = world.contents(&CHECKOUTS);
        let kept = all_in_one_case(kept(&world.store()));
        let story = format!("seed {seed}: {what}\nbefore that: {}", story.join("\n  "));
        for (path, content) in &before {
            // Git only takes another repository away if somebody insists.
            let others = settled.not_saved.iter();
            let mut others = others.filter(|it| it.path.ends_with(".git"));
            let is_said = others.any(|it| path.starts_with(in_one_case(it.path.parent().unwrap())));
            // Nobody looks into an ignored folder only because another branch could have the same file.
            let is_ignored = path.starts_with(in_one_case(&world.path("shop/logs")))
                || path.starts_with(in_one_case(&world.path("fix/logs")));
            let is_skipped = is_ignored && what.starts_with("git") && !what.contains("clean");
            let is_somewhere = after.get(path) == Some(content)
                || kept.get(path) == Some(content)
                || has.contains(content)
                || is_said
                || is_skipped;
            assert!(is_somewhere, "{} is lost\n{story}", path.display());
        }
        // What's only staged can be gone with the next command. A merge does that, too. What git was told to
        // forget is in the last commit, but it isn't worth a look at that. And without its list, git doesn't
        // even know its own files.
        let is_unclear = |it: &str| {
            ["stage", "merge", "forget", "without"]
                .iter()
                .any(|word| it.contains(word))
        };
        let is_staged = is_unclear(&story);
        for (path, content) in &kept {
            let is_there = after.get(path) == Some(content);
            let is_known = had.contains(content) && has.contains(content) && !is_staged;
            let is_unneeded = before.contains_key(path) && (is_there || is_known);
            assert!(!is_unneeded, "{} isn't lost\n{story}", path.display());
        }
        let count = settled.saved.len();
        let entries = world.store().list();
        let listed: usize = entries.iter().map(|it| it.files().count()).sum();
        assert_eq!(count, listed, "{story}");
        (most, all) = (most.max(count), all + count);

        // And all of it comes back.
        for mut entry in entries {
            for (kept, back) in world.store().restore(&mut entry, |_| true, about(2)) {
                let is_back = matches!(back, Back::Restored | Back::Exchanged);
                assert!(is_back, "{}: {back:?}\n{story}", kept.path.display());
            }
        }
        let now = files();
        for (path, content) in kept.iter().filter(|(path, _)| before.contains_key(*path)) {
            assert_eq!(now.get(path), Some(content), "{}\n{story}", path.display());
        }
    }
    assert!(all > 0, "none of them had anything to lose");
    println!("{rounds} repositories, {all} files kept, at most {most} at once");
}
