//! How often the agent asks, and the menu below the prompt that changes it.

use super::Pane;
use crate::{
    automations,
    host::{self, Host, Said},
    view::{
        icon::Icon,
        look::{Look as _, explain},
    },
    work::as_wanted,
};
use gpui_kit::{
    Anchor, AnyElement, App, Context, Div, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    base::TestSupportExt as _,
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        menu::{DropdownMenu as _, PopupMenuItem},
    },
    div,
};
use sepulkit_link::extension::SessionExtra;
use sepulkit_transcript::view::Scope;
use tokio::sync::oneshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asks {
    /// Before every change. Or, if commands are locked in, before something leaves the lock.
    Often {
        is_locked: bool,
    },
    /// Before what can't be undone, because the user trusts the folder.
    Seldom,
    Never,
}

impl Asks {
    /// Nothing before the host has said how it is.
    fn of(host: &Host, session: &str) -> Option<Self> {
        let extra = host::extra(host.session(session)?);
        if host.allows_all_in(&extra) {
            return Some(Self::Never);
        }
        extra.trusted.map(|is_trusted| match is_trusted {
            true => Self::Seldom,
            false => Self::often(host, &extra),
        })
    }

    /// As long as the user trusts the folder, nobody knows for sure what it's like if they don't.
    fn often(host: &Host, extra: &SessionExtra) -> Self {
        let is_locked = match extra.trusted {
            Some(false) => extra.locked,
            _ => host.locks_strangers(),
        };
        Self::Often { is_locked }
    }

    /// For the line below the prompt, where there's little room.
    fn label(self, host: &Host, scope: Scope) -> (Icon, &'static str) {
        match self {
            Self::Often { is_locked: true } => (Icon::Shield, "Locked in"),
            Self::Often { is_locked: false } => (Icon::ShieldOff, "Asks before changes"),
            Self::Seldom => (Icon::Shield, "Trusted"),
            Self::Never => (Icon::Warning, name_of_all(host, scope)),
        }
    }

    /// For the menu: what it's called there, and what it means.
    fn describe(self, host: &Host, scope: Scope) -> (&'static str, String) {
        let on = host.on();
        // Both also take back that everything is allowed, and that's for all runs, too.
        let since_when = match scope {
            Scope::AllRuns => ", now and in all later runs",
            Scope::Session | Scope::Run => "",
        };
        match self {
            Self::Often { is_locked: true } => (
                "Locked in",
                format!(
                    "You don't trust this folder{on}, so its commands can only change that, and can't \
                     open your other files. Whatever needs more asks you{since_when}."
                ),
            ),
            Self::Often { is_locked: false } => (
                "Asks before changes",
                format!("Every change and every command{on} needs your yes{since_when}."),
            ),
            Self::Seldom => (
                "Asks before what can't be undone",
                format!(
                    "You trust this folder{on}, so the agent works in it by itself{since_when}."
                ),
            ),
            Self::Never => {
                let what = match host.allows_all() {
                    true => format!("That's on for all sessions{on}, see the settings."),
                    false => describe_all(scope).to_owned(),
                };
                (name_of_all(host, scope), what)
            }
        }
    }
}

fn describe_all(scope: Scope) -> &'static str {
    match scope {
        Scope::Session => "Nothing asks any more, also before what can't be undone.",
        Scope::Run => "Nothing in it asks any more, also before what can't be undone.",
        Scope::AllRuns => {
            "Nothing asks any more in any run of this automation, now and later, also before what \
             can't be undone."
        }
    }
}

/// If everything is allowed in all sessions, nobody has to know for what else it counts.
fn name_of_all(host: &Host, scope: Scope) -> &'static str {
    match scope {
        Scope::Run if !host.allows_all() => "Allow all in this run",
        Scope::AllRuns if !host.allows_all() => "Allow all in all runs",
        _ => "Allow all",
    }
}

impl Pane {
    /// For what it counts if the user allows everything here. Nobody should think that the next run doesn't ask
    /// either if it does.
    pub fn scope(&self, cx: &App) -> Scope {
        if self.extra(cx).for_all_runs {
            return Scope::AllRuns;
        }
        let session = self.host(cx).sessions.get(&self.key.session);
        match session.is_some_and(|session| session.automation.is_some()) {
            true => Scope::Run,
            false => Scope::Session,
        }
    }

    /// How often the agent asks here. Whoever may change that gets a menu.
    pub(super) fn asks(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let host = self.host(cx);
        if self.start.is_some() {
            // The session isn't there yet, so it can't have a choice of its own.
            let text = "Agents do everything at once, in all sessions. You can switch that off in the \
                        settings.";
            let line = line(Asks::Never, host, Scope::Session, cx);
            let line = line.id("allows-all").tooltip(explain(text));
            let line = line.test_support();
            return host.allows_all().then(|| line.into_any_element());
        }
        let asks = Asks::of(host, &self.key.session)?;
        Some(match host.can_change() {
            true => self.asks_button(asks, cx).into_any_element(),
            false => {
                let id = match asks {
                    Asks::Never => "allows-all",
                    Asks::Often { .. } | Asks::Seldom => "asks",
                };
                let line = line(asks, host, self.scope(cx), cx);
                line.id(id).test_support().into_any_element()
            }
        })
    }

    fn asks_button(&self, now: Asks, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (host, scope) = (self.host(cx), self.scope(cx));
        let often = Asks::often(host, &self.extra(cx));
        let mut choices = vec![often, Asks::Seldom, Asks::Never];
        choices.retain(|choice| *choice != Asks::Never || host.can_allow_all());
        let choices: Vec<_> = choices
            .into_iter()
            .map(|choice| (choice, choice.describe(host, scope)))
            .collect();
        let (icon, label) = now.label(host, scope);
        let button = Button::new("trust").ghost().xsmall();
        let button = match now {
            Asks::Never => button
                .accessibility_label(label)
                .child(line(now, host, scope, cx).px_0()),
            Asks::Often { .. } | Asks::Seldom => button.icon(icon.in_button()).label(label),
        };
        let this = cx.entity().downgrade();
        // If it was above the button, a double click would choose something.
        button.dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
            choices.iter().fold(menu, |menu, (choice, (name, about))| {
                let (this, choice) = (this.clone(), *choice);
                let (name, about) = (*name, SharedString::from(about.clone()));
                let item = PopupMenuItem::element({
                    let about = about.clone();
                    move |_: &mut Window, cx: &mut App| {
                        let about = div()
                            .text_size(cx.smaller())
                            .text_color(cx.quiet())
                            .child(about.clone());
                        div()
                            .w(cx.space(23.0))
                            .py(cx.space(0.35))
                            .child(div().font_weight(FontWeight::MEDIUM).child(name))
                            .child(about)
                    }
                });
                let item = item
                    .accessibility_label(format!("{name}. {about}"))
                    .checked(choice == now)
                    .on_click(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| this.choose_asks(choice, scope, cx));
                    });
                menu.item(item)
            })
        })
    }

    /// Whether the folder is trusted counts for all sessions in it, and the rest only for this one, or for all
    /// runs of its automation. The menu has told the user for which, and that may be different by now.
    fn choose_asks(&mut self, asks: Asks, scope: Scope, cx: &mut Context<Self>) {
        let extra = self.extra(cx);
        let is_trusted = match asks {
            Asks::Often { .. } => Some(false),
            Asks::Seldom => Some(true),
            Asks::Never => None,
        };
        let is_trusted = is_trusted.filter(|it| extra.trusted != Some(*it));
        let trust = self.folder(cx).zip(is_trusted);
        let allows_all = asks == Asks::Never;
        let changes_all = self.host(cx).allows_all_in(&extra) != allows_all;
        let said = self.own_choice(allows_all, scope, cx);
        let (link, session) = (self.host(cx).link.clone(), self.key.session.clone());
        let (sender, trusted) = oneshot::channel();
        if let Some((folder, is_trusted)) = trust {
            let link = link.clone();
            let work = async move {
                let done = link.trust(&folder, is_trusted).await;
                let _ = sender.send(());
                as_wanted(done)
            };
            self.try_to(work, cx);
        }
        if changes_all {
            let work = async move {
                // Before anything can ask again, it has to be clear what for. But if trust doesn't get
                // there, that's no reason to go on without questions.
                let _ = trusted.await;
                link.allow_all(&session, allows_all, said).await
            };
            self.try_to(work, cx);
        }
    }

    pub(super) fn trust(&mut self, is_trusted: bool, cx: &mut Context<Self>) {
        let Some(folder) = self.folder(cx) else {
            return;
        };
        let link = self.host(cx).link.clone();
        let work = async move { as_wanted(link.trust(&folder, is_trusted).await) };
        self.try_to(work, cx);
    }

    /// Does what "Allow all" does in the question on the screen, and only if a click would count. If
    /// nothing is asked here, it only counts from now on.
    pub fn answer_all(&mut self, window: &Window, cx: &mut Context<Self>) {
        let has_button = self.is_asking(cx) && self.host(cx).can_allow_all();
        match &self.transcript {
            Some(transcript) if has_button => {
                transcript.update(cx, |transcript, cx| transcript.approve_all(window, cx));
            }
            _ => self.allow_all(true, cx),
        }
    }

    /// Whether nothing in this session asks any more. If something is asked at the moment, it's answered
    /// with yes.
    pub fn allow_all(&mut self, is_on: bool, cx: &mut Context<Self>) {
        let host = self.host(cx);
        // A new session is only there with its first prompt.
        let is_there = self.start.is_none() && host.about.is_some();
        if !is_there || !host.can_change() {
            return;
        }
        if !host.can_allow_all() {
            let text = format!(
                "Sepulkit{} is too old for that. You can update it in \"Other devices\".",
                host.on()
            );
            self.problem = Some(text.into());
            return cx.notify();
        }
        if host.allows_all_in(&self.extra(cx)) == is_on {
            return;
        }
        let (link, session) = (host.link.clone(), self.key.session.clone());
        let said = self.own_choice(is_on, self.scope(cx), cx);
        self.try_to(
            async move { link.allow_all(&session, is_on, said).await },
            cx,
        );
    }

    /// What the user has to say here to have it like that. They've read for what it counts.
    pub(super) fn own_choice(&self, is_on: bool, scope: Scope, cx: &App) -> Said {
        let for_all_runs = scope == Scope::AllRuns;
        automations::own_choice(self.host(cx), &self.key.session, is_on, for_all_runs)
    }
}

/// The same for whoever can't change it. If nothing asks any more, everybody has to see that at once.
fn line(asks: Asks, host: &Host, scope: Scope, cx: &App) -> Div {
    let (icon, label) = asks.label(host, scope);
    let color = match asks {
        Asks::Never => cx.theme().warning,
        Asks::Often { .. } | Asks::Seldom => cx.quiet(),
    };
    div()
        .flex_none()
        .px(cx.space(0.4))
        .flex()
        .items_center()
        .gap(cx.space(0.35))
        .text_color(color)
        .child(icon.show(cx.space(1.0), color))
        .child(label)
}
