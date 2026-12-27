//! What things are called in AHP: channels, sessions, prompts and files.

use ahp_types::common::ROOT_RESOURCE_URI;
use kedge_core::{
    id::{PromptId, SessionId},
    time::Timestamp,
};
use kedge_link::{devices, extension};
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
    Devices,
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
        } else if uri == devices::DEVICES {
            Some(Self::Devices)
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
    fn times_look_like_the_ones_from_the_reducers() {
        assert_eq!(
            time(Timestamp(1_767_225_600_007)),
            "2026-01-01T00:00:00.007Z"
        );
    }
}
