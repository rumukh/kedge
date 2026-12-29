//! Files, the way AHP names them.

use std::{
    fmt::Write,
    fs, io,
    path::{Path, PathBuf},
};

use ahp_types::commands::PathStyle;

use crate::place::without_prefix;

/// The one true spelling of a path, without links. Blocks.
pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path).map(without_prefix)
}

/// How paths look on this computer.
pub const STYLE: PathStyle = match cfg!(windows) {
    true => PathStyle::Windows,
    false => PathStyle::Posix,
};

pub fn uri(path: &Path) -> String {
    to_uri(&bytes(path), STYLE)
}

/// `None` if it's not the URI of a file on this machine.
pub fn path(uri: &str) -> Option<PathBuf> {
    from_bytes(from_uri(uri, STYLE)?)
}

/// A path on another computer, the way it's written there. `None` if it can't be one.
pub fn path_there(uri: &str, style: PathStyle) -> Option<String> {
    let path = from_uri(uri, style)?;
    let path = String::from_utf8_lossy(&path);
    Some(match style {
        PathStyle::Windows => path.replace('/', "\\"),
        PathStyle::Posix => path.into_owned(),
    })
}

/// The same the other way round, for what a user has entered. `home` is what `~` means there, and
/// where paths start that aren't complete.
pub fn uri_there(path: &str, style: PathStyle, home: &str) -> Option<String> {
    let path = match style {
        PathStyle::Windows => path.replace('\\', "/"),
        PathStyle::Posix => path.to_owned(),
    };
    let drive = |path: &[u8]| {
        let has_drive = path.first().is_some_and(u8::is_ascii_alphabetic)
            && path.get(1) == Some(&b':')
            && matches!(path.get(2), None | Some(b'/'));
        has_drive.then(|| path[..2].to_vec())
    };
    let is_complete = match style {
        PathStyle::Windows => path.starts_with("//") || drive(path.as_bytes()).is_some(),
        PathStyle::Posix => path.starts_with('/'),
    };
    if is_complete {
        return Some(to_uri(path.as_bytes(), style));
    }
    let home = from_uri(home, style)?;
    if path.starts_with('/') {
        return Some(to_uri(&[&*drive(&home)?, path.as_bytes()].concat(), style));
    }
    let rest = match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => rest.trim_start_matches('/'),
        _ => &path,
    };
    let home = home.strip_suffix(b"/").unwrap_or(&home);
    Some(match rest {
        "" | "." => to_uri(home, style),
        _ => to_uri(&[home, b"/", rest.as_bytes()].concat(), style),
    })
}

fn to_uri(path: &[u8], style: PathStyle) -> String {
    let mut uri = String::from("file://");
    // `//server/share` already starts with the name of the server.
    let path = match path.strip_prefix(b"//") {
        Some(share) if style == PathStyle::Windows => share,
        _ if path.starts_with(b"/") => path,
        _ => {
            uri.push('/');
            path
        }
    };
    encode(path, &mut uri);
    uri
}

/// Adds this to a URI. Nothing in it can be mistaken for something else.
pub(crate) fn encode(bytes: &[u8], uri: &mut String) {
    for byte in bytes {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => uri.push(char::from(*byte)),
            b'/' | b':' | b'-' | b'.' | b'_' | b'~' => uri.push(char::from(*byte)),
            _ => _ = write!(uri, "%{byte:02X}"),
        }
    }
}

/// With `/`, also on Windows.
fn from_uri(uri: &str, style: PathStyle) -> Option<Vec<u8>> {
    let rest = uri.strip_prefix("file://")?;
    let (server, path) = rest.split_at(rest.find('/')?);
    let path = decode(path)?;
    let is_local = server.is_empty() || server.eq_ignore_ascii_case("localhost");
    if style == PathStyle::Posix {
        return is_local.then_some(path);
    }
    if !is_local {
        return Some([b"//", &*decode(server)?, &path].concat());
    }
    if path.get(2) != Some(&b':') {
        return None;
    }
    let mut path = path[1..].to_vec();
    if path.len() == 2 {
        // Without the slash, it would be the folder that a program is in.
        path.push(b'/');
    }
    Some(path)
}

/// The places where paths can start on Windows, such as `C:`.
#[cfg(windows)]
pub fn drives() -> Vec<String> {
    let mask = crate::windows::drives();
    let letters = ('A'..='Z').enumerate();
    let there = letters.filter(|(bit, _)| mask & (1 << bit) != 0);
    there.map(|(_, letter)| format!("{letter}:")).collect()
}

/// A name on Unix can have any bytes, also ones that aren't text.
#[cfg(unix)]
fn bytes(path: &Path) -> Vec<u8> {
    std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec()
}

#[cfg(unix)]
fn from_bytes(path: Vec<u8>) -> Option<PathBuf> {
    let path: std::ffi::OsString = std::os::unix::ffi::OsStringExt::from_vec(path);
    Some(path.into())
}

#[cfg(windows)]
fn bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().replace('\\', "/").into_bytes()
}

#[cfg(windows)]
fn from_bytes(path: Vec<u8>) -> Option<PathBuf> {
    let path = String::from_utf8(path).ok()?;
    Some(path.replace('/', "\\").into())
}

pub(crate) fn decode(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((first, more)) = rest.split_first() {
        rest = more;
        if *first != b'%' {
            bytes.push(*first);
            continue;
        }
        let digits = std::str::from_utf8(rest.get(..2)?).ok()?;
        bytes.push(u8::from_str_radix(digits, 16).ok()?);
        rest = &rest[2..];
    }
    // A zero ends a path early in some system calls.
    (!bytes.contains(&0)).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_survive_as_uris() {
        let paths: &[(&str, &str)] = match cfg!(windows) {
            true => &[
                (
                    r"C:\Users\me\a b#c%.rs",
                    "file:///C:/Users/me/a%20b%23c%25.rs",
                ),
                (r"\\server\share\é", "file://server/share/%C3%A9"),
            ],
            false => &[("/home/me/a b#c%.rs", "file:///home/me/a%20b%23c%25.rs")],
        };
        for (file, expected) in paths {
            assert_eq!(uri(Path::new(file)), *expected);
            assert_eq!(path(expected).as_deref(), Some(Path::new(file)));
        }
        if cfg!(windows) {
            // The way VS Code writes it.
            let work = path("file:///c%3A/work");
            assert_eq!(work.as_deref(), Some(Path::new(r"c:\work")));
            assert_eq!(path("file:///work"), None);
        }
        #[cfg(unix)]
        {
            let odd = from_bytes(b"/tmp/\xff".to_vec()).unwrap();
            assert_eq!(uri(&odd), "file:///tmp/%FF");
            assert_eq!(path("file:///tmp/%FF"), Some(odd));
        }
        assert_eq!(path("file:///C:/a%00b"), None);
        assert_eq!(path("https://example.com/a"), None);
    }

    #[test]
    fn paths_on_another_device_dont_look_like_the_ones_here() {
        let posix = |path: &str| uri_there(path, PathStyle::Posix, "file:///home/me").unwrap();
        for (path, expected) in [
            ("/srv/a b", "file:///srv/a%20b"),
            ("~", "file:///home/me"),
            (".", "file:///home/me"),
            ("~/work", "file:///home/me/work"),
            ("work/../x", "file:///home/me/work/../x"),
            // That's the name of a folder, however odd.
            (r"~me\a", "file:///home/me/~me%5Ca"),
        ] {
            assert_eq!(posix(path), expected, "{path}");
        }
        assert_eq!(
            path_there("file:///home/me/a%20b", PathStyle::Posix).as_deref(),
            Some("/home/me/a b")
        );
        assert_eq!(uri_there("x", PathStyle::Posix, "nowhere"), None);

        let windows = |path: &str| {
            let uri = uri_there(path, PathStyle::Windows, "file:///D:/Users/me").unwrap();
            (path_there(&uri, PathStyle::Windows).unwrap(), uri)
        };
        for (path, expected) in [
            (r"C:\work\a b", r"C:\work\a b"),
            ("c:/work", r"c:\work"),
            ("C:", r"C:\"),
            (r"\work", r"D:\work"),
            (r"~\work", r"D:\Users\me\work"),
            ("work/x", r"D:\Users\me\work\x"),
            (r"\\server\share\x", r"\\server\share\x"),
        ] {
            let (there, uri) = windows(path);
            assert_eq!(there, expected, "{path} is {uri}");
        }
    }
}
