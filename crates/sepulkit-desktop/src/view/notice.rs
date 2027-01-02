//! The bars above everything else in the window. They say what's in the way of working, and have
//! buttons for what the user can do about it.

use gpui_kit::{
    App, AppContext as _, ClipboardItem, Entity, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, Styled as _, Window,
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    div,
};
use sepulkit_link::{client::NOT_WELCOME, versions::Decision};
use sepulkit_panels::Extensions;
use sepulkit_transcript::safe;

use super::{commands, files::open_address, icon::Icon, look::Look as _, sources::EnterKey};
use crate::{
    host::Host,
    link::Link,
    notice::{Notice, Page, Way, page},
};

/// What a bar is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bar {
    /// A host needs something.
    Host(Notice),
    /// It's about this computer and not about a host. What the user writes could get lost.
    NotSaved(String),
    /// The window shows nothing of extensions. The user wants that, or the app has crashed.
    Safe {
        extensions: Entity<Extensions>,
        has_crashed: bool,
    },
}

impl Bar {
    /// A title, and what else there's to say.
    fn text(&self, host: &Host) -> (String, String) {
        match self {
            Self::Host(notice) => notice.text(host),
            Self::Safe {
                has_crashed: false, ..
            } => (
                "Safe mode is on".into(),
                "This window shows nothing of extensions.".into(),
            ),
            Self::Safe { .. } => (
                "This window shows nothing of extensions".into(),
                "Sepulkit has ended several times without a reason, and one of them may be it."
                    .into(),
            ),
            Self::NotSaved(problem) => {
                let text = format!(
                    "{problem} Your drafts are safe only as long as Sepulkit is open. It goes on \
                     trying."
                );
                (
                    "Sepulkit can't save what you write".into(),
                    safe::message(&text).into_owned(),
                )
            }
        }
    }

    fn color(&self, host: &Host, cx: &App) -> Hsla {
        let theme = cx.theme();
        match self {
            // That's nothing unusual for another device.
            Self::Host(Notice::NoHost(_)) if host.device.is_none() => theme.danger,
            Self::NotSaved(_) => theme.danger,
            Self::Host(notice) if notice.is_urgent() => theme.warning,
            Self::Safe {
                has_crashed: true, ..
            } => theme.warning,
            Self::Host(_) | Self::Safe { .. } => theme.muted_foreground,
        }
    }

    /// A bar over the whole width.
    pub fn show(&self, host: &Host, cx: &App) -> impl IntoElement + use<> {
        let (title, text) = self.text(host);
        let theme = cx.theme();
        let icon = match self {
            Self::Host(
                Notice::Connecting { .. } | Notice::Preparing(_) | Notice::Changing { .. },
            ) => Icon::Clock,
            Self::Host(Notice::NoHost(_)) if host.device.is_some() => Icon::Device,
            Self::Host(Notice::NotPaired) => Icon::Device,
            Self::Host(Notice::NoHost(_)) | Self::NotSaved(_) => Icon::Warning,
            Self::Safe { .. } => Icon::Shield,
            Self::Host(_) => Icon::Person,
        };
        let code = match self {
            Self::Host(Notice::EnterCode { code, .. }) => Some(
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
        let notice = match self {
            Self::Host(notice) => notice,
            Self::NotSaved(_) => return Vec::new(),
            Self::Safe { extensions, .. } => {
                let extensions = extensions.clone();
                let show = Button::new("show-extensions").small().outline();
                let show = show.label("Show them again").on_click(move |_, _, cx| {
                    extensions.update(cx, |extensions, cx| extensions.set_safe(false, cx));
                });
                return vec![show];
            }
        };
        let is_over = matches!(notice, Notice::NoHost(problem) if problem == NOT_WELCOME);
        if is_over || *notice == Notice::NotPaired {
            // Only a new code helps, and that's entered there.
            let devices = Button::new("devices").small().outline().label("Devices…");
            return vec![devices.on_click(commands::run(commands::ShowDevices))];
        }
        let ways = notice.ways(host).into_iter();
        let mut buttons: Vec<Button> = ways.map(|way| button(way, &host.link)).collect();
        let has_offers = host.about.as_ref().is_some_and(|it| !it.offers.is_empty());
        if matches!(notice, Notice::SignedOut(_)) && has_offers && host.can_change() {
            let (host, source) = (host.id.clone(), None);
            let key = Button::new("key").small().outline();
            let key = key.label("Use models of another company…");
            buttons.insert(0, key.on_click(commands::run(EnterKey { host, source })));
        }
        if let (Notice::EnterCode { address, code }, true) = (notice, host.can_change()) {
            let copy = code.clone();
            let copy = Button::new("copy")
                .small()
                .outline()
                .label("Copy")
                .on_click(move |_, _, cx: &mut App| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                });
            buttons.push(copy);
            if let Some(Page { address, name }) = page(address) {
                let code = code.clone();
                let open = Button::new("open").small().primary();
                let open = open.label(format!("Copy and open {name}"));
                buttons.push(open.on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                    open_address(&address, cx);
                }));
            }
        }
        buttons
    }
}

fn button(way: Way, link: &Link) -> Button {
    let button = match way {
        Way::SignIn { plain_text } => match plain_text {
            None => Button::new("sign-in").primary(),
            Some(false) => Button::new("no").outline(),
            Some(true) => Button::new("yes").outline(),
        },
        Way::SignOut => Button::new("cancel").ghost(),
        Way::Decide { decision, .. } => match decision {
            Decision::CallOff => Button::new("not-now").ghost(),
            Decision::Interrupt => Button::new("stop").outline(),
            Decision::Wait => Button::new("wait").primary(),
        },
    };
    let link = link.clone();
    let go = move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
        let link = link.clone();
        let work = async move {
            // It may just have gone on by itself.
            if let Err(problem) = way.go(link).await {
                tracing::warn!("can't do this for the host: {problem}");
            }
        };
        cx.background_spawn(work).detach();
    };
    button.small().label(way.label()).on_click(go)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use sepulkit_link::devices::Rights;
    use serde_json::json;

    use super::*;
    use crate::{
        host::Device,
        key::HostId,
        link::{Connection, Update},
    };

    /// Another device where nobody is signed in, or where somebody is about to.
    fn there(sign_in: &serde_json::Value) -> Host {
        there_with(sign_in, &json!([]))
    }

    fn there_with(sign_in: &serde_json::Value, offers: &serde_json::Value) -> Host {
        let device = Device {
            name: "server".into(),
            rights: Rights::Full,
            seen: None,
            is_paired: true,
            address: None,
        };
        let mut host = Host::there(HostId::nobody(), Link::to_nowhere(), device);
        host.take(Update::Connection(Connection::Connected {
            restarted: false,
        }));
        let about = json!({
            "instance": "018f0000-0000-7000-8000-000000000000", "version": "1", "process": 1,
            "signIn": sign_in, "trustedFolders": [], "offers": offers,
        });
        host.take(Update::About(serde_json::from_value(about).unwrap()));
        host
    }

    fn buttons(host: &Host) -> usize {
        let now = Instant::now() + Duration::from_secs(1);
        Bar::Host(Notice::of(host, now).unwrap())
            .buttons(host)
            .len()
    }

    #[test]
    fn a_bar_has_what_helps() {
        let mut host = there(&json!({ "state": "signedOut", "problem": null }));
        assert_eq!(buttons(&host), 1);
        for (address, expected) in [
            ("https://github.com/login/device", 3),
            // This isn't for a browser.
            ("C:/a.exe", 2),
        ] {
            let waiting = json!({ "state": "waiting", "address": address, "code": "AB" });
            assert_eq!(buttons(&there(&waiting)), expected, "{address}");
        }
        let mut watched =
            there(&json!({ "state": "waiting", "address": "https://x", "code": "AB" }));
        watched.device.as_mut().unwrap().rights = Rights::ViewOnly;
        assert_eq!(buttons(&watched), 0);
        let offers = json!([{
            "id": "one", "name": "One", "about": "models",
            "keys": { "address": "https://example.com", "advice": "Set a limit." },
        }]);
        let mut other = there_with(&json!({ "state": "signedOut", "problem": null }), &offers);
        assert_eq!(buttons(&other), 2);
        other.device.as_mut().unwrap().rights = Rights::ViewOnly;
        assert_eq!(buttons(&other), 0);
        // These two lead to the page about devices.
        host.take(Update::Connection(Connection::NoHost(NOT_WELCOME.into())));
        assert_eq!(buttons(&host), 1);
        host.device.as_mut().unwrap().is_paired = false;
        assert_eq!(buttons(&host), 1);
    }
}
