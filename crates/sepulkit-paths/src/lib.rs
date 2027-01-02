//! Where things really are.
//!
//! Windows contacts another computer as soon as anyone looks at a path that leads there, and signs in
//! with the account of the user. So [`other_computer`] has to come before anything else that's done
//! with a path from a model, from a project or from another device.

use std::{
    env, fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use ignore::{
    WalkBuilder,
    gitignore::{Gitignore, GitignoreBuilder},
};

pub mod git;
#[cfg(windows)]
pub mod held;

/// Makes a path from a model absolute. Relative ones start at `folder`, and `~` is the user's
/// home folder.
pub fn absolute(folder: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if let Ok(in_home) = path.strip_prefix("~")
        && let Some(home) = env::home_dir()
    {
        return home.join(in_home);
    }
    folder.join(path)
}

/// The real name of something that exists: absolute, without links and as it's written on disk.
pub fn real(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path).map(without_prefix)
}

/// Where a path leads if links are followed, even if the last parts of it don't exist yet.
pub fn target(path: &Path) -> io::Result<PathBuf> {
    find_target(path, &real)
}

fn find_target(path: &Path, real: &dyn Fn(&Path) -> io::Result<PathBuf>) -> io::Result<PathBuf> {
    if without_streams(path) != path {
        return Err(io::Error::other("a name can't have a colon in it"));
    }
    // The parts that don't exist, starting with the last one.
    let mut missing = Vec::new();
    let mut start = path;
    // How often to look again at something that has just been created.
    let mut looks = 3;
    let mut target = loop {
        let problem = match real(start) {
            Ok(real) => break real,
            Err(problem) => problem,
        };
        let mut parts = start.components();
        let last = parts.next_back();
        let parent = parts.as_path();
        // Nothing is above a drive, and there may be no such drive.
        let is_top = matches!(last, Some(Component::RootDir | Component::Prefix(_)) | None);
        // macOS refuses long names without having looked.
        let is_missing =
            [io::ErrorKind::NotFound, io::ErrorKind::InvalidFilename].contains(&problem.kind());
        if !is_missing || is_top || parent.as_os_str().is_empty() {
            return Err(problem);
        }
        if let Some(Component::Normal(_)) = last
            && let Ok(found) = fs::symlink_metadata(start)
        {
            // A link to something that doesn't exist leads nowhere. Everything else has only been
            // there for a moment: another call may be writing into the same new folder. But this
            // can't go on forever, because some drives never tell the real name of a file.
            if found.is_symlink() || looks == 0 {
                return Err(problem);
            }
            looks -= 1;
            continue;
        }
        missing.extend(last);
        start = parent;
    };
    for part in missing.into_iter().rev() {
        match part {
            Component::Normal(name) => {
                // Windows leaves these out at the end of a name, so nobody could open the file.
                let name_ = name.to_string_lossy();
                if cfg!(windows) && name_.ends_with(['.', ' ']) {
                    return Err(io::Error::other("a name can't end with a dot or a space"));
                }
                target.push(name);
            }
            Component::ParentDir => {
                target.pop();
            }
            _ => {}
        }
    }
    Ok(target)
}

/// Windows can keep something else inside of a file, as in `a.txt:note`, and `a.txt::$DATA` is `a.txt`
/// itself. Whoever compares names would take that for another file. So this leaves out what comes after
/// the colon.
pub fn without_streams(path: &Path) -> PathBuf {
    let is_colon = |byte: &u8| *byte == b':';
    let parts = path.components().map(|part| match part {
        Component::Normal(name) if cfg!(windows) => {
            let has_stream = name.as_encoded_bytes().iter().any(is_colon);
            let name = has_stream.then(|| name.to_string_lossy());
            let plain = name.as_deref().and_then(|name| name.split(':').next());
            plain.map_or_else(|| part.as_os_str().to_owned(), Into::into)
        }
        part => part.as_os_str().to_owned(),
    });
    parts.collect()
}

/// The real name of a session's scratch folder, whether it exists or not. If there's a link in its
/// place, this isn't where the link leads. Otherwise that would be the agent's to delete, too.
pub fn scratch(path: &Path) -> Option<PathBuf> {
    let parent = target(path.parent()?).ok()?;
    Some(parent.join(path.file_name()?))
}

/// The other computer that a path leads to, by itself or through a link. Those that `known` paths are
/// on don't count. A device and a circle of links count as one without a name.
///
/// Windows contacts another computer as soon as anyone looks at such a path, and signs in there. So
/// this finds out without following anything.
#[cfg(windows)]
pub fn other_computer(path: &Path, known: &[&Path]) -> Option<String> {
    let known = known.iter().filter_map(|path| computer(path));
    let known: Vec<_> = known.filter(|name| !name.is_empty()).collect();
    leads_to(path, &known, &|path| fs::read_link(path).ok(), 40)
}

/// Elsewhere, no path does that by itself.
#[cfg(unix)]
pub fn other_computer(_: &Path, _: &[&Path]) -> Option<String> {
    None
}

/// The same for an agent that works in this folder. Whatever is on the same computer as the project
/// is as normal as the project.
pub fn away_from(folder: &Path, path: &Path) -> Option<String> {
    let real = real(folder).unwrap_or_else(|_| folder.into());
    other_computer(path, &[folder, &real])
}

#[cfg(windows)]
fn leads_to(
    path: &Path,
    known: &[String],
    link: &dyn Fn(&Path) -> Option<PathBuf>,
    links: usize,
) -> Option<String> {
    // As Windows does it, `..` disappears before anything looks for links.
    let Ok(path) = std::path::absolute(path) else {
        return Some(String::new());
    };
    if let Some(name) = computer(&path).filter(|name| !known.contains(name)) {
        return Some(name);
    }
    let mut here = PathBuf::new();
    let mut parts = path.components();
    while let Some(part) = parts.next() {
        let next = here.join(part);
        // `link::$INDEX_ALLOCATION` is the link, too.
        if let Component::Normal(_) = part
            && let Some(target) = link(&without_streams(&next))
        {
            let target = here.join(target).join(parts.as_path());
            return match links {
                0 => Some(String::new()),
                _ => leads_to(&target, known, link, links - 1),
            };
        }
        here = next;
    }
    None
}

/// The computer that a path starts at, if it isn't this one. A device has an empty name.
#[cfg(windows)]
fn computer(path: &Path) -> Option<String> {
    use std::path::Prefix;

    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return None;
    };
    let lower = |name: &std::ffi::OsStr| name.to_string_lossy().to_lowercase();
    match prefix.kind() {
        Prefix::Disk(_) | Prefix::VerbatimDisk(_) => None,
        // The Linux on this computer only looks like another one.
        Prefix::UNC(name, _) | Prefix::VerbatimUNC(name, _) => {
            Some(lower(name)).filter(|name| !["wsl.localhost", "wsl$"].contains(&name.as_str()))
        }
        // A drive without a letter.
        Prefix::Verbatim(name) if lower(name).starts_with("volume{") => None,
        Prefix::Verbatim(_) | Prefix::DeviceNS(_) => Some(String::new()),
    }
}

/// Where Git keeps a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repository {
    /// What all of its worktrees share, such as `/shop/.git`. It can still have links and `..` in it.
    pub common: PathBuf,
    /// What only this worktree has. For the main one, that's the same.
    pub own: PathBuf,
    /// Whether this is another worktree than the main one.
    pub is_worktree: bool,
}

/// The repository whose checkout starts in a folder. In other worktrees and in submodules, `.git` is a
/// file that says where the rest is. It may come from anywhere, so if that's on another computer than
/// the folder, nobody looks there, and there's no repository.
pub fn repository(folder: &Path) -> Option<Repository> {
    let own = git_folder(folder)?;
    if own == folder.join(".git") {
        return Some(Repository {
            common: own.clone(),
            own,
            is_worktree: false,
        });
    }
    let is_away = |path: &Path| away_from(folder, path).is_some();
    if is_away(&own.join("commondir")) {
        return None;
    }
    let Some(common) = short_text(&own.join("commondir")) else {
        return Some(Repository {
            common: own.clone(),
            own,
            is_worktree: false,
        });
    };
    let common = own.join(common.trim());
    (!is_away(&common)).then_some(Repository {
        common,
        own,
        is_worktree: true,
    })
}

/// Where the `.git` of a checkout leads: to itself, or to the folder that it names.
fn git_folder(checkout: &Path) -> Option<PathBuf> {
    let git = checkout.join(".git");
    fs::symlink_metadata(&git).ok()?;
    let is_away = |path: &Path| away_from(checkout, path).is_some();
    if is_away(&git) {
        return None;
    }
    if git.is_dir() {
        return Some(git);
    }
    let own = checkout.join(short_text(&git)?.strip_prefix("gitdir:")?.trim());
    (!is_away(&own)).then_some(own)
}

/// The checkout that a folder is in: the closest one with a `.git`, whatever that is.
pub fn checkout(folder: &Path) -> Option<&Path> {
    let has_git = |it: &&Path| fs::symlink_metadata(it.join(".git")).is_ok();
    folder.ancestors().find(has_git)
}

/// Whether a folder is in the project of another one: in the same repository, with its worktrees and
/// submodules, or if there's none, below that folder. Both have to be real.
pub fn is_in_project(folder: &Path, other: &Path) -> bool {
    if away_from(folder, other).is_some() {
        return false;
    }
    match checkout(folder) {
        Some(it) => checkout(other).is_some_and(|own| it == own || belongs_to(it, own)),
        // Nobody knows where else such a project ends.
        None => folder.starts_with(other),
    }
}

/// Whether a checkout belongs to the repository of another one: it's the main one, a worktree, or a
/// submodule.
///
/// Its `.git` alone is no proof. An archive can bring one along that leads into somebody else's repository.
/// So that one has to say the same about this folder.
fn belongs_to(checkout: &Path, other: &Path) -> bool {
    let compare = || {
        let theirs = real(&repository(other)?.common).ok()?;
        let own = real(&git_folder(checkout)?).ok()?;
        if fs::symlink_metadata(checkout.join(".git")).ok()?.is_dir() {
            return Some(own == theirs);
        }
        if !own.starts_with(&theirs) {
            return None;
        }
        let place = match short_text(&own.join("gitdir")) {
            Some(git) => own.join(git.trim()).parent()?.to_owned(),
            // A submodule has this in its settings.
            None => {
                let settings = short_text(&own.join("config"))?;
                let mut lines = settings.lines().map(str::trim);
                let place = lines.find_map(|line| line.strip_prefix("worktree"))?;
                own.join(place.trim_start().strip_prefix('=')?.trim())
            }
        };
        let is_near = away_from(checkout, &place).is_none();
        Some(is_near && real(&place).ok()? == real(checkout).ok()?)
    };
    compare().unwrap_or(false)
}

/// The other checkouts of the repository that's in this one, as far as they're there and on this computer.
pub fn worktrees(main: &Path) -> Vec<PathBuf> {
    let near = |path: PathBuf| away_from(main, &path).is_none().then_some(path);
    let repository = repository(main).filter(|it| it.common == main.join(".git"));
    let all = repository.and_then(|it| fs::read_dir(near(it.common.join("worktrees"))?).ok());
    let place = |own: PathBuf| {
        let git = own.join(short_text(&near(own.join("gitdir"))?)?.trim());
        real(&near(git.parent()?.to_owned())?).ok()
    };
    let all = all.into_iter().flatten().flatten();
    all.filter_map(|it| place(it.path())).collect()
}

/// What's in a file with a path in it. Longer ones are something else.
fn short_text(path: &Path) -> Option<String> {
    const LONGEST: u64 = 64 << 10;
    // Opening a named pipe would wait for someone to write to it.
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    let file = fs::File::open(path).ok()?;
    let length = file.take(LONGEST).read_to_string(&mut text).ok()?;
    ((length as u64) < LONGEST).then_some(text)
}

/// Goes through everything in a folder that Git would show, and nothing that's in a `.git`. Whoever uses
/// it can change everything about it but the filter.
pub fn walk(folder: &Path) -> WalkBuilder {
    walk_where(folder, |_| true)
}

/// The same, but only through what this says.
fn walk_where(
    folder: &Path,
    is_wanted: impl Fn(&Path) -> bool + Send + Sync + 'static,
) -> WalkBuilder {
    let excluded = excluded(folder);
    let mut walk = WalkBuilder::new(folder);
    // Such as `.github`.
    walk.hidden(false)
        // It would go wherever the `.git` files on the way say, see `repository`.
        .git_exclude(false)
        .filter_entry(move |entry| {
            let is_folder = entry.file_type().is_some_and(|kind| kind.is_dir());
            let hides = |it: &Gitignore| it.matched(entry.path(), is_folder).is_ignore();
            is_wanted(entry.path())
                && entry.file_name() != ".git"
                && !excluded.as_ref().is_some_and(hides)
        });
    walk
}

/// Whether Git ignores a folder or one that it's in. What's there mostly comes from others, such as the
/// packages in `node_modules`. The folder has to be real.
pub fn is_ignored(folder: &Path) -> bool {
    let mut above = folder.ancestors();
    let Some(top) = above.find(|top| repository(top).is_some()) else {
        return false;
    };
    let wanted = folder.to_owned();
    let mut way = walk_where(top, move |path| wanted.starts_with(path));
    // That one is for searches, and Git doesn't know it.
    let mut found = way.ignore(false).build().flatten();
    !found.any(|entry| entry.path() == folder)
}

/// What the user has written into `.git/info/exclude`, if there's something in it.
fn excluded(folder: &Path) -> Option<Gitignore> {
    let find = |top: &Path| Some((top.to_owned(), repository(top)?));
    let (top, repository) = folder.ancestors().find_map(find)?;
    let list = repository.common.join("info").join("exclude");
    if away_from(&top, &list).is_some() {
        return None;
    }
    let mut excluded = GitignoreBuilder::new(top);
    // A line that nobody understands doesn't keep the others from counting.
    let _ = excluded.add(list);
    excluded.build().ok().filter(|it| !it.is_empty())
}

/// Whether a path is a folder or in it. Both have to be real, but parts that don't exist yet can be
/// written in upper or lower case, and most systems don't care.
pub fn is_in(path: &Path, folder: &Path) -> bool {
    let mut parts = path.components();
    path.starts_with(folder)
        || cfg!(any(windows, target_os = "macos"))
            && folder.components().all(|part| {
                let lower = |part: Component| part.as_os_str().to_string_lossy().to_lowercase();
                parts
                    .next()
                    .is_some_and(|other| lower(other) == lower(part))
            })
}

/// How to show a path: without the folder that everything is in anyway.
pub fn short<'a>(path: &'a Path, folder: &Path) -> std::path::Display<'a> {
    match path.strip_prefix(folder) {
        Ok(inside) if !inside.as_os_str().is_empty() => inside.display(),
        _ => path.display(),
    }
}

/// Windows returns real names in a form such as `\\?\C:\folder`, which many programs don't
/// understand. It's only needed for names that would otherwise mean something else.
#[cfg(windows)]
pub fn without_prefix(path: PathBuf) -> PathBuf {
    use std::path::Prefix;

    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return path;
    };
    let start = match prefix.kind() {
        Prefix::VerbatimDisk(letter) => format!("{}:", char::from(letter)).into(),
        Prefix::VerbatimUNC(server, share) => {
            let mut start = std::ffi::OsString::from(r"\\");
            start.push(server);
            start.push(r"\");
            start.push(share);
            start
        }
        _ => return path,
    };
    let mut plain = PathBuf::from(start);
    plain.push(parts.as_path());
    // This is what Windows would make of the plain name.
    match std::path::absolute(&plain) {
        Ok(same) if same == plain => plain,
        _ => path,
    }
}

/// The form of an absolute path that may have more than 260 characters.
#[cfg(windows)]
pub fn with_prefix(path: &Path) -> std::ffi::OsString {
    use std::{ffi::OsString, path::Prefix};

    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return path.into();
    };
    let mut long = OsString::from(r"\\?\");
    match prefix.kind() {
        Prefix::Disk(_) => long.push(path),
        Prefix::UNC(server, share) => {
            long.push(r"UNC\");
            long.push(server);
            long.push(r"\");
            long.push(share);
            long.push(parts.as_path());
        }
        _ => return path.into(),
    }
    long
}

#[cfg(not(windows))]
fn without_prefix(path: PathBuf) -> PathBuf {
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes `link` lead to a folder.
    fn link_folder(folder: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(folder, link).unwrap();
        #[cfg(windows)]
        {
            // Unlike other links, this kind needs no special rights.
            let made = std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/j"])
                .args([link, folder])
                .output();
            assert!(made.unwrap().status.success());
        }
    }

    fn write(path: PathBuf, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn names(folder: &Path) -> Vec<String> {
        let found = walk(folder).build().map(|entry| {
            let path = entry.unwrap().into_path();
            let path = path.strip_prefix(folder).unwrap().to_string_lossy();
            path.replace('\\', "/")
        });
        let mut names: Vec<_> = found.filter(|name| !name.is_empty()).collect();
        names.sort();
        names
    }

    #[test]
    fn a_checkout_says_where_its_repository_is() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        write(
            root.join("shop/.git/info/exclude"),
            "# Mine\n/notes\nsecret-*\n",
        );
        write(root.join("shop/.git/worktrees/fix/commondir"), "../..\n");
        let own = root.join("shop/.git/worktrees/fix");
        write(
            root.join("fix/.git"),
            &format!("gitdir: {}\n", own.display()),
        );
        write(
            root.join("shop/.git/modules/part/HEAD"),
            "ref: refs/heads/main",
        );
        write(
            root.join("shop/part/.git"),
            "gitdir: ../.git/modules/part\n",
        );
        write(root.join("text/.git"), "It's about git.");
        write(
            root.join("long/.git"),
            &format!("gitdir: {}", "a".repeat(100_000)),
        );

        let find = |name: &str| {
            let found = repository(&root.join(name))?;
            Some((real(&found.common).unwrap(), found.is_worktree))
        };
        let git = real(&root.join("shop/.git")).unwrap();
        assert_eq!(find("shop"), Some((git.clone(), false)));
        assert_eq!(find("fix"), Some((git.clone(), true)));
        assert_eq!(
            find("shop/part"),
            Some((git.join("modules").join("part"), false))
        );
        for name in ["", "text", "long", "missing"] {
            assert_eq!(repository(&root.join(name)), None, "{name}");
        }
        #[cfg(windows)]
        for away in [
            r"\\server\share\x",
            "//server/share/x",
            r"\\?\UNC\server\share\x",
        ] {
            write(root.join("away/.git"), &format!("gitdir: {away}\n"));
            assert_eq!(repository(&root.join("away")), None, "{away}");
        }

        // The same is hidden in each of them, wherever somebody starts.
        for top in ["shop", "fix"] {
            write(root.join(top).join(".gitignore"), "target\n");
            for name in [
                "target/a",
                "notes/a",
                "src/notes/a",
                "src/secret-1",
                "src/a",
                ".github/a",
            ] {
                write(root.join(top).join(name), "");
            }
        }
        let expected = [
            ".github",
            ".github/a",
            ".gitignore",
            "src",
            "src/a",
            "src/notes",
            "src/notes/a",
        ];
        assert_eq!(names(&root.join("fix")), expected);
        assert_eq!(names(&root.join("fix/src")), ["a", "notes", "notes/a"]);
        assert_eq!(names(&root.join("fix/notes")), ["a"]);
        let mut expected = expected.to_vec();
        expected.insert(3, "part");
        assert_eq!(names(&root.join("shop")), expected);
    }

    #[test]
    fn only_its_repository_can_say_what_belongs_to_it() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let own = |path: &str| root.join("shop/.git").join(path);
        let leads_to = |folder: &str, path: &Path| {
            let text = format!("gitdir: {}\n", path.display());
            write(root.join(folder).join(".git"), &text);
        };
        // That's what Git writes. The other worktree has relative paths.
        write(own("HEAD"), "ref: refs/heads/main\n");
        write(own("config"), "[core]\n\tbare = false\n");
        let git = root.join("fix/.git");
        write(own("worktrees/fix/gitdir"), &format!("{}\n", git.display()));
        write(own("worktrees/near/gitdir"), "../../../../near/.git\n");
        for name in ["fix", "near"] {
            write(own(&format!("worktrees/{name}/commondir")), "../..\n");
        }
        leads_to("fix", &own("worktrees/fix"));
        leads_to("near", Path::new("../shop/.git/worktrees/near"));
        let config = "[core]\n\tbare = false\n\tworktree = ../../../my part\n";
        write(own("modules/part/config"), config);
        leads_to("shop/my part", Path::new("../.git/modules/part"));
        let config = "[core]\n\tworktree = ../../../../../../fix/my part\n";
        write(own("worktrees/fix/modules/part/config"), config);
        leads_to("fix/my part", &own("worktrees/fix/modules/part"));

        // These would like to belong to it.
        write(root.join("shop/clone/.git/HEAD"), "ref: refs/heads/main\n");
        leads_to("false-1", &own(""));
        leads_to("false-2", &own("worktrees/fix"));
        leads_to("false-3", &own("modules/part"));
        leads_to("false-4", root);
        let linked = root.join("false-5");
        fs::create_dir(&linked).unwrap();
        link_folder(&root.join("shop").join(".git"), &linked.join(".git"));

        for (checkout, expected) in [
            ("shop", true),
            ("fix", true),
            ("near", true),
            ("shop/my part", true),
            ("fix/my part", true),
            ("shop/clone", false),
            ("false-1", false),
            ("false-2", false),
            ("false-3", false),
            ("false-4", false),
            ("false-5", false),
            ("missing", false),
        ] {
            for other in ["shop", "fix"] {
                let folder = root.join(checkout).join("src");
                let found = is_in_project(&folder, &root.join(other).join("web"));
                assert_eq!(found, expected, "{checkout} to {other}");
            }
        }
        assert!(!is_in_project(
            &root.join("shop"),
            &root.join("shop/my part")
        ));

        let found = |main: &str| {
            let mut found = worktrees(&root.join(main));
            found.sort();
            found
        };
        let real = ["fix", "near"].map(|name| real(&root.join(name)).unwrap());
        assert_eq!(found("shop"), real);
        for other in ["fix", "false-1", "missing"] {
            assert_eq!(found(other), <[PathBuf; 0]>::default(), "{other}");
        }

        // Without a repository, a project is a folder and nothing else.
        write(root.join("notes/clone/.git/HEAD"), "ref: refs/heads/main\n");
        for (folder, expected) in [
            ("notes", true),
            ("notes/part", true),
            ("notes/clone", false),
            ("notes-2", false),
            ("shop", false),
            ("", false),
        ] {
            let found = is_in_project(&root.join(folder), &root.join("notes"));
            assert_eq!(found, expected, "{folder}");
        }
    }

    #[test]
    fn git_ignores_what_others_have_made() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        write(root.join("shop/.git/info/exclude"), "/notes\n");
        write(
            root.join("shop/.gitignore"),
            "node_modules/\n/out/*\n!/out/kept\n/trees\n",
        );
        // That's how Python does it.
        write(root.join("shop/.venv/.gitignore"), "*\n");
        write(root.join("shop/.ignore"), "docs\n");
        write(root.join("shop/trees/fix/.git/HEAD"), "");
        for (name, expected) in [
            ("shop", false),
            ("shop/src/deep/down", false),
            ("shop/docs", false),
            ("shop/notes/old", true),
            ("shop/node_modules", true),
            ("shop/web/node_modules/left-pad/lib", true),
            ("shop/out/new", true),
            ("shop/out/kept/a", false),
            ("shop/.venv/lib/a", true),
            // It's a repository of its own.
            ("shop/trees/fix/src", false),
            ("shop/trees/fix/node_modules", false),
            ("loose/node_modules", false),
        ] {
            let folder = root.join(name);
            fs::create_dir_all(&folder).unwrap();
            assert_eq!(is_ignored(&folder), expected, "{name}");
        }
    }

    #[test]
    fn a_colon_never_makes_another_name() {
        let folder = tempfile::tempdir().unwrap();
        let root = real(folder.path()).unwrap();
        write(root.join("own/a.txt"), "a");
        for name in ["a.txt::$DATA", "a.txt:note", "a.txt:note:$DATA"] {
            let path = root.join("own").join(name);
            let plain = if cfg!(windows) {
                root.join("own").join("a.txt")
            } else {
                path.clone()
            };
            assert_eq!(without_streams(&path), plain);
            assert_eq!(target(&path).is_err(), cfg!(windows), "{name}");
        }
        #[cfg(windows)]
        for name in ["own/a.txt::$DATA", "own::$INDEX_ALLOCATION/a.txt"] {
            let mut long = std::ffi::OsString::from(r"\\?\");
            long.push(root.join(name.replace('/', "\\")));
            assert!(target(Path::new(&long)).is_err(), "{name}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_link_to_another_computer_is_never_followed() {
        let link = |path: &Path| {
            let to = match path.to_str()?.to_lowercase().as_str() {
                r"c:\p\away" => r"\\server\share",
                r"c:\p\verbatim" => r"\\?\UNC\server\share",
                r"c:\p\further" => r"sub\..\away",
                r"c:\p\near" => r"D:\data",
                r"d:\data\back" => r"\p\away",
                r"d:\p" => r"C:\p",
                r"c:\p\circle" => r"C:\p\circle\x",
                r"\\nas\work\out" => r"\\server\share",
                r"c:\p\drive" => r"\\?\Volume{0198c2de-0000-7000-8000-000000000001}\",
                _ => return None,
            };
            Some(PathBuf::from(to))
        };
        let known = ["nas".to_owned()];
        let leads = |path: &str| leads_to(Path::new(path), &known, &link, 40);
        for (path, expected) in [
            (r"C:\p\away", "server"),
            (r"C:\p\AWAY\a.txt", "server"),
            (r"C:\p\verbatim\a.txt", "server"),
            (r"C:\p\further\a.txt", "server"),
            (r"C:\p\away::$INDEX_ALLOCATION\a.txt", "server"),
            (r"C:\p\near\back\a.txt", "server"),
            (r"C:\p\circle", ""),
            (r"\\nas\work\out\a.txt", "server"),
            (r"\\Server\share\a.txt", "server"),
            (r"\\.\pipe\sepulkit", ""),
        ] {
            assert_eq!(leads(path).as_deref(), Some(expected), "{path}");
        }
        for path in [
            r"C:\p\a.txt",
            r"C:\p\new\folder\a.txt",
            r"C:\p\near\a.txt",
            r"C:\p\away\..\a.txt",
            r"C:\p\drive\a.txt",
            r"\\nas\work\a.txt",
            r"\\NAS\other\a.txt",
            r"\\?\C:\p\a.txt",
            r"\\wsl.localhost\Ubuntu\home\a.txt",
        ] {
            assert_eq!(leads(path), None, "{path}");
        }
    }

    #[test]
    fn a_target_can_be_new() {
        let folder = tempfile::tempdir().unwrap();
        let root = real(folder.path()).unwrap();
        fs::create_dir(root.join("a")).unwrap();
        for (path, expected) in [
            ("a", "a"),
            ("a/new/file", "a/new/file"),
            ("a/../a/./x", "a/x"),
            ("new/../../x", "../x"),
        ] {
            let mut target_ = target(&root.join(path)).unwrap();
            let mut expected = root.join(expected);
            if let Ok(outside) = expected.strip_prefix(root.join("..")) {
                expected = root.parent().unwrap().join(outside);
            }
            assert_eq!(target_, expected, "{path}");
            target_.push("still a path");
        }
        assert!(target(Path::new("not/absolute")).is_err());
        for name in ["a.", "new /b"] {
            assert_eq!(target(&root.join("c").join(name)).is_err(), cfg!(windows));
        }
        // However many parts there are.
        let deep = root.join("a/".repeat(5_000));
        assert!(target(&deep).is_ok_and(|target| target.starts_with(root.join("a"))));
    }

    #[test]
    fn a_folder_can_appear_at_any_moment() {
        let folder = tempfile::tempdir().unwrap();
        let root = real(folder.path()).unwrap();
        let new = root.join("new");
        let file = new.join("a").join("b");
        // Another call creates it, just after this one has seen that it's missing.
        let find = |path: &Path| {
            let found = real(path);
            if path == new && found.is_err() {
                fs::create_dir(&new).unwrap();
            }
            found
        };
        assert_eq!(find_target(&file, &find).unwrap(), file);

        // It's there, but nobody can say where. That must come to an end.
        let find = |path: &Path| match path == new {
            true => Err(io::ErrorKind::NotFound.into()),
            false => real(path),
        };
        assert!(find_target(&file, &find).is_err());
    }

    #[test]
    fn a_link_can_lead_nowhere() {
        let folder = tempfile::tempdir().unwrap();
        let root = real(folder.path()).unwrap();
        let gone = root.join("gone");
        fs::create_dir(&gone).unwrap();
        link_folder(&gone, &root.join("link"));
        fs::remove_dir(&gone).unwrap();
        for path in ["link", "link/new"] {
            assert!(target(&root.join(path)).is_err(), "{path}");
        }
    }

    #[test]
    fn folders_have_things_in_them() {
        let is_in = |path: &str, folder: &str| super::is_in(Path::new(path), Path::new(folder));
        assert!(is_in("/a/b", "/a/b") && is_in("/a/b/c", "/a/b"));
        assert!(!is_in("/a", "/a/b") && !is_in("/a/bc", "/a/b"));
        let is_same = cfg!(any(windows, target_os = "macos"));
        assert_eq!(is_in("/a/B/c", "/A/b"), is_same);
    }

    #[cfg(windows)]
    #[test]
    fn a_missing_drive_is_an_error() {
        let is_missing = |drive: &String| fs::metadata(drive).is_err();
        let mut drives = ('A'..='Z').rev().map(|letter| format!("{letter}:\\"));
        let drive = drives.find(is_missing).unwrap();
        for path in ["", "a", "new\\folder\\a.txt", "..\\a"] {
            assert!(target(&Path::new(&drive).join(path)).is_err(), "{path}");
        }
        assert!(
            target(Path::new(
                r"\\?\Volume{00000000-0000-0000-0000-000000000000}\a"
            ))
            .is_err()
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_prefix_only_stays_where_its_needed() {
        for (long, short) in [
            (r"\\?\C:\a\b", r"C:\a\b"),
            (r"\\?\UNC\server\share\a", r"\\server\share\a"),
            // Windows would drop the dot, or take this for a device.
            (r"\\?\C:\a.", r"\\?\C:\a."),
            (r"\\?\C:\a\nul", r"\\?\C:\a\nul"),
        ] {
            assert_eq!(without_prefix(long.into()), Path::new(short));
            assert_eq!(with_prefix(Path::new(short)), long);
        }
    }

    #[test]
    fn links_are_followed() {
        let folder = tempfile::tempdir().unwrap();
        let root = real(folder.path()).unwrap();
        fs::create_dir(root.join("inside")).unwrap();
        fs::create_dir(root.join("outside")).unwrap();
        let link = root.join("inside").join("link");
        link_folder(&root.join("outside"), &link);
        let expected = root.join("outside").join("new");
        assert_eq!(target(&link.join("new")).unwrap(), expected);
        // Windows takes `..` out before it looks at links.
        let expected = root.join(if cfg!(windows) { "inside/x" } else { "x" });
        assert_eq!(target(&link.join("new/../../x")).unwrap(), expected);
    }
}
