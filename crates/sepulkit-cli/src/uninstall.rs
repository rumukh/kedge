//! `sepulkit uninstall`: everything goes that Sepulkit has put onto this computer, and what the user has
//! made with it only if they want that.
//!
//! The uninstaller for Windows runs a copy of this from another folder, because a program can't
//! delete itself there. Then it removes what belongs to Windows, such as the Start menu.

use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    process, thread,
    time::{Duration, Instant},
};

use sepulkit_link::place::{DATA, Own, PROGRAMS, Place, VERSIONS};
use sepulkit_saved::Store;
use sepulkit_supervisor::{
    launch,
    platform::{self, Program},
    version::{LAUNCHERS, Versions, program},
};
use tokio::{task::spawn_blocking, time::sleep};

use crate::{
    args::Uninstall,
    link::{Link, Result},
    once::{confirm, line, stop_host_here},
    screen::note,
    service,
    work::{self, only_for_users},
};

/// How long a window may take to save everything and close.
const LONGEST_CLOSE: Duration = Duration::from_secs(10);

/// How long the rest may take to end.
const LONGEST_END: Duration = Duration::from_secs(20);

/// Whoever is left may start others, so nothing may run for this long.
const QUIET: Duration = Duration::from_millis(500);

/// How long something may keep us from deleting a file. On a busy computer, Windows needs this long
/// to clean up after a program.
const LONGEST_DELETE: Duration = Duration::from_secs(30);

pub async fn run(wish: Uninstall) -> Result<()> {
    only_for_users()?;
    let place = Place::from_env().map_err(|error| error.to_string())?;
    let folder = place.folder.display().to_string();
    let with_data = wish.with_data;
    if !wish.yes {
        let question = match with_data {
            true => format!(
                "This ends Sepulkit with all of its agents, and deletes everything of it in {folder}, \
                 with all sessions, what's in the folders of chats, and all settings. Nobody can bring \
                 them back. Go on? [y/N]"
            ),
            false => format!(
                "This ends Sepulkit with all of its agents, and removes it from this computer. Your \
                 sessions and settings stay in {folder}. Go on? [y/N]"
            ),
        };
        if !confirm(&question).await? {
            return Err("Nothing has changed.".into());
        }
    }
    if with_data && let Err(problem) = sign_out(&place).await {
        note(&format!(
            "! Sepulkit's own sign-in stays on this computer. {problem}"
        ));
    }
    service::remove_from(&place).await?;
    let locks = end_all(&place).await?;
    #[cfg(unix)]
    remove_link(&place);
    #[cfg(windows)]
    if let Err(error) = sepulkit_supervisor::autostart::remove(&place) {
        note(&format!(
            "! Windows still wants to start Sepulkit when you sign in: {error}. You can switch that off \
             in the settings of Windows."
        ));
    }
    let removed = spawn_blocking(move || remove(&place, with_data, locks)).await;
    let removed = removed.map_err(|error| error.to_string())?;

    let list = |paths: &[String]| -> String {
        let lines = paths.iter().map(|path| format!("\n  {path}"));
        lines.collect()
    };
    let mut problems = Vec::new();
    if !removed.in_use.is_empty() {
        let paths = list(&removed.in_use);
        problems.push(format!("These can't be deleted:{paths}"));
    }
    if !removed.unclear.is_empty() {
        problems.push(format!(
            "There's more than Sepulkit in {folder}, so these may have something of yours in them. \
             Look at them, and delete them yourself:{}",
            list(&removed.unclear)
        ));
    }
    if !problems.is_empty() {
        return Err(format!(
            "Sepulkit has ended, but some of it is still there. {}",
            problems.join("\n")
        ));
    }
    line(&match (removed.is_all, with_data) {
        (true, _) => "Sepulkit is gone.".to_owned(),
        (false, true) => format!("Sepulkit is gone, apart from what isn't its own in {folder}."),
        (false, false) => {
            format!("Sepulkit is gone. Your sessions and settings are still in {folder}.")
        }
    });
    if !removed.elsewhere.is_empty() {
        note(&format!(
            "These folders have files that agents have thrown away. If you don't need them any more, delete \
             them:{}",
            list(&removed.elsewhere)
        ));
    }
    if !removed.own.is_empty() {
        note(&format!(
            "These programs can't delete themselves, so do that when they've ended:{}",
            list(&removed.own)
        ));
    }
    Ok(())
}

/// Only what Sepulkit has from the user itself. Other programs keep theirs.
async fn sign_out(place: &Place) -> Result<()> {
    if !place.folder.join("copilot/home").exists() {
        return Ok(());
    }
    let mut link = Link::connect(None).await?;
    work::sign_out(&mut link).await.map(drop)
}

/// What's left of Sepulkit, in the words for the user.
#[derive(Debug, Default)]
struct Removed {
    /// The folder is gone.
    is_all: bool,
    /// This program, and the one that has started it. On Windows, they have to end first.
    own: Vec<String>,
    /// With the reason.
    in_use: Vec<String>,
    /// They may belong to somebody else.
    unclear: Vec<String>,
    /// What agents have thrown away on other drives.
    elsewhere: Vec<String>,
}

/// Deletes everything. Whoever starts Sepulkit in the meantime has to wait for the `locks`, and finds
/// nothing then. From that moment on, nothing more is deleted. Blocks.
fn remove(place: &Place, with_data: bool, locks: [fs::File; 2]) -> Removed {
    let folder = &place.folder;
    let versions = Versions::of(folder);
    let links = place.links();
    let mut removed = Removed::default();
    let name = |path: &Path| path.display().to_string();

    // Sepulkit has a folder for itself. But a user can choose another one, and then nobody knows whose
    // `import` that is, for example.
    let is_chosen = !place.is_usual();
    let is_shared = is_chosen && has_others(folder);
    // Some of what agents have thrown away is on other drives.
    let store = Store::new(place.saved());
    if with_data && !is_shared {
        store.list().iter().for_each(|entry| store.delete(entry));
    }
    let elsewhere = store.elsewhere().into_iter();
    removed.elsewhere = elsewhere.map(|path| name(&path)).collect();
    let mut paths = Vec::new();
    for thing in DATA.iter().filter(|_| with_data).chain(&PROGRAMS) {
        match thing {
            // Everybody has folders with these names, see below.
            Own::Folder("bin" | VERSIONS) => {}
            // It's in another one that goes, too.
            Own::Folder("copilot/runtime") if with_data => {}
            Own::Folder(own) if is_shared => {
                let path = folder.join(own);
                removed.unclear.extend(path.exists().then(|| name(&path)));
            }
            thing => paths.extend(all_of(thing, folder)),
        }
    }
    // If somebody kills this on the way, `sepulkit` can still do the rest.
    if is_chosen {
        paths.extend(versions.own_files());
        paths.extend(launch::own_files(folder, &versions));
    } else {
        paths.extend([VERSIONS, LAUNCHERS].map(|name| folder.join(name)));
    }
    let last = place.locks();
    paths.retain(|path| !last.contains(path));

    let programs = platform::programs_in(folder).unwrap_or_default();
    let (own, _) = split(programs);
    let is_own = |path: &Path| {
        let is_it = |own: &Program| name(&own.path).eq_ignore_ascii_case(&name(path));
        cfg!(windows) && own.iter().any(is_it)
    };
    let start = Instant::now();
    let mut delete_all = |paths: &[PathBuf]| {
        loop {
            let mut failed = Vec::new();
            paths.iter().for_each(|path| delete(path, &mut failed));
            let (own, others): (Vec<_>, Vec<_>) =
                failed.into_iter().partition(|(path, _)| is_own(path));
            if others.is_empty() || start.elapsed() > LONGEST_DELETE {
                removed.own.extend(own.iter().map(|(path, _)| name(path)));
                let others = others.iter();
                let others = others.map(|(path, error)| format!("{}: {error}", name(path)));
                removed.in_use.extend(others);
                break;
            }
            thread::sleep(Duration::from_millis(200));
        }
    };
    delete_all(&paths);
    // Only if nothing is in there any more.
    let bin = folder.join(LAUNCHERS);
    let copilot = folder.join("copilot");
    for path in [bin.join("new"), bin, folder.join(VERSIONS), copilot] {
        let _ = fs::remove_dir(path);
    }
    for lock in last {
        delete_all(&[lock]);
    }
    drop(locks);

    removed.is_all = fs::remove_dir(folder).is_ok();
    if removed.is_all {
        // The next installation couldn't make a folder there.
        links.iter().for_each(|link| drop(remove_file(link)));
    }
    removed
}

/// This thing in Sepulkit's folder, with everything that Sepulkit has written next to it.
fn all_of(thing: &Own, folder: &Path) -> Vec<PathBuf> {
    if let Own::Folder(name) = thing {
        return vec![folder.join(name)];
    }
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let is_it = |entry: &fs::DirEntry| {
        let is_file = entry.file_type().is_ok_and(|kind| !kind.is_dir());
        is_file && entry.file_name().to_str().is_some_and(|it| thing.is(it))
    };
    entries.filter(is_it).map(|entry| entry.path()).collect()
}

/// Whether something in there isn't from Sepulkit.
fn has_others(folder: &Path) -> bool {
    let mut entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries.any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // Explorer and Finder leave these behind wherever somebody looks.
        let is_nothing = name.starts_with('.') || ["desktop.ini", "Thumbs.db"].contains(&&*name);
        let is_own = PROGRAMS.iter().chain(&DATA).any(|own| own.is(&name));
        !is_nothing && !is_own
    })
}

/// With everything in it. A link goes, but nothing that's behind it. What can't be deleted is in
/// `failed` afterwards.
fn delete(path: &Path, failed: &mut Vec<(PathBuf, io::Error)>) {
    let deleted = match fs::symlink_metadata(path) {
        Ok(it) if !it.is_dir() => remove_file(path),
        Ok(_) if fs::remove_dir_all(path).is_ok() => return,
        Ok(_) => {
            // Something in there is in use. All the rest can go.
            let before = failed.len();
            let entries = fs::read_dir(path).into_iter().flatten().flatten();
            entries.for_each(|entry| delete(&entry.path(), failed));
            if failed.len() > before {
                return;
            }
            fs::remove_dir(path)
        }
        Err(error) => Err(error),
    };
    if let Err(error) = deleted
        && error.kind() != io::ErrorKind::NotFound
    {
        failed.push((path.to_owned(), error));
    }
}

/// Or a link. On Windows, one that leads to a folder is a folder itself.
fn remove_file(path: &Path) -> io::Result<()> {
    fs::remove_file(path).or_else(|error| match cfg!(windows) {
        true => fs::remove_dir(path).map_err(|_| error),
        false => Err(error),
    })
}

/// Ends every program in Sepulkit's folder except for this one and those that wait for it. As long as
/// the result lives, nobody can start a host.
async fn end_all(place: &Place) -> Result<[fs::File; 2]> {
    let others = || {
        let folder = place.folder.clone();
        async move {
            let found = spawn_blocking(move || platform::programs_in(&folder)).await;
            let found = found.map_err(|error| error.to_string())?;
            let found = found.map_err(|error| format!("Can't see what's running: {error}."))?;
            Ok::<_, String>(split(found).1)
        }
    };
    let is =
        |program: &Program, name: &str| program.path.file_stem().is_some_and(|stem| stem == name);
    // The window saves what the user has written.
    let start = Instant::now();
    let windows = others().await?.into_iter();
    let windows: Vec<_> = windows.filter(|it| is(it, program::DESKTOP)).collect();
    windows
        .iter()
        .for_each(|it| platform::ask_to_end(&it.process));
    while start.elapsed() < LONGEST_CLOSE
        && windows.iter().any(|it| platform::has_window(&it.process))
    {
        sleep(Duration::from_millis(50)).await;
    }
    // These would start the next host.
    for program in others().await? {
        if is(&program, program::DESKTOP) || is(&program, program::CLI) {
            platform::kill(&program.process);
        }
    }
    if let Err(problem) = stop_host_here().await {
        note(&format!("! {problem}"));
    }
    let (start, mut last, mut locks) = (Instant::now(), Instant::now(), None);
    loop {
        if locks.is_none() {
            let folder = place.folder.display();
            let occupied = place.occupy();
            locks = occupied.map_err(|error| format!("Can't write to {folder}: {error}."))?;
        }
        let left = others().await?;
        if locks.is_none() || !left.is_empty() {
            last = Instant::now();
        }
        match locks {
            Some(locks) if last.elapsed() > QUIET => return Ok(locks),
            _ => {}
        }
        if start.elapsed() > LONGEST_END {
            let who = match left.first() {
                Some(program) => program.path.display().to_string(),
                // Only an administrator sees what another one has started, for example.
                None => "Something of Sepulkit".into(),
            };
            return Err(format!("{who} doesn't end, so nothing is deleted."));
        }
        left.iter().for_each(|it| platform::kill(&it.process));
        sleep(Duration::from_millis(50)).await;
    }
}

/// First, this program and those that wait for it, such as the launcher in `bin`. Then all others.
fn split(mut programs: Vec<Program>) -> (Vec<Program>, Vec<Program>) {
    let mut own = Vec::new();
    let mut numbers = HashSet::from([process::id()]);
    while let Some(place) = programs
        .iter()
        .position(|it| numbers.contains(&it.process.number))
    {
        let program = programs.swap_remove(place);
        numbers.insert(program.parent);
        own.push(program);
    }
    (own, programs)
}

/// The one that `sepulkit install` has made.
#[cfg(unix)]
fn remove_link(place: &Place) {
    let Some(home) = std::env::home_dir() else {
        return;
    };
    let link = home.join(".local/bin").join(program::CLI);
    if fs::read_link(&link).is_ok_and(|to| to.starts_with(&place.folder)) {
        let _ = fs::remove_file(link);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Somebody has chosen a folder that they use for something else as well.
    #[test]
    fn nothing_of_others_is_deleted() {
        let base = tempfile::tempdir().unwrap();
        let place = Place::new(&base.path().join("shared")).unwrap();
        let path = |name: &str| place.folder.join(name);
        let write = |names: &[&str]| {
            for name in names {
                fs::create_dir_all(path(name).parent().unwrap()).unwrap();
                fs::write(path(name), "").unwrap();
            }
        };
        let sepulkit = program::file_name(program::CLI);
        let [launcher, unfinished] =
            ["bin", "versions/0.2.0.new"].map(|it| format!("{it}/{sepulkit}"));
        let ours = [
            &*launcher,
            "bin/new/other",
            "host.new",
            "index.db",
            "index.db-wal",
            "settings.json",
            "versions/0.1.0/version.json",
            "versions/0.1.0/tools/rg",
            &*unfinished,
            "versions/state",
        ];
        let folders = [
            "logs/host.log",
            "sessions/a.db",
            "copilot/runtime/1/index.js",
        ];
        let theirs = [
            "bin/their-own",
            "index.html",
            "notes.txt",
            "settings.xml",
            "versions/my book.old/first.txt",
        ];
        for with_data in [false, true] {
            write(&ours);
            write(&folders);
            write(&theirs);
            let removed = remove(&place, with_data, place.occupy().unwrap().unwrap());
            assert!(theirs.iter().all(|name| path(name).exists()));
            // Nobody knows whose these are.
            assert!(folders.iter().all(|name| path(name).exists()));
            assert_eq!(removed.unclear.len(), if with_data { 3 } else { 2 });
            assert!(!removed.is_all && removed.in_use.is_empty());
            let left = ours.iter().filter(|name| path(name).exists());
            let left: Vec<_> = left.copied().collect();
            match with_data {
                true => assert_eq!(left, ["bin/new/other"]),
                false => assert_eq!(
                    left,
                    [
                        "bin/new/other",
                        "host.new",
                        "index.db",
                        "index.db-wal",
                        "settings.json"
                    ]
                ),
            }
        }

        // Without the rest, it's clear.
        for name in ["index.html", "notes.txt", "settings.xml"] {
            fs::remove_file(path(name)).unwrap();
        }
        let removed = remove(&place, true, place.occupy().unwrap().unwrap());
        assert!(removed.unclear.is_empty());
        assert!(folders.iter().all(|name| !path(name).exists()));
        assert!(path("bin/their-own").exists() && path("versions/my book.old").exists());
    }

    /// Somebody else may start Sepulkit at any moment. That has to wait, and what it writes then stays.
    #[test]
    fn whoever_comes_next_loses_nothing() {
        let base = tempfile::tempdir().unwrap();
        for round in 0..20 {
            let with_data = round % 2 == 0;
            let place = Place::new(&base.path().join("sepulkit")).unwrap();
            let state = place.folder.join("versions/state");
            for name in 0..50 {
                let version = place.folder.join(format!("versions/{name}"));
                fs::create_dir_all(&version).unwrap();
                fs::write(version.join("version.json"), "").unwrap();
            }
            fs::write(place.folder.join("settings.json"), "").unwrap();
            let locks = place.occupy().unwrap().unwrap();
            thread::scope(|scope| {
                let next = scope.spawn(|| {
                    loop {
                        match place.become_service() {
                            Ok(Some(lock)) => {
                                fs::create_dir_all(state.parent().unwrap()).unwrap();
                                fs::write(&state, "").unwrap();
                                return Some(lock);
                            }
                            Ok(None) => {}
                            // The folder is gone. If that's just happening, macOS calls it an
                            // invalid argument.
                            Err(_) => return None,
                        }
                    }
                });
                remove(&place, with_data, locks);
                let is_there = next.join().unwrap().is_some();
                assert_eq!(is_there, state.exists(), "round {round}");
                assert!(is_there || !place.folder.exists(), "round {round}");
            });
        }
    }

    #[test]
    fn a_folder_with_nothing_else_is_gone_completely() {
        let base = tempfile::tempdir().unwrap();
        let place = Place::new(&base.path().join("sepulkit")).unwrap();
        for folder in ["sessions", "unfinished/a", "bin/new", "copilot/runtime"] {
            fs::create_dir_all(place.folder.join(folder)).unwrap();
        }
        fs::write(place.folder.join(".DS_Store"), "").unwrap();
        let removed = remove(&place, true, place.occupy().unwrap().unwrap());
        assert!(removed.unclear.is_empty() && !removed.is_all);
        fs::remove_file(place.folder.join(".DS_Store")).unwrap();
        let removed = remove(&place, true, place.occupy().unwrap().unwrap());
        assert!(removed.is_all && !place.folder.exists());
    }
}
