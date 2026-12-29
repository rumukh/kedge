//! What the user has to know about a host, and what to do about it: there's no connection, nobody
//! is signed in, it isn't ready yet, or it's about to change to another version of Sepulkit.

use std::time::Instant;

use gpui_kit::{
    App, AppContext as _, ClipboardItem, Entity, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, Styled as _, Window,
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    div,
};
use sepulkit_link::{
    client::NOT_WELCOME,
    extension::SignIn,
    versions::{Decision, VersionChange},
};
use sepulkit_panels::Extensions;
use uuid::Uuid;

use super::{commands, files::open_address, icon::Icon, look::Look as _};
use crate::{
    host::{Host, PATIENCE},
    link::Connection,
};

/// What's in the way of working with a host.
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
    /// It's about this computer and not about a host. What the user writes could get lost.
    NotSaved(String),
    /// The window shows nothing of extensions. The user wants that, or the app has crashed.
    Safe {
        extensions: Entity<Extensions>,
        has_crashed: bool,
    },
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

    /// A title, and what else there's to say. If it's about another device, it says which one.
    fn text(&self, host: &Host) -> (String, String) {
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
            (Self::EnterCode { address, .. }, _) => (
                format!("Enter this code to sign in{on}"),
                format!("Do it at {address}, on this device or any other one."),
            ),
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
            (
                Self::Safe {
                    has_crashed: false, ..
                },
                _,
            ) => (
                "Safe mode is on".into(),
                "This window shows nothing of extensions.".into(),
            ),
            (Self::Safe { .. }, _) => (
                "This window shows nothing of extensions".into(),
                "Sepulkit has ended several times without a reason, and one of them may be it."
                    .into(),
            ),
            (Self::NotSaved(problem), _) => (
                "Sepulkit can't save what you write".into(),
                format!(
                    "{problem} Your drafts are safe only as long as Sepulkit is open. It goes on \
                     trying."
                ),
            ),
        };
        (title, text)
    }

    fn color(&self, host: &Host, cx: &App) -> Hsla {
        match self {
            // That's nothing unusual for another device.
            Self::NoHost(_) if host.device.is_some() => cx.theme().warning,
            Self::NoHost(_) | Self::NotSaved(_) => cx.theme().danger,
            Self::SignedOut(_)
            | Self::EnterCode { .. }
            | Self::NoKeyring
            | Self::NotPaired
            | Self::Changing { asks: true, .. } => cx.theme().warning,
            Self::Connecting { .. } | Self::Preparing(_) | Self::Changing { .. } => {
                cx.theme().muted_foreground
            }
            Self::Safe { has_crashed, .. } => match has_crashed {
                true => cx.theme().warning,
                false => cx.theme().muted_foreground,
            },
        }
    }

    /// A bar over the whole width.
    pub fn show(&self, host: &Host, cx: &App) -> impl IntoElement + use<> {
        let (title, text) = self.text(host);
        let theme = cx.theme();
        let icon = match self {
            Self::Connecting { .. } | Self::Preparing(_) | Self::Changing { .. } => Icon::Clock,
            Self::NoHost(_) if host.device.is_some() => Icon::Device,
            Self::NotPaired => Icon::Device,
            Self::NoHost(_) | Self::NotSaved(_) => Icon::Warning,
            Self::Safe { .. } => Icon::Shield,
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
        // There can be one for this computer and one for another device.
        div()
            .id(SharedString::from(host.id.name().to_owned()))
            .w_full()
            .flex_none()
            .px(cx.space(1.1))
            .py(cx.space(0.65))
            .flex()
            // In a narrow window, the buttons go below the text.
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(cx.space(0.8))
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.muted)
            .debug_selector(|| "notice".into())
            .child(icon.show(cx.space(1.3), self.color(host, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w(cx.space(14.0))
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
        let is_over = matches!(self, Self::NoHost(problem) if problem == NOT_WELCOME);
        if is_over || *self == Self::NotPaired {
            // Only a new code helps, and that's entered there.
            let devices = Button::new("devices").small().outline().label("Devices…");
            return vec![devices.on_click(commands::run(commands::ShowDevices))];
        }
        if !host.can_change() {
            return Vec::new();
        }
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
                            open_address(&address, cx);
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
            Self::Safe { extensions, .. } => {
                let extensions = extensions.clone();
                vec![
                    button("show-extensions", "Show them again")
                        .outline()
                        .on_click(move |_, _, cx| {
                            extensions.update(cx, |extensions, cx| extensions.set_safe(false, cx));
                        }),
                ]
            }
            // Everything else gets better by itself.
            Self::Connecting { .. }
            | Self::NoHost(_)
            | Self::NotPaired
            | Self::Preparing(_)
            | Self::NotSaved(_) => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use jiff::Timestamp;
    use sepulkit_link::devices::Rights;
    use serde_json::json;

    use super::*;
    use crate::{
        host::Device,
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
        assert_eq!(title(&host).unwrap(), "Connecting to server");
        host.take(Update::Connection(Connection::NoHost("It's off.".into())));
        assert_eq!(title(&host).unwrap(), "server isn't there");
        host.take(Update::Connection(Connection::NoHost(NOT_WELCOME.into())));
        assert_eq!(title(&host).unwrap(), "server doesn't let you in");
        assert_eq!(after(&host, 3).unwrap().buttons(&host).len(), 1);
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
        assert_eq!(after(&host, 0).unwrap().buttons(&host).len(), 1);
        host.take(changing(json!({ "commands": [], "asks": true })));
        let expected = "Sepulkit on server wants to change to another version of itself";
        assert_eq!(title(&host).unwrap(), expected);
        assert_eq!(after(&host, 0).unwrap().buttons(&host).len(), 2);
        host.device.as_mut().unwrap().rights = Rights::ViewOnly;
        assert_eq!(after(&host, 0).unwrap().buttons(&host).len(), 0);
        host.set_device(Device {
            is_paired: false,
            ..device
        });
        assert_eq!(after(&host, 0), Some(Notice::NotPaired));
        assert_eq!(after(&host, 0).unwrap().buttons(&host).len(), 1);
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
