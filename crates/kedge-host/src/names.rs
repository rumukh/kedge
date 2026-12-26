//! What things are called in AHP: channels, sessions, prompts and files.

use std::{
    fmt::Write,
    path::{Path, PathBuf},
};

use ahp_types::common::ROOT_RESOURCE_URI;
use kedge_core::{
    id::{PromptId, SessionId},
    time::Timestamp,
};
use kedge_link::extension;
use uuid::Uuid;

const SESSION: &str = "ahp-session:/";
const CHAT: &str = "ahp-chat:/";

/// For IDs made from names. Never change it, or saved sessions get other names.
const NAMESPACE: Uuid = Uuid::from_u128(0x6b65_6467_6500_4e61_ad65_7300_0000_0001);

/// Nobody needs longer names, and they're saved.
const LONGEST_NAME: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel<'a> {
    Root,
    Host,
    /// A session with this name.
    Session(&'a str),
    /// The chat of the session with this name. Every session has exactly one.
    Chat(&'a str),
}

impl<'a> Channel<'a> {
    pub fn parse(uri: &'a str) -> Option<Self> {
        let is_fine = |name: &&str| !name.is_empty() && name.len() <= LONGEST_NAME;
        if uri == ROOT_RESOURCE_URI {
            Some(Self::Root)
        } else if uri == extension::HOST {
            Some(Self::Host)
        } else if let Some(name) = uri.strip_prefix(SESSION) {
            Some(name).filter(is_fine).map(Self::Session)
        } else {
            uri.strip_prefix(CHAT).filter(is_fine).map(Self::Chat)
        }
    }
}

pub fn session_uri(name: &str) -> String {
    format!("{SESSION}{name}")
}

pub fn chat_uri(name: &str) -> String {
    format!("{CHAT}{name}")
}

/// Clients choose the names of sessions, and AHP allows any text.
pub fn session_id(name: &str) -> SessionId {
    SessionId(id(name))
}

/// The same for prompts and the turns they start.
pub fn prompt_id(name: &str) -> PromptId {
    PromptId(id(name))
}

/// Whether the name is lost if only the ID is saved.
pub fn is_special(name: &str) -> bool {
    id(name).to_string() != name
}

fn id(name: &str) -> Uuid {
    match Uuid::try_parse(name) {
        Ok(id) if id.to_string() == name => id,
        _ => Uuid::new_v5(&NAMESPACE, name.as_bytes()),
    }
}

/// A point in time the way AHP's reducers write it, so that both can be compared.
pub fn time(at: Timestamp) -> String {
    let millis = i64::try_from(at.0).unwrap_or(i64::MAX);
    let at = jiff::Timestamp::from_millisecond(millis).unwrap_or(jiff::Timestamp::MAX);
    format!("{at:.3}")
}

pub fn file_uri(path: &Path) -> String {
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
pub fn file_path(uri: &str) -> Option<PathBuf> {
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
    fn any_text_can_be_a_name() {
        let plain = "0198c2de-0000-7000-8000-000000000001";
        assert_eq!(session_id(plain).to_string(), plain);
        assert!(!is_special(plain));

        // Another spelling of the same UUID is another name.
        let shouted = "0198C2DE-0000-7000-8000-000000000001";
        for name in [shouted, "conformance-1", "turn 1", "é"] {
            assert!(is_special(name), "{name}");
            assert_eq!(session_id(name), session_id(name));
            assert_ne!(session_id(name), session_id(plain));
        }
        assert_eq!(
            Channel::parse("ahp-chat:/turn 1"),
            Some(Channel::Chat("turn 1"))
        );
        assert_eq!(Channel::parse("ahp-session:/"), None);
        assert_eq!(Channel::parse("ahp-terminal:/1"), None);
    }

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
        for (path, uri) in paths {
            assert_eq!(file_uri(Path::new(path)), *uri);
            assert_eq!(file_path(uri).as_deref(), Some(Path::new(path)));
        }
        if cfg!(windows) {
            // The way VS Code writes it.
            let path = file_path("file:///c%3A/work");
            assert_eq!(path.as_deref(), Some(Path::new(r"c:\work")));
            assert_eq!(file_path("file:///work"), None);
        }
        assert_eq!(file_path("file:///C:/a%00b"), None);
        assert_eq!(file_path("https://example.com/a"), None);
    }

    #[test]
    fn times_look_like_the_ones_from_the_reducers() {
        assert_eq!(
            time(Timestamp(1_767_225_600_007)),
            "2026-01-01T00:00:00.007Z"
        );
    }
}
