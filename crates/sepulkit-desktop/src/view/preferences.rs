//! The page with the settings. There are only a few, see [`Settings`]. The rest is about the host:
//! the folders that the user trusts, the account, and companies with a key of the user.

use std::time::Instant;

use gpui_kit::{
    Action as _, AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, FontWeight,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Selectable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonGroup, ButtonVariant, ButtonVariants as _},
        notification::Notification,
    },
    div,
};
use sepulkit_link::{
    choices::What,
    extension::{HOST, ModelSource, SignIn},
    sources::SourceOffer,
};
use sepulkit_panels::{Extensions, manage};
use sepulkit_supervisor::by_hand::{self, Listed};
use sepulkit_transcript::safe;

use super::{
    autostart::StartWithWindows,
    change_settings,
    commands::{ShowAutomations, ShowDevices},
    frame::offered,
    hosts::{Changed, Hosts},
    icon::Icon,
    latest,
    look::{Look as _, small_button},
    next::Here,
    sources::{self, EnterKey},
};
use crate::{
    folder::Folder,
    host::{Host, News, Said},
    key::HostId,
    settings::{Appearance, Settings, TextSize},
    words,
    work::as_wanted,
};

pub struct Preferences {
    hosts: Entity<Hosts>,
    /// Those of each host. The ones of this computer come first.
    extensions: Vec<(HostId, Entity<Extensions>)>,
    /// The versions on this computer: the one that counts, and the ones before it.
    versions: Vec<Listed>,
    autostart: Entity<StartWithWindows>,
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
        hosts.update(cx, |hosts, _| hosts.forget_latest());
        let autostart = StartWithWindows::new(window, cx);
        let page = cx.new(|cx| {
            Self::list_versions(cx);
            let mut subscriptions = vec![
                cx.observe(&autostart, |_, _, cx| cx.notify()),
                cx.subscribe(hosts, |_, _, changed: &Changed, cx| {
                    if matches!(changed.news, News::About | News::Connection) {
                        Self::list_versions(cx);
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
                versions: Vec::new(),
                autostart,
                problem: None,
                _subscriptions: subscriptions,
            }
        });
        window.open_dialog(cx, move |dialog, _, cx| {
            let width = cx.space(44.0);
            dialog.title("Settings").width(width).child(page.clone())
        });
    }

    fn list_versions(cx: &mut Context<Self>) {
        let Some(here) = cx.try_global::<Here>() else {
            return;
        };
        let place = here.versioned.place.clone();
        let list = cx.background_spawn(async move { by_hand::list(&place) });
        cx.spawn(async move |this, cx| match list.await {
            Ok((_, versions)) => {
                let _ = this.update(cx, |this, cx| {
                    this.versions = versions;
                    cx.notify();
                });
            }
            Err(error) => tracing::warn!("can't list the versions: {error}"),
        })
        .detach();
    }

    fn try_to<F, E>(&mut self, work: F, cx: &mut Context<Self>)
    where
        F: Future<Output = Result<(), E>> + Send + 'static,
        E: ToString + Send + 'static,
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
    row_with(title, about, control, cx)
}

fn row_with(
    title: impl Into<SharedString>,
    about: Option<Div>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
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
    /// What Sepulkit is at the moment, in words.
    fn about_version(&self, cx: &App) -> String {
        let about = self.hosts.read(cx).here().about.as_ref();
        let Some(running) = about.and_then(|about| about.running.as_ref()) else {
            return format!("Version {}.", env!("CARGO_PKG_VERSION"));
        };
        let mut words = vec![format!("Version {}.", running.name)];
        words.extend(running.about.as_deref().map(words::sentence));
        let mut known = self.versions.iter();
        let current = known.find(|it| it.version.name == running.name);
        let current = current.map(|current| &current.about);
        words.extend(current.and_then(|about| {
            let origin = by_hand::origin(about)?;
            Some(match about.is_release {
                true => format!("It's {origin}."),
                false => format!("It was built {origin}."),
            })
        }));
        let since = by_hand::time(running.since);
        words.push(format!("Sepulkit is this version since {since}."));
        if running.is_on_probation {
            let probation =
                "It hasn't proven itself yet. If it fails now, the last one comes back.";
            words.push(probation.into());
        }
        words.join(" ")
    }

    /// With the way back to the last version, if there's one, and to the latest one.
    fn version(&self, cx: &mut Context<Self>) -> Div {
        let here = cx.try_global::<Here>();
        let place = here.map(|here| (here.versioned.place.clone(), here.runtime.clone()));
        let before = self.versions.iter().find(|it| it.is_before);
        let back = before.zip(place).map(|(before, (place, runtime))| {
            let name = before.version.name.clone();
            let about = before.about.about.clone();
            // If a build runs where it was built, its name is a path.
            let button = Button::new("go-back")
                .label(format!("Go back to {name}"))
                .tooltip(about.unwrap_or_else(|| name.clone()))
                .max_w(cx.space(16.0));
            let back = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let (place, name) = (place.clone(), name.clone());
                let back = async move { by_hand::go_back(&place, Some(&name), false).await };
                let back = runtime.spawn(back);
                // The window changes as soon as nobody uses it any more.
                window.close_dialog(cx);
                let failed = window.spawn(cx, async move |cx| {
                    let back = back.await.unwrap_or_else(|error| Err(error.to_string()));
                    let Err(problem) = back else { return };
                    let _ = cx.update(|window, cx| {
                        window.push_notification(Notification::error(problem), cx);
                    });
                });
                failed.detach();
            };
            button.outline().small().on_click(back)
        });
        // For other systems, releases don't have the app.
        let has_releases = cfg!(windows) && cx.try_global::<Here>().is_some();
        let update =
            has_releases.then(|| latest::button(&self.hosts, &HostId::here(), "update", cx));
        let host = self.hosts.read(cx).here();
        let text = [Some(self.about_version(cx)), host.update.text(host)];
        let text = text.into_iter().flatten().collect::<Vec<_>>().join(" ");
        let buttons = div()
            .flex()
            .flex_col()
            .items_end()
            .gap(cx.space(0.4))
            .children(update.flatten().map(|update| update.small()))
            .children(back);
        row("Sepulkit", Some(text.into()), buttons, cx)
    }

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
        themes.insert(0, ("Sepulkit".to_owned(), is_own, None));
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
            let work = async move { as_wanted(link.trust(&folder, false).await) };
            this.try_to(work, cx);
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
                (host.id.clone(), host.on(), host.allows_all(), folders)
            })
            .filter(|(id, _, _, folders)| id.is_here() || !folders.is_empty())
            .collect();
        let mut indices = 0..;
        let lists = hosts.into_iter().map(|(id, on, allows_all, mut folders)| {
            folders.sort_by_key(|folder| folder.to_lowercase());
            let text = match (id.is_here(), folders.is_empty()) {
                (false, _) => None,
                (_, true) => {
                    Some("None yet. Sepulkit asks when you start a session in a new folder.")
                }
                (_, false) if allows_all => Some(
                    "Agents follow the instructions and skills in these, and in everything below \
                     them. They don't ask in any folder, because you allow all in all sessions.",
                ),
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

    /// Whether agents do everything without asking, on this computer and on others.
    fn allow_all(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let hosts = self.hosts.read(cx).iter();
        let hosts = hosts.filter(|host| host.can_allow_all());
        let hosts: Vec<_> = hosts
            .map(|host| (host.link.clone(), host.on(), host.allows_all()))
            .collect();
        let hosts = hosts.into_iter().enumerate();
        let rows = hosts.map(|(index, (link, on, allows_all))| {
            let id = SharedString::from(format!("allow-all-{index}"));
            let buttons = [(true, "On"), (false, "Off")].map(|(is_on, name)| {
                let link = link.clone();
                Button::new((id.clone(), usize::from(is_on)))
                    .label(name)
                    .selected(is_on == allows_all)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let link = link.clone();
                        let said = Said {
                            allows_all: Some(is_on),
                            ..Said::default()
                        };
                        let work = async move { link.allow_all(HOST, is_on, said).await };
                        this.try_to(work, cx);
                    }))
            });
            let buttons = ButtonGroup::new(id).outline().small().children(buttons);
            let text = "Agents then do everything at once, also what can't be undone.";
            let row = row(
                format!("Allow all in all sessions{on}"),
                Some(text.into()),
                buttons,
                cx,
            );
            match allows_all {
                true => row.text_color(cx.theme().warning),
                false => row,
            }
        });
        rows.collect()
    }

    /// What this computer and others do by themselves although it costs something.
    fn choices(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let hosts = self.hosts.read(cx).places();
        let hosts: Vec<_> = hosts
            .filter_map(|host| {
                // An older one can't change it.
                let choices = host.about.as_ref()?.choices.clone()?;
                Some((host.link.clone(), host.on(), choices))
            })
            .collect();
        let hosts = hosts.into_iter().enumerate();
        let rows = hosts.flat_map(|(index, (link, on, choices))| {
            What::ALL.map(|what| {
                let id = SharedString::from(format!("{}-{index}", what.name()));
                let current = choices.of(what).is_on();
                let buttons = [(true, "On"), (false, "Off")].map(|(is_on, name)| {
                    let link = link.clone();
                    Button::new((id.clone(), usize::from(is_on)))
                        .label(name)
                        .selected(is_on == current)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let link = link.clone();
                            this.try_to(async move { link.choose(what, is_on).await }, cx);
                        }))
                });
                let buttons = ButtonGroup::new(id).outline().small().children(buttons);
                let title = format!("{}{on}", what.title());
                row(title, Some(choices.describe(what).into()), buttons, cx)
            })
        });
        rows.collect()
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

    fn automations(cx: &App) -> Div {
        let text = "Prompts that start by themselves, for example every morning.";
        let show = Button::new("show-automations")
            .label("Show them")
            .outline()
            .small()
            .on_click(|_, window, cx| {
                window.close_dialog(cx);
                window.dispatch_action(ShowAutomations.boxed_clone(), cx);
            });
        row("Automations", Some(text.into()), show, cx)
    }

    fn account(&self, cx: &mut Context<Self>) -> Div {
        let about = self.hosts.read(cx).here().about.as_ref();
        let sign_in = about.map(|about| match &about.sign_in {
            // The host only finds that out for those who need it.
            SignIn::Unknown if !about.sources.is_empty() => SignIn::SignedOut { problem: None },
            sign_in => sign_in.clone(),
        });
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
                "You're signing in. Sepulkit says above the conversation what to do.".into(),
                false,
                true,
            ),
            Some(SignIn::SignedOut { problem }) => (
                problem.unwrap_or_else(|| "You aren't signed in.".into()),
                false,
                false,
            ),
            Some(SignIn::Unknown) | None => ("Sepulkit doesn't know yet.".into(), false, false),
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

    /// Companies that know the user by a key: those on this computer, and on others where the user may change that.
    fn sources(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let now = Instant::now();
        let hosts = self.hosts.read(cx).places();
        let hosts = hosts.filter(|host| host.can_change() && host.is_there(now));
        let hosts: Vec<_> = hosts
            .filter_map(|host| {
                let about = host.about.as_ref()?;
                let (sources, offers) = (about.sources.clone(), about.offers.clone());
                Some((host.id.clone(), host.on(), sources, offers))
            })
            .collect();
        let mut rows = Vec::new();
        for (host, on, sources, offers) in hosts {
            let sources = sources.iter();
            rows.extend(sources.map(|source| self.source(&host, &on, source, cx)));
            if !offers.is_empty() {
                rows.push(self.offers(host, &on, &offers, cx));
            }
        }
        rows
    }

    fn offers(
        &self,
        host: HostId,
        on: &str,
        offers: &[SourceOffer],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let names: Vec<_> = offers.iter().map(|it| safe::title(&it.name)).collect();
        let text = format!(
            "With a key of your own, agents can use the models of {}.",
            names.join(" or ")
        );
        let (hosts, source) = (self.hosts.clone(), None);
        let wanted = EnterKey { host, source };
        let add = small_button(
            format!("add-source{on}"),
            "Add one…",
            move |_, window, cx| sources::enter(&hosts, &wanted, window, cx),
        );
        row(format!("Other companies{on}"), Some(text.into()), add, cx).into_any_element()
    }

    fn source(
        &self,
        host: &HostId,
        on: &str,
        source: &ModelSource,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let buttons = self.source_buttons(host, on, source, cx);
        let (text, is_wrong) = match (&source.problem, source.models) {
            (Some(problem), _) => (safe::message(problem).into_owned(), true),
            (None, 0) => ("Asking which models it has for you …".to_owned(), false),
            (None, 1) => ("One model, with your key.".to_owned(), false),
            (None, models) => (format!("{models} models, with your key."), false),
        };
        let color = match is_wrong {
            true => cx.theme().danger,
            false => cx.quiet(),
        };
        let about = div().text_size(cx.small()).text_color(color).child(text);
        let title = format!("{}{on}", safe::title(&source.name));
        row_with(title, Some(about), buttons, cx).into_any_element()
    }

    fn source_buttons(
        &self,
        host: &HostId,
        on: &str,
        source: &ModelSource,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = |what: &str| format!("{what}-{}{on}", source.id);
        let test = {
            let (hosts, host, id) = (self.hosts.clone(), host.clone(), source.id.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                sources::try_out(&hosts, &host, &id, window, cx);
            }
        };
        let (hosts, wanted) = (
            self.hosts.clone(),
            EnterKey {
                host: host.clone(),
                source: Some(source.id.clone()),
            },
        );
        let key = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            sources::enter(&hosts, &wanted, window, cx);
        };
        let remove = {
            let (host, source) = (host.clone(), source.clone());
            cx.listener(move |this, _, window, cx| this.ask_to_remove(&host, &source, window, cx))
        };
        div()
            .flex()
            .gap(cx.space(0.4))
            .child(small_button(id("test"), "Test", test))
            .children(
                source
                    .keys
                    .is_some()
                    .then(|| small_button(id("new-key"), "New key…", key)),
            )
            .child(small_button(id("remove"), "Remove…", remove))
    }

    fn ask_to_remove(
        &self,
        host: &HostId,
        source: &ModelSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on = self.hosts.read(cx).get(host).on();
        let (this, host, id) = (cx.weak_entity(), host.clone(), source.id.clone());
        let name = safe::title(&source.name);
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (this, host, id) = (this.clone(), host.clone(), id.clone());
            dialog
                .title(format!("Remove {name}{on}?"))
                .description(format!(
                    "Sepulkit deletes the key, and conversations with these models need another one to go on. {name} \
                     still accepts the key until you delete it there, too."
                ))
                .show_cancel(true)
                .ok_text("Remove it")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        let link = this.hosts.read(cx).get(&host).link.clone();
                        let id = id.clone();
                        this.try_to(async move { link.remove_source(&id).await }, cx);
                    });
                    true
                })
        });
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

    fn autostart(&self, cx: &App) -> Option<Div> {
        let (name, about, switch) = StartWithWindows::setting(&self.autostart, cx)?;
        Some(row(name, Some(about), switch, cx))
    }

    fn host(&self, cx: &mut Context<Self>) -> Div {
        let link = self.hosts.read(cx).here().link.clone();
        let text = "Agents work in a program of its own, so they go on without this window. If \
                    something is wrong with it, start it again: commands that are running are \
                    stopped, and the agents go on.";
        let restart = Button::new("restart")
            .label("Restart the host")
            .outline()
            .small()
            .on_click(cx.listener(move |this, _, _, cx| {
                let link = link.clone();
                this.try_to(async move { link.stop_host().await }, cx);
            }));
        row("The host", Some(text.into()), restart, cx)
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
        let update = &self.hosts.read(cx).here().update;
        let update = update.problem.clone().map(SharedString::from);
        let problem = self.problem.clone().or(update).map(|problem| {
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
            .children(self.allow_all(cx))
            .children(self.trusted_folders(cx))
            .child(line())
            .child(self.extensions(cx))
            .child(Self::automations(cx))
            .child(line())
            .child(self.account(cx))
            .children(self.sources(cx))
            .children(self.choices(cx))
            .child(line())
            .child(self.devices(cx))
            .child(line())
            .child(self.version(cx))
            .children(self.autostart(cx))
            .child(self.host(cx))
            .children(problem)
    }
}
