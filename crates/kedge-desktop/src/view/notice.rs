//! What the user has to know about a host, and what to do about it: there's no connection, nobody
//! is signed in, it isn't ready yet, or it's about to change to another version of Kedge.

use std::time::{Duration, Instant};

use gpui_kit::{
    App, AppContext as _, ClipboardItem, Div, FontWeight, Hsla, InteractiveElement as _,
    ParentElement as _, SharedString, Styled as _, Window,
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    div,
};
use kedge_link::{
    extension::SignIn,
    versions::{Decision, VersionChange},
};
use uuid::Uuid;

use super::{icon::Icon, look::Look as _};
use crate::{host::Host, link::Connection};

/// A host that was restarted is back within this time. Nobody has to know.
pub const PATIENCE: Duration = Duration::from_secs(2);

/// What's in the way of working with a host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// The host has never answered, or not for a while.
    Connecting {
        is_first: bool,
    },
    NoHost(String),
    SignedOut(Option<String>),
    /// The user has to enter the code at this address.
    EnterCode {
        address: String,
        code: String,
    },
    /// Whether the sign-in may be saved as plain text.
    NoKeyring,
    Preparing(String),
    /// Another version of Kedge is ready, but these commands are still running.
    Changing {
        id: Uuid,
        commands: Vec<String>,
        /// It takes long, so the user should decide.
        asks: bool,
    },
    /// It's about this computer and not about a host. What the user writes could get lost.
    NotSaved(String),
}

impl Notice {
    /// The most important one. It's about a moment, so ask again after [`PATIENCE`].
    pub fn of(host: &Host, now: Instant) -> Option<Self> {
        let is_slow = now.saturating_duration_since(host.since) >= PATIENCE;
        match &host.connection {
            Connection::Starting => return is_slow.then_some(Self::Connecting { is_first: true }),
            Connection::Lost => return is_slow.then_some(Self::Connecting { is_first: false }),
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
        if let Some(preparing) = &about.preparing {
            return Some(Self::Preparing(preparing.clone()));
        }
        match &about.sign_in {
            SignIn::Unknown | SignIn::SignedIn { .. } => None,
            SignIn::SignedOut { problem } => Some(Self::SignedOut(problem.clone())),
            SignIn::Waiting { address, code } => Some(Self::EnterCode {
                address: address.clone(),
                code: code.clone(),
            }),
            SignIn::NoKeyring => Some(Self::NoKeyring),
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

    fn text(&self) -> (&'static str, SharedString) {
        match self {
            Self::Connecting { is_first: true } => (
                "Kedge is starting its host",
                "Agents work in there. The first start after an update can take a minute.".into(),
            ),
            Self::Connecting { is_first: false } => (
                "Connecting to the host again",
                "What you write is safe. It's sent as soon as the host is back.".into(),
            ),
            Self::NoHost(problem) => (
                "Kedge can't reach its host",
                format!("{problem} Kedge goes on trying. What you write is safe.").into(),
            ),
            Self::SignedOut(None) => (
                "You aren't signed in",
                "Kedge uses the models of your GitHub Copilot subscription.".into(),
            ),
            Self::SignedOut(Some(problem)) => ("You aren't signed in", problem.clone().into()),
            Self::EnterCode { address, .. } => (
                "Enter this code to sign in",
                format!("Do it at {address}, on this device or any other one.").into(),
            ),
            Self::NoKeyring => (
                "This computer has nowhere safe for your sign-in",
                "Kedge can save it in a file that only you can read, but as plain text.".into(),
            ),
            Self::Preparing(what) => ("Almost ready", what.clone().into()),
            Self::Changing { commands, .. } => {
                let running = match &commands[..] {
                    [] => "The agents finish what they're doing.".to_owned(),
                    [only] => format!("Still running: {only}."),
                    [first, others @ ..] => {
                        format!("Still running: {first}, and {} more.", others.len())
                    }
                };
                (
                    "Kedge wants to change to another version of itself",
                    format!("{running} Agents start nothing new before that, and go on after it.")
                        .into(),
                )
            }
            Self::NotSaved(problem) => (
                "Kedge can't save what you write",
                format!("{problem} Your drafts are safe only as long as Kedge is open. It goes on trying.")
                    .into(),
            ),
        }
    }

    fn color(&self, cx: &App) -> Hsla {
        match self {
            Self::NoHost(_) | Self::NotSaved(_) => cx.theme().danger,
            Self::SignedOut(_)
            | Self::EnterCode { .. }
            | Self::NoKeyring
            | Self::Changing { asks: true, .. } => cx.theme().warning,
            Self::Connecting { .. } | Self::Preparing(_) | Self::Changing { .. } => {
                cx.theme().muted_foreground
            }
        }
    }

    /// A bar over the whole width.
    pub fn show(&self, host: &Host, cx: &App) -> Div {
        let (title, text) = self.text();
        let theme = cx.theme();
        let icon = match self {
            Self::Connecting { .. } | Self::Preparing(_) | Self::Changing { .. } => Icon::Clock,
            Self::NoHost(_) | Self::NotSaved(_) => Icon::Warning,
            _ => Icon::Person,
        };
        let code = match self {
            Self::EnterCode { code, .. } => Some(
                div()
                    .flex_none()
                    .px(cx.space(0.8))
                    .py(cx.space(0.3))
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .font_family(theme.mono_font_family.clone())
                    .text_size(cx.space(1.3))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(code.clone()),
            ),
            _ => None,
        };
        div()
            .w_full()
            .flex_none()
            .px(cx.space(1.1))
            .py(cx.space(0.65))
            .flex()
            .items_center()
            .gap(cx.space(0.8))
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.muted)
            .debug_selector(|| "notice".into())
            .child(icon.show(cx.space(1.3), self.color(cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(FontWeight::MEDIUM).child(title))
                    .child(
                        div()
                            .text_size(cx.small())
                            .text_color(cx.quiet())
                            .child(text),
                    ),
            )
            .children(code)
            .children(self.buttons(host))
    }

    fn buttons(&self, host: &Host) -> Vec<Button> {
        let link = host.link.clone();
        let sign_in = |plain_text: Option<bool>| {
            let link = link.clone();
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                let link = link.clone();
                let begin = async move {
                    if let Err(problem) = link.sign_in(plain_text).await {
                        tracing::warn!("can't sign in: {problem}");
                    }
                };
                cx.background_spawn(begin).detach();
            }
        };
        let cancel = {
            let link = link.clone();
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                let link = link.clone();
                let end = async move { drop(link.sign_out().await) };
                cx.background_spawn(end).detach();
            }
        };
        let button = |id: &'static str, label: &'static str| Button::new(id).small().label(label);
        match self {
            Self::NoHost(_) => vec![
                button("try", "Try again")
                    .outline()
                    .on_click(move |_, _, _| link.try_again()),
            ],
            Self::SignedOut(_) => vec![
                button("sign-in", "Sign in with GitHub")
                    .primary()
                    .on_click(sign_in(None)),
            ],
            Self::EnterCode { address, code } => {
                let (address, code) = (address.clone(), code.clone());
                let copy = {
                    let code = code.clone();
                    move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                        cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                    }
                };
                vec![
                    button("cancel", "Cancel").ghost().on_click(cancel),
                    button("copy", "Copy").outline().on_click(copy),
                    button("open", "Copy and open GitHub")
                        .primary()
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                            cx.open_url(&address);
                        }),
                ]
            }
            Self::NoKeyring => vec![
                button("no", "Don't save it")
                    .outline()
                    .on_click(sign_in(Some(false))),
                button("yes", "Save as plain text")
                    .outline()
                    .on_click(sign_in(Some(true))),
            ],
            Self::Changing { id, commands, asks } => {
                let decide = |decision: Decision| {
                    let (link, id) = (link.clone(), *id);
                    move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                        let link = link.clone();
                        let decide = async move {
                            // It may just have gone on by itself.
                            if let Err(problem) = link.decide_change(id, decision).await {
                                tracing::warn!("can't decide about the version: {problem}");
                            }
                        };
                        cx.background_spawn(decide).detach();
                    }
                };
                let not_now = button("not-now", "Not now").ghost();
                let stop = button("stop", "Stop them and change").outline();
                let wait = button("wait", "Keep waiting").primary();
                let not_now = not_now.on_click(decide(Decision::CallOff));
                let stop = stop.on_click(decide(Decision::Interrupt));
                let wait = wait.on_click(decide(Decision::Wait));
                let stop = (!commands.is_empty()).then_some(stop);
                let wait = asks.then_some(wait);
                [not_now].into_iter().chain(stop).chain(wait).collect()
            }
            Self::Connecting { .. } | Self::Preparing(_) | Self::NotSaved(_) => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{
        key::HostId,
        link::{Link, Update},
    };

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
        host.take(Update::Connection(Connection::Lost));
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
    fn another_version_only_disturbs_if_it_takes_long() {
        let mut host = Host::new(HostId::here(), Link::to_nowhere());
        host.take(Update::Connection(Connection::Connected {
            restarted: false,
        }));
        let mut tell = |waiting: serde_json::Value| {
            let about = json!({
                "instance": Uuid::nil(), "version": "1", "process": 1, "trustedFolders": [],
                "signIn": { "state": "signedIn", "account": "me", "through": null },
                "change": { "id": Uuid::nil(), "to": "next", "waiting": waiting },
            });
            host.take(Update::About(serde_json::from_value(about).unwrap()));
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
