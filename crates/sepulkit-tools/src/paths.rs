//! Where things really are.

use std::{
    env, fs, io,
    path::{Component, Path, PathBuf},
};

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
        if let Component::Normal(_) = part
            && let Some(target) = link(&next)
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
fn without_prefix(path: PathBuf) -> PathBuf {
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
        crate::testing::link_folder(&gone, &root.join("link"));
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
        crate::testing::link_folder(&root.join("outside"), &link);
        let expected = root.join("outside").join("new");
        assert_eq!(target(&link.join("new")).unwrap(), expected);
        // Windows takes `..` out before it looks at links.
        let expected = root.join(if cfg!(windows) { "inside/x" } else { "x" });
        assert_eq!(target(&link.join("new/../../x")).unwrap(), expected);
    }
}
