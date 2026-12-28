//! Folders, on this computer and on others.
//!
//! The same path can be something else on another computer. So what a host says about its files
//! stays a [`Folder`], and only somebody who knows that the host is on this computer gets a path
//! that a program can open here.

use std::path::Path;

use ahp_types::{commands::PathStyle, common::Uri};
use kedge_link::{extension::Welcome, files};
use serde::{Deserialize, Serialize};

use crate::key::HostId;

/// A folder on the computer of a host, the way it's written there.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Folder(String);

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
        self.path(uri).map(Folder)
    }

    /// The same for a file.
    pub fn path(&self, uri: &str) -> Option<String> {
        files::path_there(uri, self.style)
    }

    /// `None` if it can't be a path there.
    pub fn uri(&self, folder: &Folder) -> Option<Uri> {
        self.entered(&folder.0)
    }

    /// The same for what a user has entered. `~` is their home folder, and so is the start of a path
    /// that isn't complete.
    pub fn entered(&self, path: &str) -> Option<Uri> {
        let home = self.home.as_ref();
        let home = home.and_then(|home| files::uri_there(&home.0, self.style, ""));
        files::uri_there(path, self.style, &home.unwrap_or_default())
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

    /// How many parts the other path has, if this one starts with it.
    fn depth_in(&self, folder: &Folder, other: &Folder) -> Option<usize> {
        let same = |a: &str, b: &str| match self.style {
            PathStyle::Windows => a.to_lowercase() == b.to_lowercase(),
            PathStyle::Posix => a == b,
        };
        let mut parts_here = parts(&folder.0);
        let mut depth = 0;
        for part in parts(&other.0) {
            if !same(parts_here.next()?, part) {
                return None;
            }
            depth += 1;
        }
        Some(depth)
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
                "file:///C:/Users/me/work/kedge",
                r"C:\Users\me\work\kedge",
                "kedge",
                r"~\work\kedge",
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
            assert_eq!(paths.uri(&folder).as_deref(), Some(uri));
        }
        assert_eq!(linux.folder("https://example.com/a"), None);
        assert_eq!(
            linux.entered("~/work").as_deref(),
            Some("file:///home/me/work")
        );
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
