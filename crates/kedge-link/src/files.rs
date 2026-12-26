//! Files, the way AHP names them.

use std::{
    fmt::Write,
    fs, io,
    path::{Path, PathBuf},
};

use crate::place::without_prefix;

/// The one true spelling of a path, without links. Blocks.
pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path).map(without_prefix)
}

pub fn uri(path: &Path) -> String {
    let path = path.to_string_lossy();
    let path = match cfg!(windows) {
        true => path.replace('\\', "/"),
        false => path.into_owned(),
    };
    let mut uri = String::from("file://");
    // `//server/share` already starts with the name of the server.
    let path = match path.strip_prefix("//") {
        Some(share) if cfg!(windows) => share,
        _ if path.starts_with('/') => &path,
        _ => {
            uri.push('/');
            &path
        }
    };
    for byte in path.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => uri.push(char::from(byte)),
            b'/' | b':' | b'-' | b'.' | b'_' | b'~' => uri.push(char::from(byte)),
            _ => _ = write!(uri, "%{byte:02X}"),
        }
    }
    uri
}

/// `None` if it's not the URI of a file on this machine.
pub fn path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let (server, path) = rest.split_at(rest.find('/')?);
    let path = decode(path)?;
    let is_local = server.is_empty() || server.eq_ignore_ascii_case("localhost");
    if !cfg!(windows) {
        return is_local.then(|| path.into());
    }
    let path = match is_local {
        true if path.as_bytes().get(2) == Some(&b':') => path[1..].to_owned(),
        true => return None,
        false => format!("//{}{path}", decode(server)?),
    };
    Some(path.replace('/', "\\").into())
}

fn decode(text: &str) -> Option<String> {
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
    String::from_utf8(bytes)
        .ok()
        .filter(|it| !it.contains('\0'))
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
        assert_eq!(path("file:///C:/a%00b"), None);
        assert_eq!(path("https://example.com/a"), None);
    }
}
