//! How the app calls hosts and sessions.

use std::sync::Arc;

use ahp_types::common::Uri;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A host. So far, there's only the one on this computer.
///
/// It's saved together with drafts and everything else that belongs to a session, so the name of a
/// host must stay the same.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HostId(Arc<str>);

impl HostId {
    /// The one on this computer.
    pub fn here() -> Self {
        Self("here".into())
    }

    pub fn is_here(&self) -> bool {
        self.name() == "here"
    }

    pub fn name(&self) -> &str {
        &self.0
    }
}

/// A session belongs to a host, and two hosts could use the same name for one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SessionKey {
    pub host: HostId,
    /// Its channel.
    pub session: Uri,
}

impl SessionKey {
    pub fn new(host: &HostId, session: &str) -> Self {
        Self {
            host: host.clone(),
            session: session.to_owned(),
        }
    }

    /// For a session that doesn't exist yet.
    pub fn fresh(host: &HostId) -> Self {
        Self::new(host, &format!("ahp-session:/{}", Uuid::now_v7()))
    }

    /// The name of the session, as `kedge` shows it.
    pub fn id(&self) -> &str {
        id(&self.session)
    }

    /// The chat that every session of Kedge has.
    pub fn chat(&self) -> Uri {
        format!("ahp-chat:/{}", self.id())
    }

    /// For what's saved about it. Whatever a host calls its sessions, nothing in here means
    /// anything to a file system.
    pub fn file_name(&self) -> String {
        let plain = |text: &str| -> String {
            let bytes = text.bytes();
            bytes
                .map(|byte| match byte {
                    b'a'..=b'z' | b'0'..=b'9' | b'-' => char::from(byte).to_string(),
                    other => format!("_{other:02x}"),
                })
                .collect()
        };
        format!("{}.{}", plain(&self.host.0), plain(self.id()))
    }
}

/// The name in the URI of a session or a chat.
pub fn id(uri: &str) -> &str {
    uri.split_once(":/").map_or(uri, |(_, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_has_a_chat_and_a_file() {
        let here = HostId::here();
        let key = SessionKey::new(&here, "ahp-session:/0198c2de-1");
        assert_eq!(key.id(), "0198c2de-1");
        assert_eq!(key.chat(), "ahp-chat:/0198c2de-1");
        assert_eq!(key.file_name(), "here.0198c2de-1");
        let odd = SessionKey::new(&here, r"ahp-session:/..\A/b:é");
        assert_eq!(odd.file_name(), "here._2e_2e_5c_41_2fb_3a_c3_a9");
        assert_ne!(SessionKey::fresh(&here), SessionKey::fresh(&here));
    }
}
