//! What's in the way of working with a host: there's no connection, nobody is signed in, it isn't
//! ready yet, or it's about to change to another version of Sepulkit.

use std::time::Instant;

use sepulkit_link::{
    client::{Failure, NOT_WELCOME},
    extension::SignIn,
    versions::{Decision, VersionChange},
};
use sepulkit_transcript::{
    link::{self, Target},
    safe,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    host::{Host, PATIENCE},
    link::{Connection, Link},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// The host has never answered, or not for a while.
    Connecting {
        is_first: bool,
    },
    NoHost(String),
    /// The user doesn't have this device in their list any more.
    NotPaired,
    SignedOut(Option<String>),
    /// The user has to enter the code at this address.
    EnterCode {
        address: String,
        code: String,
    },
    /// Whether the sign-in may be saved as plain text.
    NoKeyring,
    Preparing(String),
    /// Another version of Sepulkit is ready, but these commands are still running.
    Changing {
        id: Uuid,
        commands: Vec<String>,
        /// It takes long, so the user should decide.
        asks: bool,
    },
}

/// Something that the user can do about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Way {
    /// Starts to sign in, or goes on with it: whether the sign-in may be saved as plain text.
    SignIn { plain_text: Option<bool> },
    /// Doesn't sign in after all.
    SignOut,
    /// What happens to the other version.
    Decide { id: Uuid, decision: Decision },
}

impl Way {
    pub fn label(self) -> &'static str {
        match self {
            Self::SignIn { plain_text } => match plain_text {
                None => "Sign in with GitHub",
                Some(false) => "Don't save it",
                Some(true) => "Save as plain text",
            },
            Self::SignOut => "Cancel",
            Self::Decide { decision, .. } => match decision {
                Decision::CallOff => "Not now",
                Decision::Interrupt => "Stop them and change",
                Decision::Wait => "Keep waiting",
            },
        }
    }

    pub async fn go(self, link: Link) -> Result<(), Failure> {
        match self {
            Self::SignIn { plain_text } => link.sign_in(plain_text).await,
            Self::SignOut => link.sign_out().await,
            Self::Decide { id, decision } => link.decide_change(id, decision).await,
        }
    }
}

/// Where the user enters a code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub address: String,
    /// Whose it is.
    pub name: String,
}

/// `None` if it isn't a page in the web. A host on another device can say anything, and for the
/// system, an address can also be a program or a file on yet another computer.
pub fn page(address: &str) -> Option<Page> {
    const LONGEST_NAME: usize = 40;

    let target = link::target(address)?;
    let Target::Address(address) = &target else {
        return None;
    };
    let place = target.place();
    // The end of a name says whose it is.
    let start = place.char_indices().rev().nth(LONGEST_NAME);
    let name = if place == "github.com" || place.ends_with(".ghe.com") {
        "GitHub".into()
    } else if let Some((start, _)) = start {
        format!("…{}", &place[start..])
    } else {
        place
    };
    let address = address.clone();
    let is_page = address.starts_with("https://");
    is_page.then_some(Page { address, name })
}

impl Notice {
    /// The most important one. It's about a moment, so ask again after [`PATIENCE`].
    pub fn of(host: &Host, now: Instant) -> Option<Self> {
        if host.device.as_ref().is_some_and(|device| !device.is_paired) {
            return Some(Self::NotPaired);
        }
        let is_slow = now.saturating_duration_since(host.since) >= PATIENCE;
        match &host.connection {
            Connection::Starting => return is_slow.then_some(Self::Connecting { is_first: true }),
            Connection::Lost { .. } => {
                return is_slow.then_some(Self::Connecting { is_first: false });
            }
            Connection::NoHost(problem) => return Some(Self::NoHost(problem.clone())),
            Connection::Connected { .. } => {}
        }
        let about = host.about.as_ref()?;
        let waits = host
            .waiting
            .map(|since| now.saturating_duration_since(since));
        let change = about.change.as_ref().and_then(Self::of_change);
        if let Some(change) = change
            && (matches!(change, Self::Changing { asks: true, .. }) || waits >= Some(PATIENCE))
        {
            return Some(change);
        }
        match (&about.sign_in, &about.preparing) {
            (SignIn::Waiting { address, code }, _) => Some(Self::EnterCode {
                address: address.clone(),
                code: safe::title(code),
            }),
            (SignIn::NoKeyring, _) => Some(Self::NoKeyring),
            (_, Some(preparing)) => Some(Self::Preparing(preparing.clone())),
            (SignIn::Unknown | SignIn::SignedIn { .. }, None) => None,
            // Whoever has other models doesn't need GitHub's.
            (SignIn::SignedOut { problem: None }, None) if !about.sources.is_empty() => None,
            (SignIn::SignedOut { problem }, None) => Some(Self::SignedOut(problem.clone())),
        }
    }

    fn of_change(change: &VersionChange) -> Option<Self> {
        let waiting = change.waiting.as_ref()?;
        let commands = waiting.commands.iter();
        Some(Self::Changing {
            id: change.id,
            commands: commands.map(|command| command.title.clone()).collect(),
            asks: waiting.asks,
        })
    }

    /// Whether nothing gets better until somebody does something.
    pub fn is_urgent(&self) -> bool {
        match self {
            Self::NoHost(_)
            | Self::NotPaired
            | Self::SignedOut(_)
            | Self::EnterCode { .. }
            | Self::NoKeyring => true,
            Self::Changing { asks, .. } => *asks,
            Self::Connecting { .. } | Self::Preparing(_) => false,
        }
    }

    /// What the user can do. It's nothing if it gets better by itself, or if they may only watch.
    pub fn ways(&self, host: &Host) -> Vec<Way> {
        if !host.can_change() {
            return Vec::new();
        }
        let sign_in = |plain_text| Way::SignIn { plain_text };
        match self {
            Self::SignedOut(_) => vec![sign_in(None)],
            Self::EnterCode { .. } => vec![Way::SignOut],
            Self::NoKeyring => vec![sign_in(Some(false)), sign_in(Some(true))],
            Self::Changing { id, commands, asks } => {
                let decide = |decision| Way::Decide { id: *id, decision };
                let stop = (!commands.is_empty()).then_some(decide(Decision::Interrupt));
                let wait = asks.then_some(decide(Decision::Wait));
                let not_now = decide(Decision::CallOff);
                [not_now].into_iter().chain(stop).chain(wait).collect()
            }
            Self::Connecting { .. } | Self::NoHost(_) | Self::NotPaired | Self::Preparing(_) => {
                Vec::new()
            }
        }
    }

    /// A title, and what else there's to say. If it's about another device, it says which one.
    pub fn text(&self, host: &Host) -> (String, String) {
        let on = host.on();
        // Whoever only watches doesn't write anything.
        let and_safe = match host.can_change() {
            true => " What you write is safe.",
            false => "",
        };
        let (title, text) = match (self, host.place()) {
            (Self::Connecting { is_first: true }, None) => (
                "Sepulkit is starting its host".into(),
                "Agents work in there. The first start after an update can take a minute.".into(),
            ),
            (Self::Connecting { is_first: false }, None) => (
                "Connecting to the host again".into(),
                "What you write is safe. It's sent as soon as the host is back.".into(),
            ),
            (Self::Connecting { .. }, Some(place)) => (
                format!("Connecting to {place}"),
                format!("Until then, you see what was there the last time.{and_safe}"),
            ),
            (Self::NoHost(problem), None) => (
                "Sepulkit can't reach its host".into(),
                format!("{problem} Sepulkit goes on trying. What you write is safe."),
            ),
            (Self::NoHost(problem), Some(place)) if problem == NOT_WELCOME => {
                (format!("{place} doesn't let you in"), problem.clone())
            }
            (Self::NoHost(problem), Some(place)) => (
                format!("{place} isn't there"),
                format!("{problem} Sepulkit goes on trying.{and_safe}"),
            ),
            (Self::Changing { commands, .. }, _) => {
                let running = match &commands[..] {
                    [] => "The agents finish what they're doing.".to_owned(),
                    [only] => format!("Still running: {only}."),
                    [first, others @ ..] => {
                        format!("Still running: {first}, and {} more.", others.len())
                    }
                };
                (
                    format!("Sepulkit{on} wants to change to another version of itself"),
                    format!("{running} Agents start nothing new before that, and go on after it."),
                )
            }
            (Self::NotPaired, _) => (
                "This session is on another device".into(),
                "It isn't paired with this one any more. What you've written here is still there."
                    .into(),
            ),
            (Self::SignedOut(problem), _) => (
                format!("You aren't signed in{on}"),
                problem.clone().unwrap_or_else(|| {
                    "Sepulkit uses the models of your GitHub Copilot subscription.".into()
                }),
            ),
            (Self::EnterCode { address, .. }, _) => {
                let page = page(address);
                let address = page.as_ref().map_or(address, |page| &page.address);
                (
                    format!("Enter this code to sign in{on}"),
                    format!("Do it at {address}, on this device or any other one."),
                )
            }
            (Self::NoKeyring, place) => (
                format!(
                    "{} has nowhere safe for your sign-in",
                    place.unwrap_or("This computer")
                ),
                "Sepulkit can save it in a file that only you can read, but as plain text.".into(),
            ),
            (Self::Preparing(what), None) => ("Almost ready".into(), what.clone()),
            (Self::Preparing(what), Some(place)) => {
                (format!("{place} is almost ready"), what.clone())
            }
        };
        // Much of it is what the host has said.
        (title, safe::message(&text).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use jiff::Timestamp;
    use sepulkit_link::devices::Rights;
    use serde_json::json;

    use super::*;
    use crate::{host::Device, key::HostId, link::Update};

    fn after(host: &Host, seconds: u64) -> Option<Notice> {
        Notice::of(host, host.since + Duration::from_secs(seconds))
    }

    fn tell(host: &mut Host, sign_in: serde_json::Value, preparing: Option<&str>) {
        let about = json!({
            "instance": "018f0000-0000-7000-8000-000000000000", "version": "1", "process": 1,
            "signIn": sign_in, "trustedFolders": [], "preparing": preparing,
        });
        host.take(Update::About(serde_json::from_value(about).unwrap()));
    }

    #[test]
    fn a_short_interruption_is_no_news() {
        let mut host = Host::new(HostId::here(), Link::to_nowhere());
        assert_eq!(after(&host, 1), None);
        assert_eq!(after(&host, 3), Some(Notice::Connecting { is_first: true }));
        host.take(Update::Connection(Connection::Connected {
            restarted: false,
        }));
        assert_eq!(after(&host, 3), None);
        host.take(Update::Connection(Connection::Lost {
            since: Timestamp::now(),
        }));
        assert_eq!(after(&host, 1), None);
        assert_eq!(
            after(&host, 3),
            Some(Notice::Connecting { is_first: false })
        );
        host.take(Update::Connection(Connection::NoHost(
            "It's broken.".into(),
        )));
        assert_eq!(after(&host, 0), Some(Notice::NoHost("It's broken.".into())));
    }

    #[test]
    fn whatever_is_about_another_device_says_so() {
        let device = Device {
            name: "server".into(),
            rights: Rights::Full,
            seen: None,
            is_paired: true,
            address: None,
        };
        let there = HostId::nobody();
        let mut host = Host::there(there, Link::to_nowhere(), device.clone());
        let title = |host: &Host| after(host, 3).map(|notice| notice.text(host).0);
        let ways = |host: &Host| after(host, 0).unwrap().ways(host).len();
        assert_eq!(title(&host).unwrap(), "Connecting to server");
        host.take(Update::Connection(Connection::NoHost("It's off.".into())));
        assert_eq!(title(&host).unwrap(), "server isn't there");
        host.take(Update::Connection(Connection::NoHost(NOT_WELCOME.into())));
        assert_eq!(title(&host).unwrap(), "server doesn't let you in");
        host.take(Update::Connection(Connection::Connected {
            restarted: false,
        }));
        assert_eq!(title(&host), None);
        tell(
            &mut host,
            json!({ "state": "signedOut", "problem": null }),
            None,
        );
        assert_eq!(title(&host).unwrap(), "You aren't signed in on server");
        assert_eq!(ways(&host), 1);
        host.take(changing(json!({ "commands": [], "asks": true })));
        let expected = "Sepulkit on server wants to change to another version of itself";
        assert_eq!(title(&host).unwrap(), expected);
        assert_eq!(ways(&host), 2);
        host.device.as_mut().unwrap().rights = Rights::ViewOnly;
        assert_eq!(ways(&host), 0);
        host.set_device(Device {
            is_paired: false,
            ..device
        });
        assert_eq!(after(&host, 0), Some(Notice::NotPaired));
    }

    /// The user is waiting for it, and the other one goes by itself.
    #[test]
    fn a_code_comes_before_what_is_being_prepared() {
        let mut host = Host::new(HostId::here(), Link::to_nowhere());
        host.take(Update::Connection(Connection::Connected {
            restarted: false,
        }));
        let waiting =
            json!({ "state": "waiting", "address": "https://example.com", "code": "A-1" });
        for (sign_in, expected) in [
            (json!({ "state": "unknown" }), "Almost ready"),
            (waiting, "Enter this code to sign in"),
        ] {
            tell(&mut host, sign_in, Some("Getting the models."));
            assert_eq!(after(&host, 3).unwrap().text(&host).0, expected);
        }
    }

    #[test]
    fn whoever_has_other_models_does_not_have_to_sign_in() {
        let mut host = Host::new(HostId::here(), Link::to_nowhere());
        host.take(Update::Connection(Connection::Connected {
            restarted: false,
        }));
        let other = json!([{ "id": "other", "name": "Another company" }]);
        for (sources, problem, is_in_the_way) in [
            (json!([]), None, true),
            (other.clone(), None, false),
            // They do want it, and it has worked before.
            (other, Some("It has run out."), true),
        ] {
            let about = json!({
                "instance": Uuid::nil(), "version": "1", "process": 1, "trustedFolders": [],
                "signIn": { "state": "signedOut", "problem": problem }, "sources": sources,
            });
            host.take(Update::About(serde_json::from_value(about).unwrap()));
            let expected = is_in_the_way.then(|| Notice::SignedOut(problem.map(str::to_owned)));
            assert_eq!(after(&host, 3), expected);
        }
    }

    /// Another version is there, or it's still being checked.
    fn changing(waiting: serde_json::Value) -> Update {
        let about = json!({
            "instance": Uuid::nil(), "version": "1", "process": 1, "trustedFolders": [],
            "signIn": { "state": "signedIn", "account": "me", "through": null },
            "change": { "id": Uuid::nil(), "to": "next", "waiting": waiting },
        });
        Update::About(serde_json::from_value(about).unwrap())
    }

    #[test]
    fn another_version_only_disturbs_if_it_takes_long() {
        let mut host = Host::new(HostId::here(), Link::to_nowhere());
        host.take(Update::Connection(Connection::Connected {
            restarted: false,
        }));
        let mut tell = |waiting: serde_json::Value| {
            host.take(changing(waiting));
            [0, 3].map(|seconds| after(&host, seconds))
        };
        // It's still being checked.
        assert_eq!(tell(json!(null)), [None, None]);
        let commands = json!([{ "session": "ahp-session:/a", "title": "Build" }]);
        let changing = |asks| {
            Some(Notice::Changing {
                id: Uuid::nil(),
                commands: vec!["Build".into()],
                asks,
            })
        };
        let quiet = json!({ "commands": commands });
        assert_eq!(tell(quiet), [None, changing(false)]);
        let loud = json!({ "commands": commands, "asks": true });
        assert_eq!(tell(loud), [changing(true), changing(true)]);
        assert_eq!(tell(json!(null)), [None, None]);
    }

    /// Another device can say anything.
    #[test]
    fn only_a_page_in_the_web_opens_for_a_code() {
        for (address, expected) in [
            ("https://github.com/login/device", Some("GitHub")),
            ("https://octo.ghe.com/login/device", Some("GitHub")),
            ("https://example.com/login", Some("example.com")),
            ("https://github.com@example.com/", Some("example.com")),
            ("https://notghe.com/", Some("notghe.com")),
            ("http://github.com/login/device", None),
            ("mailto:me@example.com", None),
            ("file:///C:/a.exe", None),
            (r"C:\a.exe", None),
            (r"\\server\share\a.exe", None),
            ("some-program:a", None),
            ("", None),
        ] {
            assert_eq!(
                page(address).map(|page| page.name).as_deref(),
                expected,
                "{address}"
            );
        }
        let long = format!("https://github.com.{}.example.com/", "a".repeat(60));
        let name = page(&long).unwrap().name;
        assert!(name.ends_with("example.com"), "{name}");

        let mut host = Host::new(HostId::here(), Link::to_nowhere());
        host.take(Update::Connection(Connection::Connected {
            restarted: false,
        }));
        for (address, shown) in [
            (
                "https://github.com/login/device",
                "https://github.com/login/device",
            ),
            ("https://me@example.com", "https://example.com/"),
            ("C:/a\u{202E}\nb", "C:/a[U+202E]\nb"),
        ] {
            let waiting = json!({ "state": "waiting", "address": address, "code": "AB" });
            tell(&mut host, waiting, None);
            let text = after(&host, 0).unwrap().text(&host).1;
            assert!(text.contains(shown), "{text}");
        }
    }

    #[test]
    fn the_way_to_a_sign_in_has_its_steps() {
        let mut host = Host::new(HostId::here(), Link::to_nowhere());
        host.take(Update::Connection(Connection::Connected {
            restarted: false,
        }));
        tell(&mut host, json!({ "state": "unknown" }), None);
        assert_eq!(after(&host, 9), None);
        tell(
            &mut host,
            json!({ "state": "signedOut", "problem": null }),
            Some("Loading"),
        );
        assert_eq!(after(&host, 0), Some(Notice::Preparing("Loading".into())));
        tell(
            &mut host,
            json!({ "state": "signedOut", "problem": null }),
            None,
        );
        assert_eq!(after(&host, 0), Some(Notice::SignedOut(None)));
        let waiting = json!({ "state": "waiting", "address": "https://x", "code": "AB" });
        tell(&mut host, waiting, None);
        let (address, code) = ("https://x".into(), "AB".into());
        assert_eq!(after(&host, 0), Some(Notice::EnterCode { address, code }));
        let done = json!({ "state": "signedIn", "account": "me", "through": null });
        tell(&mut host, done, None);
        assert_eq!(after(&host, 0), None);
    }
}
