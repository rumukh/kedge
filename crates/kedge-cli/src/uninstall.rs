//! `kedge uninstall`: everything goes that Kedge has put onto this computer, and what the user has
//! made with it only if they want that.
//!
//! The installer for Windows calls this as well, and removes the rest: a program can't delete itself
//! there.

use std::{
    collections::HashSet,
    fs, io,
    path::Path,
    process,
    time::{Duration, Instant},
};

use kedge_link::place::{DATA, PROGRAMS, Place};
use kedge_supervisor::{
    platform::{self, Program},
    version::program,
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

pub async fn run(wish: Uninstall) -> Result<()> {
    only_for_users()?;
    let place = Place::from_env().map_err(|error| error.to_string())?;
    let folder = place.folder.display();
    if !wish.yes {
        let question = match wish.with_data {
            true => format!(
                "This ends Kedge with all of its agents, and deletes everything of it in {folder}, \
                 with all sessions and settings. Nobody can bring them back. Go on? [y/N]"
            ),
            false => format!(
                "This ends Kedge with all of its agents, and removes it from this computer. Your \
                 sessions and settings stay in {folder}. Go on? [y/N]"
            ),
        };
        if !confirm(&question).await? {
            return Err("Nothing has changed.".into());
        }
    }
    if wish.with_data
        && let Err(problem) = sign_out(&place).await
    {
        note(&format!(
            "! Kedge's own sign-in stays on this computer. {problem}"
        ));
    }
    service::remove_from(&place).await?;
    end_all(&place).await?;

    let names = PROGRAMS
        .iter()
        .chain(DATA.iter().filter(|_| wish.with_data));
    let mut left = Vec::new();
    for name in names {
        for path in find(&place.folder, name) {
            if let Err(error) = delete(&path) {
                left.push(format!("  {}: {error}", path.display()));
            }
        }
    }
    #[cfg(unix)]
    remove_link(&place);
    // Only if nothing is in there any more.
    let is_gone = fs::remove_dir(&place.folder).is_ok();
    if !left.is_empty() {
        note(&format!("Delete the rest yourself:\n{}", left.join("\n")));
    }
    line(match (wish.with_data, is_gone) {
        (_, true) => "Kedge is gone.",
        (true, false) => "Kedge is gone, apart from what isn't its own in there.",
        (false, false) => "Kedge is gone. Your sessions and settings are still there.",
    });
    Ok(())
}

/// Only what Kedge has from the user itself. Other programs keep theirs.
async fn sign_out(place: &Place) -> Result<()> {
    if !place.folder.join("copilot/home").exists() {
        return Ok(());
    }
    let mut link = Link::connect(None).await?;
    work::sign_out(&mut link).await.map(drop)
}

/// Whatever belongs to this name: a file or a folder, and what's written next to it. So `index`
/// also stands for `index.db-wal`.
fn find(folder: &Path, name: &str) -> Vec<std::path::PathBuf> {
    if let Some((above, name)) = name.split_once('/') {
        return find(&folder.join(above), name);
    }
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let is_it = |path: &std::path::PathBuf| {
        let file = path.file_name().and_then(|name| name.to_str());
        file.is_some_and(|file| file.split('.').next() == Some(name))
    };
    entries.map(|entry| entry.path()).filter(is_it).collect()
}

fn delete(path: &Path) -> io::Result<()> {
    let is_folder = fs::symlink_metadata(path)?.is_dir();
    let start = Instant::now();
    loop {
        let deleted = match is_folder {
            true => fs::remove_dir_all(path),
            false => fs::remove_file(path),
        };
        match deleted {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            // Windows needs a moment to clean up after a program.
            Err(_) if cfg!(windows) && start.elapsed() < Duration::from_secs(2) => {
                std::thread::sleep(Duration::from_millis(100));
            }
            deleted => return deleted,
        }
    }
}

/// Ends every program in Kedge's folder except for this one and those that wait for it.
async fn end_all(place: &Place) -> Result<()> {
    let others = || {
        let folder = place.folder.clone();
        async move {
            let found = spawn_blocking(move || others_in(&folder)).await;
            let found = found.map_err(|error| error.to_string())?;
            found.map_err(|error| format!("Can't see what's running: {error}."))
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
    let (start, mut last) = (Instant::now(), Instant::now());
    while last.elapsed() < QUIET {
        let left = others().await?;
        if let Some(program) = left.first() {
            if start.elapsed() > LONGEST_END {
                let path = program.path.display();
                return Err(format!("{path} doesn't end, so nothing is deleted."));
            }
            last = Instant::now();
        }
        left.iter().for_each(|it| platform::kill(&it.process));
        sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

fn others_in(folder: &Path) -> io::Result<Vec<Program>> {
    let mut programs = platform::programs_in(folder)?;
    // The launcher in `bin` waits until this one has ended.
    let mut own = HashSet::from([process::id()]);
    while let Some(place) = programs
        .iter()
        .position(|it| own.contains(&it.process.number))
    {
        own.insert(programs.swap_remove(place).parent);
    }
    Ok(programs)
}

/// The one that `kedge install` has made.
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

    #[test]
    fn a_name_stands_for_everything_that_starts_with_it() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        for name in [
            "index.db",
            "index.db-wal",
            "index-of-somebody",
            "copilot.txt",
        ] {
            fs::write(folder.join(name), "").unwrap();
        }
        for name in ["copilot/runtime", "copilot/home"] {
            fs::create_dir_all(folder.join(name)).unwrap();
        }
        let find = |name: &str| {
            let found = find(folder, name).into_iter();
            let names = found.map(|path| path.strip_prefix(folder).unwrap().to_owned());
            let mut names: Vec<_> = names.collect();
            names.sort();
            names
        };
        assert_eq!(
            find("index"),
            ["index.db", "index.db-wal"].map(Into::<std::path::PathBuf>::into)
        );
        assert_eq!(find("copilot/runtime"), [Path::new("copilot/runtime")]);
        assert_eq!(find("versions"), [] as [std::path::PathBuf; 0]);
    }
}
