//! What things are called in AHP: channels, sessions, prompts and files.

use ahp_types::common::ROOT_RESOURCE_URI;
use sepulkit_core::{
    id::{PromptId, SessionId},
    time::Timestamp,
};
use sepulkit_link::{
    attention,
    automations::{AUTOMATION, AUTOMATIONS, RUN},
    devices, extension,
    extensions::{EXTENSIONS, Panel},
};
use uuid::Uuid;

use crate::content::Talk;

const SESSION: &str = "ahp-session:/";
const CHAT: &str = "ahp-chat:/";

/// Between the name of a session and the ID of one of its branches. No session may have this in its
/// name.
const BRANCH: &str = "/x-sepulkit-branch/";

/// For IDs made from names. Never change it, or saved sessions get other names.
const NAMESPACE: Uuid = Uuid::from_u128(0x6b65_6467_6500_4e61_ad65_7300_0000_0001);

/// Nobody needs longer names, and they're saved.
const LONGEST_NAME: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel<'a> {
    Root,
    Host,
    Attention,
    Devices,
    /// A session with this name.
    Session(&'a str),
    /// The chat with the agent of the session with this name. Every session has exactly one.
    Chat(&'a str),
    /// Another chat of this session. It can only be read, for example what a sub-agent did.
    Branch(&'a str, SessionId),
    /// The list of all extensions.
    Extensions,
    Panel(Panel<'a>),
    /// The list of all automations.
    Automations,
    /// A run of one.
    Run(Uuid),
}

impl<'a> Channel<'a> {
    pub fn parse(uri: &'a str) -> Option<Self> {
        let is_fine =
            |name: &&str| !name.is_empty() && name.len() <= LONGEST_NAME && !name.contains(BRANCH);
        if uri == ROOT_RESOURCE_URI {
            Some(Self::Root)
        } else if uri == extension::HOST {
            Some(Self::Host)
        } else if uri == attention::ATTENTION {
            Some(Self::Attention)
        } else if uri == devices::DEVICES {
            Some(Self::Devices)
        } else if uri == EXTENSIONS {
            Some(Self::Extensions)
        } else if uri == AUTOMATIONS {
            Some(Self::Automations)
        } else if let Some(run) = uri.strip_prefix(RUN) {
            let id = Uuid::try_parse(run).ok()?;
            (id.to_string() == run).then_some(Self::Run(id))
        } else if let Some(panel) = Panel::parse(uri) {
            let names = [panel.extension, panel.panel, panel.session];
            names.iter().all(is_fine).then_some(Self::Panel(panel))
        } else if let Some(name) = uri.strip_prefix(SESSION) {
            Some(name).filter(is_fine).map(Self::Session)
        } else {
            let name = uri.strip_prefix(CHAT)?;
            match name.split_once(BRANCH) {
                Some((name, branch)) => {
                    let id = Uuid::try_parse(branch).ok()?;
                    let is_fine = is_fine(&name) && id.to_string() == branch;
                    is_fine.then_some(Self::Branch(name, SessionId(id)))
                }
                None => Some(name).filter(is_fine).map(Self::Chat),
            }
        }
    }
}

/// The conversation that a chat shows. `None` if it's another channel.
pub fn talk(chat: &str) -> Option<Talk> {
    match Channel::parse(chat)? {
        Channel::Chat(name) => Some(session_id(name).into()),
        Channel::Branch(name, branch) => Some(Talk {
            session: session_id(name),
            branch: Some(branch),
        }),
        Channel::Root
        | Channel::Host
        | Channel::Attention
        | Channel::Devices
        | Channel::Session(_)
        | Channel::Extensions
        | Channel::Panel(_)
        | Channel::Automations
        | Channel::Run(_) => None,
    }
}

/// The name that a client has given to an automation. AHP allows any text here, too.
pub fn automation_id(uri: &str) -> Option<&str> {
    let is_fine = |id: &&str| !id.is_empty() && id.len() <= LONGEST_NAME;
    uri.strip_prefix(AUTOMATION).filter(is_fine)
}

pub fn automation_uri(id: &str) -> String {
    format!("{AUTOMATION}{id}")
}

pub fn run_uri(run: Uuid) -> String {
    format!("{RUN}{run}")
}

pub fn session_uri(name: &str) -> String {
    format!("{SESSION}{name}")
}

pub fn chat_uri(name: &str) -> String {
    format!("{CHAT}{name}")
}

pub fn branch_uri(name: &str, branch: SessionId) -> String {
    format!("{}{branch}", branches_of(name))
}

/// What the chats of all branches of a session start with.
pub fn branches_of(name: &str) -> String {
    format!("{CHAT}{name}{BRANCH}")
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
        assert_eq!(Channel::parse("ahp-chat:/a/b"), Some(Channel::Chat("a/b")));
        let branch = SessionId::new();
        assert_eq!(
            Channel::parse(&branch_uri("a/b", branch)),
            Some(Channel::Branch("a/b", branch))
        );
        // Otherwise nobody could tell whose chat it is.
        for uri in [
            format!("ahp-session:/a/x-sepulkit-branch/{branch}"),
            "ahp-chat:/a/x-sepulkit-branch/b".into(),
            format!("ahp-chat://x-sepulkit-branch/{branch}"),
        ] {
            assert_eq!(Channel::parse(&uri), None, "{uri}");
        }
        assert_eq!(Channel::parse("ahp-session:/"), None);
        assert_eq!(Channel::parse("ahp-terminal:/1"), None);
        // Whoever only wants to fill up the memory would choose long ones.
        let long = "a".repeat(LONGEST_NAME + 1);
        for uri in [
            format!("ahp-session:/{long}"),
            format!("ahp-chat:/{long}"),
            format!("ahp-chat:/{long}/x-sepulkit-branch/{branch}"),
            format!("x-sepulkit-panel:/todo/{long}/1"),
            format!("x-sepulkit-panel:/todo/list/{long}"),
            format!("x-sepulkit-panel:/{long}/list/1"),
        ] {
            assert_eq!(Channel::parse(&uri), None, "{}", &uri[..30]);
        }
    }

    #[test]
    fn times_look_like_the_ones_from_the_reducers() {
        assert_eq!(
            time(Timestamp(1_767_225_600_007)),
            "2026-01-01T00:00:00.007Z"
        );
    }
}
