//! Folders, on this computer and on others.
//!
//! The same path can be something else on another computer. So what a host says about its files
//! stays a [`Folder`], and only somebody who knows that the host is on this computer gets a path
//! that a program can open here.

use std::path::Path;

use ahp_types::{commands::PathStyle, common::Uri};
use sepulkit_link::{extension::Welcome, files};
use serde::{Deserialize, Serialize};

use crate::key::HostId;

/// A folder on the computer of a host, the way it's written there.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Folder(String);

/// Where a new session works.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Workplace {
    Folder(Folder),
    /// It has nothing to do with any of them. The host makes an empty one for it.
    Chat,
}

/// What nobody would expect of a folder that they don't see.
pub const ABOUT_CHATS: &str = "The agent can do the same as anywhere else, but it knows nothing of your projects. What it \
                               makes is in a folder of its own, and goes together with the chat when you delete it.";

impl Folder {
    pub fn new(path: impl Into<String>) -> Self {
        Self(path.into())
    }

    /// One on this computer.
    pub fn from_path(path: &Path) -> Self {
        Self(path.to_string_lossy().into_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// For programs on this computer. `None` if the folder isn't here.
    pub fn here(&self, host: &HostId) -> Option<&Path> {
        host.is_here().then(|| Path::new(&self.0))
    }

    /// The last part of the path, which is what people call a folder.
    pub fn name(&self) -> &str {
        let last = parts(&self.0).last();
        last.unwrap_or(&self.0)
    }

    /// `None` if the path isn't complete.
    ///
    /// Before another device has answered, nobody knows its [`Paths`]. But a complete path says
    /// itself which system it's from.
    pub fn uri(&self) -> Option<Uri> {
        let style = match is_posix(&self.0) {
            true => PathStyle::Posix,
            false => PathStyle::Windows,
        };
        files::uri_there(&self.0, style, "")
    }

    /// The URI of something whose path may begin in this folder.
    pub fn uri_of(&self, path: &str) -> Option<Uri> {
        let style = match is_posix(&self.0) {
            true => PathStyle::Posix,
            false => PathStyle::Windows,
        };
        files::uri_there(path, style, &self.uri()?)
    }

    /// Something in this folder. Its path is relative and has `/`.
    pub fn join(&self, path: &str) -> String {
        let start = self.0.trim_end_matches(is_separator(&self.0));
        match is_posix(&self.0) {
            true => format!("{start}/{path}"),
            false => format!(r"{start}\{}", path.replace('/', r"\")),
        }
    }
}

/// Only paths of Windows start with a drive or with two backslashes.
fn is_posix(path: &str) -> bool {
    path.starts_with('/')
}

/// On Linux and macOS, a backslash is a letter like any other.
fn is_separator(path: &str) -> impl Fn(char) -> bool + Copy + use<> {
    let is_posix = is_posix(path);
    move |it| it == '/' || !is_posix && it == '\\'
}

/// The path of a file on any computer, the way it's written there. `None` if it's not the URI of a
/// file.
///
/// It needs no [`Paths`] for the same reason as [`Folder::uri`]: only those of Windows have a drive
/// or a server.
pub fn path_of(uri: &str) -> Option<String> {
    let path = |style| files::path_there(uri, style);
    path(PathStyle::Windows).or_else(|| path(PathStyle::Posix))
}

fn parts(path: &str) -> impl Iterator<Item = &str> {
    path.split(is_separator(path)).filter(|it| !it.is_empty())
}

/// How paths look on a computer, and where its user is at home.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Paths {
    pub style: PathStyle,
    pub home: Option<Folder>,
}

impl Paths {
    /// Those of this computer.
    pub fn here() -> Self {
        let home = std::env::home_dir();
        Self {
            style: files::STYLE,
            home: home.as_deref().map(Folder::from_path),
        }
    }

    /// Those of a host, if it says anything about them.
    pub fn of(welcome: &Welcome) -> Option<Self> {
        let style = welcome.path_style?;
        let home = welcome.home.as_ref();
        Some(Self {
            style,
            home: home.and_then(|home| files::path_there(home, style).map(Folder)),
        })
    }

    /// `None` if it's not the URI of a folder there.
    pub fn folder(&self, uri: &str) -> Option<Folder> {
        files::path_there(uri, self.style).map(Folder)
    }

    /// The URI of what a user has entered. `~` is their home folder, and so is the start of a path
    /// that isn't complete. `None` if it can't be a path there.
    pub fn entered(&self, path: &str) -> Option<Uri> {
        let home = self.home.as_ref();
        let home = home.and_then(|home| files::uri_there(&home.0, self.style, ""));
        files::uri_there(path, self.style, &home.unwrap_or_default())
    }

    /// The same for somebody who wants to see what's in a folder. On Windows, that can also be the
    /// place where the drives are.
    pub fn uri_to_list(&self, folder: &str) -> Option<Uri> {
        match self.is_above_all(folder) {
            true => Some("file:///".into()),
            false => self.entered(folder),
        }
    }

    /// As people write it: their home folder is `~`.
    pub fn show(&self, folder: &Folder) -> String {
        let home = self.home.as_ref();
        let Some(depth) = home.and_then(|home| self.depth_in(folder, home)) else {
            return folder.0.clone();
        };
        let mut parts: Vec<&str> = parts(&folder.0).collect();
        let rest = parts.split_off(depth);
        let separator = if is_posix(&folder.0) { "/" } else { r"\" };
        [&["~"], &rest[..]].concat().join(separator)
    }

    /// Whether this is the other folder, or somewhere in it.
    pub fn is_in(&self, folder: &Folder, other: &Folder) -> bool {
        self.depth_in(folder, other).is_some()
    }

    /// Whether two names of files or folders mean the same there.
    pub fn is_same(&self, a: &str, b: &str) -> bool {
        match self.style {
            PathStyle::Windows => a.to_lowercase() == b.to_lowercase(),
            PathStyle::Posix => a == b,
        }
    }

    /// How many parts the other path has, if this one starts with it.
    fn depth_in(&self, folder: &Folder, other: &Folder) -> Option<usize> {
        let mut parts_here = parts(&folder.0);
        let mut depth = 0;
        for part in parts(&other.0) {
            if !self.is_same(parts_here.next()?, part) {
                return None;
            }
            depth += 1;
        }
        Some(depth)
    }
}

/// What a user enters on the way to a folder.
impl Paths {
    fn is_separator(&self) -> impl Fn(char) -> bool + Copy + use<> {
        let is_windows = self.style == PathStyle::Windows;
        move |it| it == '/' || is_windows && it == '\\'
    }

    /// Whether this is the start of a path, and not some words to look for.
    pub fn is_path(&self, text: &str) -> bool {
        let is_separator = self.is_separator();
        let mut letters = text.chars();
        match (letters.next(), letters.next()) {
            (Some('~'), next) => next.is_none_or(is_separator),
            (Some(first), _) if is_separator(first) => true,
            (Some(drive), Some(':')) => {
                let is_drive = self.style == PathStyle::Windows && drive.is_ascii_alphabetic();
                is_drive && letters.next().is_none_or(is_separator)
            }
            _ => false,
        }
    }

    /// Splits a path into a folder and the start of a name in it. `None` if there's no folder yet.
    pub fn split<'a>(&self, text: &'a str) -> Option<(&'a str, &'a str)> {
        if !self.is_path(text) {
            return None;
        }
        let last = text.rfind(self.is_separator());
        let (folder, start) = text.split_at(last.map_or(text.len(), |last| last + 1));
        // Nobody can say which shares a server has.
        let is_share = self.style == PathStyle::Windows
            && text
                .chars()
                .take(2)
                .filter(|it| self.is_separator()(*it))
                .count()
                == 2;
        let is_complete = !is_share || parts(folder).count() > 1;
        is_complete.then_some((folder, start))
    }

    /// On Windows, a single backslash is the place where the drives are.
    pub fn is_above_all(&self, folder: &str) -> bool {
        self.style == PathStyle::Windows && matches!(folder, "/" | r"\")
    }

    /// The path of a folder in this one, ready to go on with what's in there.
    pub fn enter(&self, folder: &str, name: &str) -> String {
        // Whoever writes `/` on Windows gets it back.
        let separator = match self.style {
            PathStyle::Windows if !folder.contains('/') => '\\',
            _ => '/',
        };
        let start = match folder {
            "" => String::new(),
            _ if self.is_above_all(folder) => String::new(),
            _ if folder.ends_with(self.is_separator()) => folder.to_owned(),
            _ => format!("{folder}{separator}"),
        };
        format!("{start}{name}{separator}")
    }

    /// The folder above this one. `None` if there's nothing above it.
    pub fn above(&self, folder: &str) -> Option<String> {
        let is_separator = self.is_separator();
        let home = self.home.as_ref().map(Folder::as_str);
        let folder = match folder.strip_prefix('~') {
            Some(rest) => format!("{}{rest}", home?),
            None => folder.to_owned(),
        };
        let folder = folder.trim_end_matches(is_separator);
        if self.style == PathStyle::Windows {
            if folder.len() == 2 && folder.ends_with(':') {
                return Some(r"\".into());
            }
            if folder.starts_with(r"\\") && parts(folder).count() < 3 {
                return None;
            }
        }
        let last = folder.rfind(is_separator)?;
        let above = &folder[..=last];
        let is_home = |home: &str| self.is_same(above.trim_end_matches(is_separator), home);
        Some(match home.is_some_and(is_home) {
            true => self.enter("", "~"),
            false => above.to_owned(),
        })
    }

    /// For somebody who doesn't know what a path looks like there.
    pub fn example(&self) -> &'static str {
        match self.style {
            PathStyle::Windows => r"C:\work\website",
            PathStyle::Posix => "~/work/website",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(style: PathStyle, home: &str) -> Paths {
        Paths {
            style,
            home: Some(Folder::new(home)),
        }
    }

    #[test]
    fn every_computer_has_its_own_paths() {
        let windows = paths(PathStyle::Windows, r"C:\Users\me");
        let linux = paths(PathStyle::Posix, "/home/me");
        for (paths, uri, path, name, shown) in [
            (
                &windows,
                "file:///C:/Users/me/work/sepulkit",
                r"C:\Users\me\work\sepulkit",
                "sepulkit",
                r"~\work\sepulkit",
            ),
            (&windows, "file:///D:/", r"D:\", "D:", r"D:\"),
            (
                &linux,
                "file:///home/me/a%20b",
                "/home/me/a b",
                "a b",
                "~/a b",
            ),
            (&linux, "file:///home/me", "/home/me", "me", "~"),
            (
                &linux,
                "file:///srv/a%5Cb",
                r"/srv/a\b",
                r"a\b",
                r"/srv/a\b",
            ),
            (&linux, "file:///", "/", "/", "/"),
        ] {
            let folder = paths.folder(uri).unwrap();
            assert_eq!(folder.as_str(), path);
            assert_eq!(folder.name(), name);
            assert_eq!(paths.show(&folder), shown);
            assert_eq!(folder.uri().as_deref(), Some(uri));
            assert_eq!(path_of(uri).as_deref(), Some(path));
        }
        let share = "file://server/share/a.txt";
        assert_eq!(path_of(share).as_deref(), Some(r"\\server\share\a.txt"));
        assert_eq!(path_of("https://example.com/a"), None);
        assert_eq!(Folder::new("work").uri(), None);
        assert_eq!(linux.folder("https://example.com/a"), None);
        assert_eq!(
            linux.entered("~/work").as_deref(),
            Some("file:///home/me/work")
        );
    }

    /// On another device, it has nothing to do with the paths of this one.
    #[test]
    fn a_path_can_begin_in_the_folder() {
        for (folder, path, expected) in [
            (
                r"C:\work",
                "sounds/a b.wav",
                "file:///C:/work/sounds/a%20b.wav",
            ),
            (r"C:\work", r"D:\a.wav", "file:///D:/a.wav"),
            ("/srv/game", "sounds/a.wav", "file:///srv/game/sounds/a.wav"),
            ("/srv/game", "/tmp/a.wav", "file:///tmp/a.wav"),
        ] {
            let uri = Folder::new(folder).uri_of(path);
            assert_eq!(uri.as_deref(), Some(expected), "{path}");
        }
    }

    #[test]
    fn a_user_goes_from_folder_to_folder() {
        let windows = paths(PathStyle::Windows, r"C:\Users\me");
        let linux = paths(PathStyle::Posix, "/home/me");
        for (paths, text, split, above) in [
            (&linux, "website", None, None),
            (&linux, "~me", None, None),
            (&linux, "C:/work", None, None),
            (&linux, "~", Some(("~", "")), Some("/home/")),
            (&linux, "~/wo", Some(("~/", "wo")), Some("/home/")),
            (&linux, "~/work/x", Some(("~/work/", "x")), Some("~/")),
            (&linux, "/", Some(("/", "")), None),
            (&linux, "/srv", Some(("/", "srv")), None),
            (&linux, r"/srv/a\b", Some(("/srv/", r"a\b")), Some("/")),
            (&windows, "C", None, None),
            (&windows, "C:x", None, None),
            (&windows, "C:", Some(("C:", "")), Some(r"\")),
            (&windows, r"C:\wo", Some((r"C:\", "wo")), Some(r"\")),
            (&windows, "D:/a/b", Some(("D:/a/", "b")), Some("D:/")),
            (&windows, r"\", Some((r"\", "")), None),
            (&windows, r"~\a\b", Some((r"~\a\", "b")), Some(r"~\")),
            // The shares of a server.
            (&windows, r"\\server", None, None),
            (&windows, r"\\server\sh", None, None),
            (
                &windows,
                r"\\server\share\a",
                Some((r"\\server\share\", "a")),
                None,
            ),
            (
                &windows,
                r"\\server\share\a\",
                Some((r"\\server\share\a\", "")),
                Some(r"\\server\share\"),
            ),
        ] {
            assert_eq!(paths.split(text), split, "{text}");
            let folder = split.map(|(folder, _)| folder);
            let found = folder.and_then(|folder| paths.above(folder));
            assert_eq!(found.as_deref(), above, "above {text}");
        }
        for (paths, folder, name, entered) in [
            (&linux, "~", "work", "~/work/"),
            (&linux, "/srv/", "a b", "/srv/a b/"),
            (&windows, r"\", "D:", r"D:\"),
            (&windows, "D:", "work", r"D:\work\"),
            (&windows, "D:/", "work", "D:/work/"),
            (&windows, "", "~", r"~\"),
        ] {
            assert_eq!(paths.enter(folder, name), entered);
        }
        assert_eq!(windows.uri_to_list(r"\").as_deref(), Some("file:///"));
        assert_eq!(windows.uri_to_list("D:").as_deref(), Some("file:///D:"));
        assert_eq!(linux.uri_to_list("/").as_deref(), Some("file:///"));
        assert!(windows.is_path(r"\\server"), "it's still a path");
    }

    #[test]
    fn a_folder_is_only_a_path_where_it_is() {
        let folder = Folder::new("/etc");
        assert_eq!(folder.here(&HostId::here()), Some(Path::new("/etc")));
        let there: HostId = serde_json::from_str("\"ab12\"").unwrap();
        assert_eq!(folder.here(&there), None);
        assert_eq!(folder.join("a/b"), "/etc/a/b");
        assert_eq!(Folder::new(r"D:\").join("a/b"), r"D:\a\b");
    }

    #[test]
    fn whole_names_count_and_on_windows_their_case_doesnt() {
        let windows = paths(PathStyle::Windows, r"C:\Users\me");
        let linux = paths(PathStyle::Posix, "/home/me");
        let is_in = |paths: &Paths, a: &str, b: &str| paths.is_in(&Folder::new(a), &Folder::new(b));
        assert!(is_in(&windows, r"c:\Work\Site\src", r"C:\work\site"));
        assert!(!is_in(&windows, r"C:\work\site-2", r"C:\work\site"));
        assert!(!is_in(&windows, r"C:\work", r"C:\work\site"));
        assert!(is_in(&linux, "/srv/a", "/srv/a/"));
        assert!(!is_in(&linux, "/srv/A", "/srv/a"));
    }
}
