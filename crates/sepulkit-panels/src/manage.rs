//! The page with all extensions: what each of them adds and may do, its versions, and how to go back,
//! switch it off or give it a secret.
//!
//! No extension draws anything in here, so it also works in safe mode.

use std::{
    rc::Rc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use futures_util::future::{BoxFuture, try_join};
use gpui_kit::{
    component::{
        ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariant, ButtonVariants as _},
        input::{Enter, Input, InputEvent, InputState},
        switch::Switch,
    },
    prelude::*,
    *,
};
use sepulkit_link::{
    client::Failure,
    extensions::{
        AboutExtension, Author, CHANGE_EXTENSION, ChangeExtension, ChangedTo, EXTENSION_LOG,
        EXTENSION_SOURCE, EXTENSION_VERSIONS, EXTENSIONS, ExtensionChange, ExtensionLog,
        ExtensionSource, ExtensionVersions, Listed, ListedStatus, ListedVersion, Manifest,
        PLAIN_SECRETS, Question, SET_SECRET, SetSecret, parts::Part, quoted,
    },
};
use sepulkit_transcript::{
    parts::{Entry, Sheet},
    safe,
    sentence::quote,
    view::{
        Transcript,
        icon::Icon,
        parts::{Control, Controls},
    },
};
use serde::{Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::{extensions::Extensions, look::Look as _};

#[cfg(test)]
mod tests;

/// So many versions are there at first.
const FEW: usize = 5;

/// How high code and logs are, as a multiple of the font's size.
const READING: f32 = 26.0;

pub struct Manage {
    extensions: Entity<Extensions>,
    /// The one that the user looks at. Otherwise, all of them are here.
    about: Option<About>,
    /// Why the last thing that the user wanted didn't work.
    problem: Option<SharedString>,
    /// Something that the user wanted is on its way.
    is_busy: bool,
    scroll: ScrollHandle,
    _heard: Subscription,
}

struct About {
    name: String,
    /// What the versions were asked for. If there's something new, they're asked for again.
    known: Option<Listed>,
    /// The newest one first. Missing until the host has sent them.
    versions: Option<Vec<ListedVersion>>,
    has_all: bool,
    /// A field for each secret that it needs.
    secrets: Vec<Secret>,
    reading: Option<Reading>,
    loading: Task<()>,
}

struct Secret {
    name: String,
    /// The only one that gets it. For another one, the user has to enter it again.
    server: String,
    field: Entity<InputState>,
    _heard: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    Code(u32),
    /// What this version has changed in the code of another one, which is the first.
    Changes(u32, u32),
    Log,
}

/// Something that the user reads below the versions.
struct Reading {
    what: What,
    text: Entity<Transcript>,
    _loading: Task<()>,
}

/// Nobody can do anything in there.
struct Still;

impl Controls for Still {
    fn show(&self, _: Control, _: &mut Window, _: &mut App) -> AnyElement {
        div().into_any_element()
    }

    fn reach(&self, _: &Part, _: &mut Window, _: &mut App) {}

    fn press(&self, _: &Part, _: &mut Window, _: &mut App) {}

    fn choose(&self, _: &Entry, _: &mut Window, _: &mut App) {}
}

/// Shows the page. With a name, it's about this extension. `place` is the name of the device that they
/// are on, if that's another one.
pub fn open(
    extensions: &Entity<Extensions>,
    name: Option<&str>,
    place: Option<&str>,
    window: &mut Window,
    cx: &mut App,
) {
    let title: SharedString = match place {
        Some(place) => format!("Extensions on {place}").into(),
        None => "Extensions".into(),
    };
    let page = cx.new(|cx| {
        let heard = cx.observe_in(extensions, window, |this: &mut Manage, _, window, cx| {
            this.extensions_changed(window, cx);
        });
        let mut page = Manage {
            extensions: extensions.clone(),
            about: None,
            problem: None,
            is_busy: false,
            scroll: ScrollHandle::new(),
            _heard: heard,
        };
        if let Some(name) = name {
            page.look_at(name, window, cx);
        }
        page
    });
    window.open_dialog(cx, move |dialog, _, cx| {
        dialog
            .title(title.clone())
            .width(cx.space(50.0))
            .child(page.clone())
    });
}

impl Manage {
    /// The extension that the page is about.
    pub fn name(&self) -> Option<&str> {
        Some(&self.about.as_ref()?.name)
    }

    fn look_at(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.problem = None;
        self.scroll.set_offset(Point::default());
        self.about = Some(About {
            name: name.to_owned(),
            known: None,
            versions: None,
            has_all: false,
            secrets: Vec::new(),
            reading: None,
            loading: Task::ready(()),
        });
        self.extensions_changed(window, cx);
    }

    fn listed(&self, cx: &App) -> Option<Listed> {
        let name = &self.about.as_ref()?.name;
        self.extensions.read(cx).get(name).cloned()
    }

    fn extensions_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let listed = self.listed(cx);
        if listed.is_none() {
            self.about = None;
        }
        cx.notify();
        let Some(about) = &mut self.about else { return };
        if about.known == listed {
            return;
        }
        let needs = listed
            .iter()
            .flat_map(|listed| &listed.manifest.needs.secrets);
        let needs = needs.map(|need| (need.name.clone(), need.receiver().to_owned()));
        let needs: Vec<(String, String)> = needs.collect();
        let is_it = |secret: &Secret, (name, server): &(String, String)| {
            secret.name == *name && secret.server == *server
        };
        about
            .secrets
            .retain(|secret| needs.iter().any(|need| is_it(secret, need)));
        for need in needs {
            if about.secrets.iter().any(|secret| is_it(secret, &need)) {
                continue;
            }
            let (name, server) = need;
            let field = cx.new(|cx| InputState::new(window, cx).masked(true));
            let heard = {
                let name = name.clone();
                cx.subscribe_in(&field, window, move |this, _, event, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.save_secret(&name, window, cx);
                    }
                })
            };
            about.secrets.push(Secret {
                name,
                server,
                field,
                _heard: heard,
            });
        }
        about.known = listed;
        let versions = self.ask::<ExtensionVersions>(EXTENSION_VERSIONS, None, cx);
        let loading = cx.spawn(async move |this, cx| {
            let versions = versions.await;
            let _ = this.update(cx, |this, cx| {
                match versions {
                    Ok(ExtensionVersions { versions }) => {
                        if let Some(about) = &mut this.about {
                            about.versions = Some(versions);
                        }
                    }
                    Err(problem) => this.problem = Some(problem.to_string().into()),
                }
                cx.notify();
            });
        });
        if let Some(about) = &mut self.about {
            about.loading = loading;
        }
    }

    /// Asks something about the extension that the user looks at.
    fn ask<R: DeserializeOwned + 'static>(
        &self,
        method: &'static str,
        version: Option<u32>,
        cx: &App,
    ) -> BoxFuture<'static, Result<R, Failure>> {
        let params = AboutExtension {
            channel: EXTENSIONS.into(),
            extension: self.name().unwrap_or_default().to_owned(),
            version,
        };
        self.extensions.read(cx).door.ask(method, &params)
    }

    // --- What the user wants

    /// Sends something, and goes on once the host has done it.
    fn send<R: DeserializeOwned + 'static>(
        &mut self,
        method: &'static str,
        params: &impl Serialize,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.problem = None;
        self.is_busy = true;
        let answer = self.extensions.read(cx).door.ask::<R>(method, params);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                match answer {
                    Ok(_) => then(this, window, cx),
                    Err(problem) => this.problem = Some(problem.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// `seen` is the version that counts on the page, if that matters.
    fn change(
        &mut self,
        extension: &str,
        change: ExtensionChange,
        seen: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let params = ChangeExtension {
            id: Uuid::new_v4(),
            channel: EXTENSIONS.into(),
            extension: extension.to_owned(),
            change,
            seen,
        };
        self.send::<ChangedTo>(CHANGE_EXTENSION, &params, |_, _, _| {}, window, cx);
    }

    fn ask_to_remove(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (this, extension) = (this.clone(), name.clone());
            dialog
                .title(format!("Remove {name}?"))
                .description(
                    "All of its versions, what it has saved and its secrets will be gone. If you \
                     only want to be without it for a while, switch it off.",
                )
                .show_cancel(true)
                .cancel_text("Keep it")
                .ok_text("Remove it")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.change(&extension, ExtensionChange::Remove, None, window, cx);
                    });
                    true
                })
        });
    }

    /// Without a value, the host forgets the secret. What the user has entered isn't kept anywhere
    /// in here.
    fn set_secret(
        &mut self,
        secret: &str,
        value: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self.name().map(str::to_owned) else {
            return;
        };
        let mut secrets = self.about.iter().flat_map(|about| &about.secrets);
        let Some(known) = secrets.find(|known| known.name == secret) else {
            return;
        };
        let (server, field) = (known.server.clone(), known.field.clone());
        if value.as_ref().is_some_and(|value| value.trim().is_empty()) {
            self.problem = Some(format!("Enter {secret} first.").into());
            return cx.notify();
        }
        let params = SetSecret {
            id: Uuid::new_v4(),
            channel: EXTENSIONS.into(),
            extension: name,
            secret: secret.to_owned(),
            server: Some(server),
            value: value.as_ref().map(|value| value.trim().to_owned()),
        };
        let then = move |_: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            field.update(cx, |field, cx| {
                // In the meantime, the user may have entered another one.
                if value.is_none_or(|value| *field.value() == *value) {
                    field.set_value("", window, cx);
                }
            });
        };
        self.send::<serde::de::IgnoredAny>(SET_SECRET, &params, then, window, cx);
    }

    fn field_of(&self, secret: &str) -> Option<Entity<InputState>> {
        let mut secrets = self.about.as_ref()?.secrets.iter();
        let secret = secrets.find(|known| known.name == secret)?;
        Some(secret.field.clone())
    }

    fn save_secret(&mut self, secret: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(field) = self.field_of(secret).filter(|_| !self.is_busy) {
            let value = field.read(cx).value().to_string();
            self.set_secret(secret, Some(value), window, cx);
        }
    }

    /// Shows this below the versions, or hides it again.
    fn read(&mut self, what: What, cx: &mut Context<Self>) {
        let Some(about) = &mut self.about else { return };
        if about.reading.as_ref().is_some_and(|it| it.what == what) {
            about.reading = None;
            return cx.notify();
        }
        let file = format!("{}.ts", about.name);
        let code = |version| self.ask::<ExtensionSource>(EXTENSION_SOURCE, Some(version), cx);
        let part: BoxFuture<'static, Result<Part, Failure>> = match what {
            What::Code(version) => {
                let code = code(version);
                Box::pin(async move {
                    Ok(Part::Code {
                        value: code.await?.source,
                        language: Some("ts".into()),
                    })
                })
            }
            What::Changes(before, after) => {
                let both = try_join(code(before), code(after));
                Box::pin(async move {
                    let (before, after) = both.await?;
                    Ok(Part::Diff {
                        before: before.source,
                        after: after.source,
                        path: Some(file),
                    })
                })
            }
            What::Log => {
                let log = self.ask::<ExtensionLog>(EXTENSION_LOG, None, cx);
                Box::pin(async move {
                    let lines = log.await?.lines;
                    let value = match lines.is_empty() {
                        true => "It hasn't written anything yet.".to_owned(),
                        false => lines.join("\n"),
                    };
                    Ok(Part::Code {
                        value,
                        language: None,
                    })
                })
            }
        };
        // Colours for long code take a while.
        let rows = cx.background_spawn(async move { Ok(Sheet::still(part.await?).rows()) });
        let text = cx.new(|cx| Transcript::of_rows(Rc::new(Still), cx));
        let loading = {
            let text = text.clone();
            cx.spawn(async move |this, cx| {
                let rows: Result<_, Failure> = rows.await;
                let _ = this.update(cx, |this, cx| {
                    match rows {
                        Ok(rows) => {
                            text.update(cx, |text, cx| text.show(rows, cx));
                            this.scroll.scroll_to_bottom();
                        }
                        Err(problem) => this.problem = Some(problem.to_string().into()),
                    }
                    cx.notify();
                });
            })
        };
        if let Some(about) = &mut self.about {
            about.reading = Some(Reading {
                what,
                text,
                _loading: loading,
            });
        }
        cx.notify();
    }
}

// --- What it looks like

fn quiet(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(cx.small())
        .text_color(cx.quiet())
        .child(text.into())
}

fn warning(text: impl Into<SharedString>, cx: &App) -> Div {
    let color = cx.theme().warning;
    div()
        .w_full()
        .flex()
        .gap(cx.space(0.5))
        .text_size(cx.small())
        .child(
            div()
                .flex_none()
                .pt(px(2.0))
                .child(Icon::Warning.show(cx.space(1.0), color)),
        )
        .child(div().flex_1().min_w_0().child(text.into()))
}

/// What Sepulkit had to do about an extension, and what the user has to do.
fn troubles(listed: &Listed) -> Vec<String> {
    let mut all = Vec::new();
    if let Some(setback) = &listed.setback {
        let broken = setback.version;
        all.push(match setback.now {
            Some(now) => format!("Version {broken} didn't work, so version {now} is back."),
            None => format!("Version {broken} doesn't work, and there's no other one."),
        });
    }
    if !listed.missing_secrets.is_empty() {
        let secrets = listed.missing_secrets.join(" and ");
        all.push(format!("It needs {secrets}."));
    }
    all
}

fn author(author: &Author) -> String {
    match (&author.title, &author.session) {
        (Some(title), _) => format!("by the agent of {}", quoted(&safe::line(title))),
        (None, Some(_)) => "by an agent".into(),
        (None, None) => "by you".into(),
    }
}

/// `3 h ago`, from milliseconds since 1970.
fn ago(at: u64) -> String {
    let at = UNIX_EPOCH + Duration::from_millis(at);
    let passed = SystemTime::now().duration_since(at).unwrap_or_default();
    match passed.as_secs() {
        0..=59 => "just now".into(),
        seconds @ 60..=3_599 => format!("{} min ago", seconds / 60),
        seconds @ 3_600..=86_399 => format!("{} h ago", seconds / 3_600),
        seconds @ 86_400..=172_799 => format!("{} day ago", seconds / 86_400),
        seconds => format!("{} days ago", seconds / 86_400),
    }
}

/// `2 tools, a panel and a theme`.
fn describe_additions(manifest: &Manifest) -> Option<String> {
    let kinds = [
        (manifest.tools.len(), "a tool", "tools"),
        (manifest.commands.len(), "a command", "commands"),
        (manifest.panels.len(), "a panel", "panels"),
        (manifest.hooks.len(), "a hook", "hooks"),
        (
            manifest.renderers.len(),
            "drawings for a kind of code",
            "kinds of drawings for code",
        ),
        (manifest.themes.len(), "a theme", "themes"),
    ];
    let all = kinds
        .iter()
        .filter_map(|(count, one, several)| match count {
            0 => None,
            1 => Some((*one).to_owned()),
            count => Some(format!("{count} {several}")),
        });
    let mut all: Vec<String> = all.collect();
    let last = all.pop()?;
    Some(match all.is_empty() {
        true => format!("It adds {last}."),
        false => format!("It adds {} and {last}.", all.join(", ")),
    })
}

/// What the user has allowed, one line for each thing.
fn describe_rights(manifest: &Manifest) -> Vec<String> {
    let question = Question::new(None, &manifest.needs, "");
    let wants = question.into_iter().flat_map(|question| question.wants);
    wants.map(|want| sepulkits(&want.title)).collect()
}

/// A sentence of Sepulkit. The names in there are the author's, so they stay between marks.
fn sepulkits(text: &str) -> String {
    safe::line(text).replace('`', "\"")
}

impl Manage {
    fn switch(&self, listed: &Listed, cx: &mut Context<Self>) -> Switch {
        let name = listed.manifest.name.clone();
        let is_on = listed.status == ListedStatus::On;
        Switch::new(SharedString::from(format!("switch-{name}")))
            .checked(is_on)
            .small()
            .accessibility_label(format!("Switch {name} on or off"))
            .disabled(self.is_busy || listed.status == ListedStatus::Broken)
            .on_change(cx.listener(move |this, is_on: &bool, window, cx| {
                let change = match is_on {
                    true => ExtensionChange::TurnOn,
                    false => ExtensionChange::TurnOff,
                };
                this.change(&name, change, None, window, cx);
            }))
    }

    fn all(&self, cx: &mut Context<Self>) -> Div {
        let extensions = self.extensions.read(cx);
        let trouble = extensions.problem().map(str::to_owned);
        let (all, is_safe) = (extensions.all().to_vec(), extensions.is_safe());
        let is_empty = all.is_empty() && trouble.is_none();
        let rows: Vec<Div> = all
            .iter()
            .map(|listed| self.one_of_all(listed, cx))
            .collect();
        let empty = is_empty.then(|| {
            quiet(
                "There are none yet. An agent can write one while you work: just ask it for a \
                 panel, a tool, a command or other colours.",
                cx,
            )
            .py(cx.space(0.8))
        });
        let safe_mode = (!is_empty || is_safe).then(|| {
            let extensions = self.extensions.clone();
            div()
                .w_full()
                .pt(cx.space(0.9))
                .flex()
                .items_center()
                .gap(cx.space(1.2))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_weight(FontWeight::MEDIUM).child("Safe mode"))
                        .child(quiet(
                            "This window shows nothing of them. Agents still have their tools.",
                            cx,
                        )),
                )
                .child(
                    Switch::new("safe-mode")
                        .checked(is_safe)
                        .small()
                        .accessibility_label("Safe mode")
                        .on_change(move |is_safe: &bool, _, cx| {
                            extensions.update(cx, |it, cx| it.set_safe(*is_safe, cx));
                        }),
                )
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .children(trouble.map(|trouble| warning(trouble, cx).py(cx.space(0.5))))
            .children(empty)
            .children(rows)
            .children(safe_mode)
    }

    fn one_of_all(&self, listed: &Listed, cx: &mut Context<Self>) -> Div {
        let name = listed.manifest.name.clone();
        let look = {
            let name = name.clone();
            cx.listener(move |this, _: &ClickEvent, window, cx| this.look_at(&name, window, cx))
        };
        let troubles = troubles(listed).into_iter();
        let troubles: Vec<Div> = troubles.map(|trouble| warning(trouble, cx)).collect();
        div()
            .w_full()
            .py(cx.space(0.7))
            .border_b_1()
            .border_color(cx.theme().border)
            .flex()
            .items_center()
            .gap(cx.space(1.2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(cx.space(0.15))
                    .child(
                        Button::new(SharedString::from(format!("about-{name}")))
                            .link()
                            .label(name)
                            .on_click(look),
                    )
                    .child(quiet(safe::line(&listed.manifest.description), cx))
                    .children(troubles),
            )
            .child(self.switch(listed, cx))
    }

    /// Which one it is. This stays where it is while the rest scrolls.
    fn head(&self, listed: &Listed, cx: &mut Context<Self>) -> Div {
        let back = Button::new("all-extensions")
            .ghost()
            .small()
            .icon(Icon::Back.in_button())
            .tooltip("All extensions")
            .on_click(cx.listener(|this, _, _, cx| {
                this.about = None;
                this.problem = None;
                this.scroll.set_offset(Point::default());
                cx.notify();
            }));
        div()
            .w_full()
            .pb(cx.space(0.7))
            .flex()
            .items_center()
            .gap(cx.space(0.5))
            .child(back)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(cx.space(1.15))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(listed.manifest.name.clone()),
            )
            .child(self.switch(listed, cx))
    }

    fn one(&self, about: &About, listed: &Listed, cx: &mut Context<Self>) -> Div {
        let name = listed.manifest.name.clone();
        let why = listed.setback.as_ref().map(|setback| {
            let why = setback.why.trim().lines().take(6);
            let why: Vec<String> = why.map(|line| quote(&safe::line(line))).collect();
            quiet(format!("\"{}\"", why.join("\n")), cx).pl(cx.space(1.5))
        });
        let troubles = troubles(listed).into_iter();
        let troubles: Vec<Div> = troubles.map(|trouble| warning(trouble, cx)).collect();
        let additions = describe_additions(&listed.manifest);
        let rights = describe_rights(&listed.manifest);
        let rights = (!rights.is_empty()).then(|| {
            let rights: Vec<Div> = rights
                .into_iter()
                .map(|right| div().pl(cx.space(1.0)).child(format!("• {right}")))
                .collect();
            div()
                .text_size(cx.small())
                .child("You've allowed it to:")
                .children(rights)
        });
        let secrets: Vec<Div> = about
            .secrets
            .iter()
            .map(|secret| self.secret(&secret.name, &secret.field, listed, cx))
            .collect();
        let versions = self.versions(about, listed, cx);
        let current = listed.version;
        let read = |what, label: &'static str, cx: &mut Context<Self>| {
            let is_shown = about.reading.as_ref().is_some_and(|it| it.what == what);
            Button::new(label)
                .outline()
                .small()
                .label(label)
                .when(is_shown, |button| button.selected(true))
                .on_click(cx.listener(move |this, _, _, cx| this.read(what, cx)))
        };
        let foot = div()
            .w_full()
            .flex()
            .gap(cx.space(0.5))
            .child(read(What::Code(current), "Code", cx))
            .child(read(What::Log, "Log", cx))
            .child(div().flex_1())
            .child(
                Button::new("remove")
                    .ghost()
                    .small()
                    .label("Remove…")
                    .disabled(self.is_busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.ask_to_remove(name.clone(), window, cx);
                    })),
            );
        let reading = about.reading.as_ref().map(|reading| {
            div()
                .w_full()
                .h(cx.space(READING))
                .rounded(cx.theme().radius)
                .border_1()
                .border_color(cx.theme().border)
                .overflow_hidden()
                .child(reading.text.clone())
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(cx.space(0.7))
            .child(quiet(
                safe::text(&listed.manifest.description).into_owned(),
                cx,
            ))
            .children(troubles)
            .children(why)
            .children(secrets)
            .children(additions.map(|additions| div().text_size(cx.small()).child(additions)))
            .children(rights)
            .child(versions)
            .child(foot)
            .children(reading)
    }

    fn secret(
        &self,
        name: &str,
        field: &Entity<InputState>,
        listed: &Listed,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_missing = listed.missing_secrets.iter().any(|missing| missing == name);
        let mut needs = listed.manifest.needs.secrets.iter();
        let need = needs.find(|need| need.name == name);
        let receiver = need.map(|need| need.receiver()).unwrap_or_default();
        let text = match is_missing {
            true if self.extensions.read(cx).has_plain_secrets() => {
                format!("It only goes to {receiver}. {PLAIN_SECRETS}")
            }
            true => format!("It only goes to {receiver}."),
            false => format!("It has one, for {receiver}. Another one takes its place."),
        };
        let save = {
            let name = name.to_owned();
            cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.save_secret(&name, window, cx);
            })
        };
        let forget = (!is_missing).then(|| {
            let name = name.to_owned();
            Button::new(SharedString::from(format!("forget-{name}")))
                .ghost()
                .small()
                .label("Forget it")
                .disabled(self.is_busy)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_secret(&name, None, window, cx);
                }))
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(cx.space(0.3))
            .child(div().font_weight(FontWeight::MEDIUM).child(name.to_owned()))
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(cx.space(0.5))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(field).small().aria_label(name.to_owned())),
                    )
                    .child(
                        Button::new(SharedString::from(format!("save-{name}")))
                            .outline()
                            .small()
                            .label("Save")
                            .disabled(self.is_busy)
                            .on_click(save),
                    )
                    .children(forget),
            )
            .child(quiet(text, cx))
    }

    fn versions(&self, about: &About, listed: &Listed, cx: &mut Context<Self>) -> Div {
        let versions = about.versions.as_deref().unwrap_or_default();
        let shown = match about.has_all {
            true => versions.len(),
            false => FEW.min(versions.len()),
        };
        let rows: Vec<Div> = versions[..shown]
            .iter()
            .map(|version| self.version(about, version, listed, cx))
            .collect();
        let more = (shown < versions.len()).then(|| {
            Button::new("all-versions")
                .link()
                .small()
                .label(format!("Show all {}", versions.len()))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(about) = &mut this.about {
                        about.has_all = true;
                    }
                    cx.notify();
                }))
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_start()
            .border_t_1()
            .border_color(cx.theme().border)
            .children(rows)
            .children(more)
    }

    fn version(
        &self,
        about: &About,
        version: &ListedVersion,
        listed: &Listed,
        cx: &mut Context<Self>,
    ) -> Div {
        let number = version.number;
        let is_current = number == listed.version;
        let button = |id: &str, label: &'static str| {
            Button::new(SharedString::from(format!("{id}-{number}")))
                .outline()
                .xsmall()
                .label(label)
        };
        let changes = version.follows.map(|before| {
            let what = What::Changes(before, number);
            let is_shown = about.reading.as_ref().is_some_and(|it| it.what == what);
            button("changes", "Changes")
                .when(is_shown, |button| button.selected(true))
                .on_click(cx.listener(move |this, _, _, cx| this.read(what, cx)))
        });
        let name = listed.manifest.name.clone();
        let versions = about.versions.iter().flatten();
        let has_older = versions
            .filter(|it| it.number < number)
            .any(|it| it.broken.is_none());
        let (is_useful, label, change) = match is_current {
            true => (has_older, "Undo", ExtensionChange::Undo),
            false => {
                let change = ExtensionChange::Version(number);
                (version.broken.is_none(), "Use this one", change)
            }
        };
        let seen = listed.version;
        let takes = is_useful.then(|| {
            button("use", label)
                .disabled(self.is_busy)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.change(&name, change, Some(seen), window, cx);
                }))
        });
        let head = format!("{}, {}", ago(version.created), author(&version.author));
        let change = version.change.trim();
        let change = (!change.is_empty()).then(|| {
            div()
                .text_size(cx.small())
                .child(quoted(&safe::line(change)))
        });
        let found = version.changes.iter();
        let found: Vec<Div> = found.map(|text| quiet(sepulkits(text), cx)).collect();
        let setback = listed.setback.as_ref();
        let is_above = setback.is_some_and(|setback| setback.version == number);
        let broken = version.broken.as_ref().map(|why| {
            let why = why.lines().next().unwrap_or_default();
            let text = match is_above {
                true => "It didn't work.".to_owned(),
                false => format!("It didn't work: {}", quoted(&safe::line(why))),
            };
            warning(text, cx)
        });
        div()
            .w_full()
            .py(cx.space(0.5))
            .flex()
            .items_start()
            .gap(cx.space(0.8))
            .child(
                div()
                    .flex_none()
                    .w(cx.space(2.2))
                    .child(number.to_string())
                    .when(is_current, |number| {
                        let color = cx.theme().primary;
                        let mark = div().text_size(cx.small()).text_color(color).child("on");
                        number.font_weight(FontWeight::BOLD).child(mark)
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(cx.space(0.1))
                    .child(div().text_size(cx.small()).child(head))
                    .children(change)
                    .children(found)
                    .children(broken),
            )
            .children(changes)
            .children(takes)
    }
}

impl Render for Manage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let most = window.viewport_size().height * 0.72;
        let (head, page, most) = match (&self.about, self.listed(cx)) {
            (Some(about), Some(listed)) => (
                Some(self.head(&listed, cx)),
                self.one(about, &listed, cx),
                most - cx.space(2.5),
            ),
            _ => (None, self.all(cx), most),
        };
        let problem = self.problem.clone().map(|problem| {
            let problem = safe::text(&problem).into_owned();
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
            // It saves a secret, and doesn't close the page.
            .on_action(|_: &Enter, _, _| {})
            .children(head)
            .children(problem)
            .child(
                div()
                    .id("extensions")
                    .w_full()
                    .max_h(most)
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(page),
            )
    }
}
