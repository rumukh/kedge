//! The page with the settings. There are only a few, see [`Settings`]. The rest is about the host:
//! the folders that the user trusts, and the account.

use gpui_kit::{
    Action as _, App, AppContext as _, Context, Div, Entity, FontWeight, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Selectable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonGroup, ButtonVariants as _},
    },
    div,
};
use kedge_link::{client::Failure, extension::SignIn};
use kedge_panels::{Extensions, manage};
use kedge_transcript::safe;

use super::{
    change_settings,
    commands::ShowDevices,
    frame::offered,
    hosts::{Changed, Hosts},
    icon::Icon,
    look::Look as _,
};
use crate::{
    folder::Folder,
    host::{Host, News},
    key::HostId,
    settings::{Appearance, Settings, TextSize},
};

pub struct Preferences {
    hosts: Entity<Hosts>,
    /// Those of each host. The ones of this computer come first.
    extensions: Vec<(HostId, Entity<Extensions>)>,
    /// Something that the user wanted here didn't work.
    problem: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl Preferences {
    pub fn open(
        hosts: &Entity<Hosts>,
        extensions: &[(HostId, Entity<Extensions>)],
        window: &mut Window,
        cx: &mut App,
    ) {
        let page = cx.new(|cx| {
            let mut subscriptions = vec![
                cx.subscribe(hosts, |_, _, changed: &Changed, cx| {
                    if matches!(changed.news, News::About | News::Connection) {
                        cx.notify();
                    }
                }),
                cx.observe_global::<Settings>(|_, cx| cx.notify()),
            ];
            let each = extensions.iter();
            subscriptions.extend(each.map(|(_, it)| cx.observe(it, |_, _, cx| cx.notify())));
            Self {
                hosts: hosts.clone(),
                extensions: extensions.to_vec(),
                problem: None,
                _subscriptions: subscriptions,
            }
        });
        window.open_dialog(cx, move |dialog, _, cx| {
            let width = cx.space(44.0);
            dialog.title("Settings").width(width).child(page.clone())
        });
    }

    fn try_to<F>(&mut self, work: F, cx: &mut Context<Self>)
    where
        F: Future<Output = Result<(), Failure>> + Send + 'static,
    {
        self.problem = None;
        let done = cx.background_spawn(work);
        cx.spawn(async move |this, cx| {
            if let Err(problem) = done.await {
                let _ = this.update(cx, |this, cx| {
                    this.problem = Some(problem.to_string().into());
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }
}

/// A setting with a few values, all of them visible.
fn choice<T: Copy + PartialEq + 'static>(
    id: &'static str,
    values: &[(T, &'static str)],
    current: T,
    set: fn(&mut Settings, T),
) -> ButtonGroup {
    let buttons = values.iter().enumerate().map(|(index, (value, name))| {
        let value = *value;
        Button::new((id, index))
            .label(*name)
            .selected(value == current)
            .on_click(move |_, _, cx| change_settings(cx, |settings| set(settings, value)))
    });
    ButtonGroup::new(id).outline().small().children(buttons)
}

fn row(
    title: impl Into<SharedString>,
    about: Option<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    let about = about.map(|about| {
        div()
            .text_size(cx.small())
            .text_color(cx.quiet())
            .child(about)
    });
    div()
        .w_full()
        .py(cx.space(0.7))
        .flex()
        .items_center()
        .gap(cx.space(1.2))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(cx.space(0.15))
                .child(div().font_weight(FontWeight::MEDIUM).child(title.into()))
                .children(about),
        )
        .child(div().flex_none().child(control))
}

impl Preferences {
    /// Extensions can have other colours, for a light window or for a dark one. If there are none,
    /// there's nothing to choose.
    fn themes(&self, is_dark: bool, cx: &mut Context<Self>) -> Option<Div> {
        let settings = cx.global::<Settings>();
        let mut themes = offered(&self.extensions, cx);
        themes.retain(|it| it.theme.dark == is_dark);
        // Maybe nobody has asked its device for its extensions yet.
        let current = settings.theme(is_dark).filter(|it| !it.is_off);
        let current =
            current.filter(|current| !themes.iter().any(|it| it.name() == current.name()));
        themes.extend(current.cloned());
        if themes.is_empty() {
            return None;
        }
        let themes = themes.into_iter().map(|it| {
            let on = self.hosts.read(cx).get(&it.host).on();
            let name = format!("{}{on}", safe::line(&it.theme.title));
            (name, settings.has_theme(&it), Some(it))
        });
        let mut themes: Vec<_> = themes.collect();
        let is_own = themes.iter().all(|(_, is_on, _)| !is_on);
        themes.insert(0, ("Kedge".to_owned(), is_own, None));
        let (title, id) = match is_dark {
            true => ("Dark colours", "dark-theme"),
            false => ("Light colours", "light-theme"),
        };
        let buttons = themes.into_iter().enumerate();
        let buttons = buttons.map(|(index, (name, is_on, chosen))| {
            Button::new((id, index))
                .label(name)
                .outline()
                .small()
                .selected(is_on)
                .on_click(move |_, _, cx| {
                    change_settings(cx, |settings| {
                        settings.theme_mut(is_dark).clone_from(&chosen);
                    });
                })
        });
        let buttons = div()
            .max_w(cx.space(26.0))
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(cx.space(0.4))
            .children(buttons);
        Some(row(title, None, buttons, cx))
    }

    fn trusted_folder(
        &self,
        index: usize,
        id: &HostId,
        folder: Folder,
        cx: &mut Context<Self>,
    ) -> Div {
        let shown = self.hosts.read(cx).get(id).paths.show(&folder);
        let id = id.clone();
        let forget = cx.listener(move |this, _, _, cx| {
            let link = this.hosts.read(cx).get(&id).link.clone();
            let folder = folder.clone();
            this.try_to(async move { link.trust(&folder, false).await }, cx);
        });
        div()
            .w_full()
            .h(cx.space(1.9))
            .flex()
            .items_center()
            .gap(cx.space(0.6))
            .text_size(cx.small())
            .child(Icon::Folder.show(cx.space(1.0), cx.quiet()))
            .child(div().flex_1().min_w_0().truncate().child(shown))
            .child(
                Button::new(("forget", index))
                    .ghost()
                    .xsmall()
                    .icon(Icon::Close.in_button())
                    .tooltip("Don't trust it any more")
                    .on_click(forget),
            )
    }

    /// Those of this computer, and those of other devices if there are any.
    fn trusted_folders(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let hosts = self.hosts.read(cx).places();
        let hosts: Vec<_> = hosts
            .map(|host| {
                let about = host.about.as_ref();
                let folders = about.map_or_else(Vec::new, |about| about.trusted_folders.clone());
                (host.id.clone(), host.on(), folders)
            })
            .filter(|(id, _, folders)| id.is_here() || !folders.is_empty())
            .collect();
        let mut indices = 0..;
        let lists = hosts.into_iter().map(|(id, on, mut folders)| {
            folders.sort_by_key(|folder| folder.to_lowercase());
            let text = match (id.is_here(), folders.is_empty()) {
                (false, _) => None,
                (_, true) => Some("None yet. Kedge asks when you start a session in a new folder."),
                (_, false) => Some(
                    "Agents work in these, and in everything below them, without asking. They only \
                     ask before they do something that can't be undone.",
                ),
            };
            let rows: Vec<Div> = folders
                .into_iter()
                .zip(&mut indices)
                .map(|(folder, index)| self.trusted_folder(index, &id, Folder::new(folder), cx))
                .collect();
            let title = format!("Folders you trust{on}");
            row(title, text.map(Into::into), div(), cx)
                .flex_col()
                .items_start()
                .gap(cx.space(0.4))
                .children(rows)
        });
        lists.collect()
    }

    fn extensions(&self, cx: &mut Context<Self>) -> Div {
        let (_, extensions) = &self.extensions[0];
        let count = extensions.read(cx).all().len();
        let text = match count {
            0 => "Agents can write some for you, for example with a panel or other colours.".into(),
            1 => "There's one.".to_owned(),
            count => format!("There are {count}."),
        };
        let extensions = extensions.clone();
        let show = Button::new("show-extensions")
            .label("Show them")
            .outline()
            .small()
            .on_click(move |_, window, cx| {
                window.close_dialog(cx);
                manage::open(&extensions, None, None, window, cx);
            });
        row("Extensions", Some(text.into()), show, cx)
    }

    fn account(&self, cx: &mut Context<Self>) -> Div {
        let about = self.hosts.read(cx).here().about.as_ref();
        let sign_in = about.map(|about| about.sign_in.clone());
        let (text, is_signed_in, has_own) = match sign_in {
            Some(SignIn::SignedIn { account, through }) => {
                let account = account.unwrap_or_else(|| "Signed in".into());
                match through {
                    Some(program) => (
                        format!("{account}, with the sign-in of {program}"),
                        true,
                        false,
                    ),
                    None => (account, true, true),
                }
            }
            Some(SignIn::Waiting { .. } | SignIn::NoKeyring) => (
                "You're signing in. Kedge says above the conversation what to do.".into(),
                false,
                true,
            ),
            Some(SignIn::SignedOut { problem }) => (
                problem.unwrap_or_else(|| "You aren't signed in.".into()),
                false,
                false,
            ),
            Some(SignIn::Unknown) | None => ("Kedge doesn't know yet.".into(), false, false),
        };
        let link = self.hosts.read(cx).here().link.clone();
        // The sign-in of another program belongs to that program.
        let button = match (is_signed_in, has_own) {
            (_, true) => Button::new("sign-out")
                .label("Sign out")
                .on_click(cx.listener(move |this, _, _, cx| {
                    let link = link.clone();
                    this.try_to(async move { link.sign_out().await }, cx);
                })),
            (is_signed_in, false) => {
                let label = match is_signed_in {
                    true => "Use another account",
                    false => "Sign in with GitHub",
                };
                Button::new("sign-in").label(label).on_click(cx.listener(
                    move |this, _, window, cx| {
                        let link = link.clone();
                        this.try_to(async move { link.sign_in(None).await }, cx);
                        // The code comes above the conversation.
                        window.close_dialog(cx);
                    },
                ))
            }
        };
        row(
            "GitHub Copilot",
            Some(text.into()),
            button.outline().small(),
            cx,
        )
    }

    fn devices(&self, cx: &mut Context<Self>) -> Div {
        let hosts = self.hosts.read(cx).iter();
        let names: Vec<&str> = hosts.filter_map(Host::place).collect();
        let text = match names.is_empty() {
            true => {
                "Work with the sessions on your other devices from here, or with these from there."
                    .to_owned()
            }
            false => format!("From here, you work with {}.", names.join(", ")),
        };
        let open = Button::new("devices")
            .label("Devices…")
            .outline()
            .small()
            .on_click(|_, window, cx| {
                window.close_dialog(cx);
                window.dispatch_action(ShowDevices.boxed_clone(), cx);
            });
        row("Other devices", Some(text.into()), open, cx)
    }

    fn host(&self, cx: &mut Context<Self>) -> Div {
        let link = self.hosts.read(cx).here().link.clone();
        let text = format!(
            "Version {}. Agents work in a program of its own, so they go on without this window. If \
             something is wrong with it, start it again: commands that are running are stopped, and \
             the agents go on.",
            env!("CARGO_PKG_VERSION")
        );
        let restart = Button::new("restart")
            .label("Restart the host")
            .outline()
            .small()
            .on_click(cx.listener(move |this, _, _, cx| {
                let link = link.clone();
                this.try_to(async move { link.stop_host().await }, cx);
            }));
        row("Kedge", Some(text.into()), restart, cx)
    }
}

impl Render for Preferences {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = cx.global::<Settings>().clone();
        let appearance = choice(
            "appearance",
            &[
                (Appearance::System, "Like Windows"),
                (Appearance::Light, "Light"),
                (Appearance::Dark, "Dark"),
            ],
            settings.appearance,
            |settings, appearance| settings.appearance = appearance,
        );
        let sizes = TextSize::ALL.map(|size| (size, size.name()));
        let text = choice("text", &sizes, settings.text, |settings, size| {
            settings.text = size;
        });
        let enter = choice(
            "enter",
            &[(false, "Sends the prompt"), (true, "Starts a new line")],
            settings.enter_is_new_line,
            |settings, is_new_line| settings.enter_is_new_line = is_new_line,
        );
        let about_enter = match settings.enter_is_new_line {
            true => "Ctrl+Enter and Shift+Enter send.",
            false => "Shift+Enter starts a new line. Ctrl+Enter always sends.",
        };
        let color = cx.theme().border;
        let line = || div().w_full().h_px().bg(color);
        let problem = self.problem.clone().map(|problem| {
            div()
                .py(cx.space(0.5))
                .text_size(cx.small())
                .text_color(cx.theme().danger)
                .child(problem)
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .text_size(cx.theme().font_size)
            .child(row("Colours", None, appearance, cx))
            .children(
                [false, true]
                    .map(|is_dark| self.themes(is_dark, cx))
                    .into_iter()
                    .flatten(),
            )
            .child(row("Text", Some("Ctrl+= and Ctrl+-".into()), text, cx))
            .child(row("Enter", Some(about_enter.into()), enter, cx))
            .child(line())
            .children(self.trusted_folders(cx))
            .child(line())
            .child(self.extensions(cx))
            .child(line())
            .child(self.account(cx))
            .child(line())
            .child(self.devices(cx))
            .child(line())
            .child(self.host(cx))
            .children(problem)
    }
}
