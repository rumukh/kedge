//! Models of companies that know the user by a key: where the user enters one, and what becomes of it.
//!
//! A key only goes in one direction, from the field to the host. From the moment it's sent, nothing in the window has
//! it any more, not even the history of the field. So if something is wrong with it, the user enters it once more.

use futures_util::future::BoxFuture;
use gpui_kit::{
    Action, AnyElement, App, AppContext as _, Context, Div, Entity, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    base::TestSupportExt as _,
    component::{
        ActiveTheme as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        input::{Enter, Input, InputContentType, InputEvent, InputState},
    },
    div,
};
use sepulkit_link::{
    client::Failure,
    extension::{HOST, ModelSource},
    extensions::PLAIN_SECRETS,
    sources::{ADD_SOURCE, AddSource, KeyPage, NameSource, SourceOffer, TRY_SOURCE, TriedSource},
};
use sepulkit_panels::door::Door;
use sepulkit_transcript::safe;

use super::{
    files::open_address,
    hosts::Hosts,
    look::{Look as _, small_button},
};
use crate::{host::Host, key::HostId, notice::page};

#[cfg(test)]
mod tests;

/// The user wants to enter a key.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = sepulkit, no_json)]
pub struct EnterKey {
    /// Where the agents work that get these models.
    pub host: HostId,
    /// The ID of the one that it's for. Without it, the user says that first.
    pub source: Option<String>,
}

/// Somebody who knows the user by a key, or could.
#[derive(Clone, Debug)]
struct Company {
    id: String,
    name: String,
    /// Which models they have. `None` if the user has a key already, which this one replaces.
    about: Option<String>,
    keys: KeyPage,
    is_plain: bool,
}

impl From<&SourceOffer> for Company {
    fn from(offer: &SourceOffer) -> Self {
        Self {
            id: offer.id.clone(),
            name: safe::title(&offer.name),
            about: Some(safe::title(&offer.about)),
            keys: offer.keys.clone(),
            is_plain: offer.is_plain,
        }
    }
}

impl Company {
    /// `None` if it has no key.
    fn known(source: &ModelSource) -> Option<Self> {
        Some(Self {
            id: source.id.clone(),
            name: safe::title(&source.name),
            about: None,
            keys: source.keys.clone()?,
            // The user has read that before.
            is_plain: false,
        })
    }

    fn find(host: &Host, id: &str) -> Option<Self> {
        let about = host.about.as_ref()?;
        let known = about.sources.iter().find(|it| it.id == id);
        let offer = || about.offers.iter().find(|it| it.id == id);
        known
            .and_then(Self::known)
            .or_else(|| offer().map(Self::from))
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Step {
    /// The user enters the key. Maybe the last one had this problem.
    Enter(Option<SharedString>),
    /// The host asks the company which models it has.
    Asks,
    /// The host has the key, and tries one of the models.
    Tries,
    /// This is what has come of that.
    Tried(Result<SharedString, SharedString>),
}

pub struct KeyEntry {
    hosts: Entity<Hosts>,
    host: HostId,
    door: Door,
    /// `None` as long as the user hasn't said which one.
    company: Option<Company>,
    field: Entity<InputState>,
    _heard: Subscription,
    step: Step,
    /// Has the keys while there's no field.
    focus: FocusHandle,
}

/// Asks for a key.
pub fn enter(hosts: &Entity<Hosts>, wanted: &EnterKey, window: &mut Window, cx: &mut App) {
    let door = Door::new(hosts.read(cx).get(&wanted.host).link.clone());
    enter_through(door, hosts, wanted, window, cx);
}

fn enter_through(
    door: Door,
    hosts: &Entity<Hosts>,
    wanted: &EnterKey,
    window: &mut Window,
    cx: &mut App,
) -> Entity<KeyEntry> {
    let page = KeyEntry::new(door, hosts, wanted, window, cx);
    show(&page, window, cx);
    page.update(cx, |page, cx| {
        if page.company.is_some() {
            page.focus_field(window, cx);
        }
    });
    page
}

/// Shows whether the models of this source work.
pub fn try_out(
    hosts: &Entity<Hosts>,
    host: &HostId,
    source: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let door = Door::new(hosts.read(cx).get(host).link.clone());
    let wanted = EnterKey {
        host: host.clone(),
        source: Some(source.to_owned()),
    };
    let page = KeyEntry::new(door, hosts, &wanted, window, cx);
    show(&page, window, cx);
    page.update(cx, |page, cx| page.try_out(window, cx));
}

/// Whoever moves the keys into it has to do that afterwards, because it remembers where they were before.
fn show(page: &Entity<KeyEntry>, window: &mut Window, cx: &mut App) {
    let page = page.clone();
    window.open_dialog(cx, move |dialog, _, cx| {
        let (title, width) = (page.read(cx).title(cx), cx.space(38.0));
        let shown = page.clone();
        dialog
            .title(title)
            .width(width)
            // A click next to it would throw away what the user has entered.
            .overlay_closable(false)
            .on_ok(move |_, _, cx| matches!(shown.read(cx).step, Step::Tried(_)))
            .child(page.clone())
    });
}

impl KeyEntry {
    fn new(
        door: Door,
        hosts: &Entity<Hosts>,
        wanted: &EnterKey,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let there = hosts.read(cx).get(&wanted.host);
        let source = wanted.source.as_ref();
        let company = source.and_then(|source| Company::find(there, source));
        cx.new(|cx| {
            let (field, heard) = Self::new_field(window, cx);
            Self {
                hosts: hosts.clone(),
                host: wanted.host.clone(),
                door,
                company,
                field,
                _heard: heard,
                step: Step::Enter(None),
                focus: cx.focus_handle(),
            }
        })
    }

    fn new_field(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Subscription) {
        let field = cx.new(|cx| InputState::new(window, cx).masked(true));
        let heard = cx.subscribe_in(&field, window, |this, _, event, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.send(window, cx);
            }
        });
        (field, heard)
    }

    fn focus_field(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| field.focus(window, cx));
    }

    fn title(&self, cx: &App) -> SharedString {
        let on = self.hosts.read(cx).get(&self.host).on();
        match &self.company {
            Some(company) => format!("{}{on}", company.name).into(),
            None => format!("Models of another company{on}").into(),
        }
    }

    fn choose(&mut self, company: Company, window: &mut Window, cx: &mut Context<Self>) {
        self.company = Some(company);
        self.step = Step::Enter(None);
        self.focus_field(window, cx);
        cx.notify();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(company), Step::Enter(_)) = (&self.company, &self.step) else {
            return;
        };
        let key = self.field.read(cx).value().trim().to_owned();
        if key.is_empty() {
            self.step = Step::Enter(Some("Enter the key first.".into()));
            return cx.notify();
        }
        let params = AddSource {
            channel: HOST.into(),
            source: company.id.clone(),
            key,
        };
        // If there's no connection, nobody wants this to happen later.
        let added = self.door.ask_now::<ModelSource>(ADD_SOURCE, &params);
        drop(params);
        (self.field, self._heard) = Self::new_field(window, cx);
        self.step = Step::Asks;
        self.wait(added, window, cx, |this, added, window, cx| match added {
            Ok(_) => this.try_out(window, cx),
            Err(problem) => {
                this.step = Step::Enter(Some(said(&problem.to_string())));
                this.focus_field(window, cx);
            }
        });
    }

    /// Whether everything works that an agent needs.
    fn try_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(company) = &self.company else { return };
        let params = NameSource {
            channel: HOST.into(),
            source: company.id.clone(),
        };
        // Each time costs something, so it's never sent again by itself.
        let tried = self.door.ask_now::<TriedSource>(TRY_SOURCE, &params);
        self.step = Step::Tries;
        self.wait(tried, window, cx, |this, tried, _, _| {
            this.step = Step::Tried(match tried {
                Ok(tried) => Ok(said(&tried.words())),
                Err(problem) => Err(said(&problem.to_string())),
            });
        });
    }

    fn wait<T: 'static>(
        &mut self,
        answer: BoxFuture<'static, Result<T, Failure>>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<T, Failure>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        window.focus(&self.focus, cx);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            // The user may have closed it in the meantime. Then the settings say what has come of it.
            let _ = this.update_in(cx, |this, window, cx| {
                then(this, answer, window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

/// A host on another device can say anything.
fn said(text: &str) -> SharedString {
    safe::message(text).into_owned().into()
}

fn quiet(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(cx.small())
        .text_color(cx.quiet())
        .child(text.into())
}

/// What's going on, or what has come of it. It comes while the user waits, so a screen reader has to say it.
fn news(text: SharedString, role: Role, cx: &App) -> impl IntoElement {
    let news = div().id("news").test_support().role(role);
    news.aria_label(text.clone())
        .text_size(cx.small())
        .text_color(match role {
            Role::Alert => cx.theme().danger,
            _ => cx.theme().foreground,
        })
        .child(text)
}

/// How it looks.
impl KeyEntry {
    fn companies(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let host = self.hosts.read(cx).get(&self.host);
        let offers = host.about.iter().flat_map(|about| &about.offers);
        let offers: Vec<Company> = offers.map(Company::from).collect();
        if offers.is_empty() {
            let text = "You have all that there are. The settings say how they're doing.";
            return vec![quiet(text, cx).into_any_element()];
        }
        let rows = offers.into_iter().map(|company| {
            let about = company.about.clone().unwrap_or_default();
            let button = Button::new(SharedString::from(format!("choose-{}", company.id)))
                .outline()
                .small()
                .label(format!("Use {}…", company.name));
            let text = div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(company.name.clone()),
                )
                .child(quiet(first_letter_up(&about), cx));
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(cx.space(1.0))
                .child(text)
                .child(button.on_click(cx.listener(move |this, _, window, cx| {
                    this.choose(company.clone(), window, cx);
                })))
                .into_any_element()
        });
        rows.collect()
    }

    fn form(
        &self,
        company: &Company,
        problem: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Company { name, keys, .. } = company;
        let about = match &company.about {
            Some(about) => format!(
                "With a key of your own, your agents can use the models of {name}: {about}. You pay {name} for that, and \
                 it gets to read what your agents work on."
            ),
            None => {
                format!("This takes the place of the key that you've entered for {name} before.")
            }
        };
        let get = match page(&keys.address) {
            Some(page) => Button::new("get-key")
                .link()
                .small()
                .label(format!("Make a key at {}", page.name))
                .on_click(move |_, _, cx| open_address(&page.address, cx))
                .into_any_element(),
            None => {
                quiet(said(&format!("You make a key at {}", keys.address)), cx).into_any_element()
            }
        };
        let label = format!("Your key for {name}");
        let save = Button::new("save-key")
            .primary()
            .small()
            .label(if company.about.is_some() {
                "Add"
            } else {
                "Save"
            })
            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)));
        let field = Input::new(&self.field)
            .small()
            .content_type(InputContentType::Password)
            .aria_label(label.clone());
        let field = div()
            .w_full()
            .flex()
            .items_center()
            .gap(cx.space(0.5))
            .child(div().flex_1().min_w_0().child(field))
            .child(save);
        let field = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(cx.space(0.3))
            .child(
                div()
                    .text_size(cx.small())
                    .font_weight(FontWeight::MEDIUM)
                    .child(label),
            )
            .child(field)
            .children(problem.map(|problem| news(problem, Role::Alert, cx)));
        let plain = company.is_plain.then(|| quiet(PLAIN_SECRETS, cx));
        let advice = div()
            .w_full()
            .flex()
            .flex_col()
            .items_start()
            .gap(cx.space(0.2))
            .child(get)
            .child(quiet(said(&keys.advice), cx));
        let all = [
            Some(div().text_size(cx.small()).child(about)),
            Some(advice),
            Some(field),
            plain,
        ];
        let all = all.into_iter().flatten();
        all.map(IntoElement::into_any_element).collect()
    }

    fn result(
        &self,
        company: &Company,
        result: &Result<SharedString, SharedString>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let text = match result {
            Ok(works) => div()
                .child(news(works.clone(), Role::Status, cx))
                .child(quiet(
                    "You find its models in the list below the prompt.",
                    cx,
                )),
            Err(problem) => div().child(news(problem.clone(), Role::Alert, cx)),
        };
        let done = Button::new("done")
            .primary()
            .small()
            .label("Done")
            .on_click(|_, window, cx| window.close_dialog(cx));
        let source = company.id.clone();
        let others = result.is_err().then(|| {
            let again = cx.listener(|this, _, window, cx| this.try_out(window, cx));
            let other = cx.listener(move |this, _, window, cx| {
                let host = this.hosts.read(cx).get(&this.host);
                // By now, it's one that has a key.
                if let Some(company) = Company::find(host, &source) {
                    this.choose(company, window, cx);
                }
            });
            [
                small_button("try-again", "Try again", again),
                small_button("other-key", "Enter another key", other),
            ]
        });
        let buttons = div()
            .w_full()
            .flex()
            .justify_end()
            .gap(cx.space(0.5))
            .children(others.into_iter().flatten())
            .child(done);
        vec![text.into_any_element(), buttons.into_any_element()]
    }
}

/// What a company has comes in the middle of a sentence, too.
fn first_letter_up(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|first| first.to_uppercase().to_string());
    first.unwrap_or_default() + letters.as_str()
}

impl Render for KeyEntry {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let all = match (self.company.clone(), self.step.clone()) {
            (None, _) => self.companies(cx),
            (Some(company), Step::Enter(problem)) => self.form(&company, problem, cx),
            (Some(company), Step::Asks) => {
                let text = format!("Asking {} which models it has for you …", company.name);
                vec![news(text.into(), Role::Status, cx).into_any_element()]
            }
            (Some(company), Step::Tries) => {
                let text = format!(
                    "Trying one of the models of {}. That costs less than a cent …",
                    company.name
                );
                vec![news(text.into(), Role::Status, cx).into_any_element()]
            }
            (Some(company), Step::Tried(result)) => self.result(&company, &result, cx),
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(cx.space(0.9))
            .text_size(cx.theme().font_size)
            .track_focus(&self.focus)
            // It sends the key, and doesn't close the page.
            .on_action(|_: &Enter, _, _| {})
            .children(all)
    }
}
