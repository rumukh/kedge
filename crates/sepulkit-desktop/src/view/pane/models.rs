//! The picker for the model and how hard it thinks.

use std::time::{Duration, Instant};

use ahp_types::state::SessionModelInfo;
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, ClickEvent, Context, Div, ElementId, Entity,
    InteractiveElement as _, IntoElement, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement, Styled as _, Subscription, Window, anchored,
    base::TestSupportExt as _, component::ActiveTheme as _, deferred, div,
    prelude::FluentBuilder as _,
};
use sepulkit_link::extension::{select_model, with_context};
use sepulkit_transcript::words::cost;

use super::Pane;
use crate::{
    host,
    view::{
        choices::{Choice, Choices, Event},
        commands,
        look::Look as _,
    },
    words,
};

/// A click on the button closes the menu before the button gets it. It shouldn't open it again.
const SAME_CLICK: Duration = Duration::from_millis(400);

/// In billionths. Less than this isn't worth a word.
const LITTLE: u64 = 10_000_000;

/// The buttons below the models, as a multiple of the font's size.
const BUTTON: f32 = 1.8;

#[derive(Default)]
pub struct Models {
    menu: Option<Menu>,
    closed: Option<Instant>,
}

struct Menu {
    choices: Entity<Choices>,
    /// `None` leaves it to the model.
    level: Option<String>,
    /// How long the conversation can get, if the user or the session has already said that.
    context: Option<String>,
    /// The mouse is over this one, so the menu says what it costs.
    explained: Option<String>,
    _heard: Subscription,
}

impl Pane {
    pub fn toggle_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.models.menu.is_some() {
            return self.close_models(window, cx);
        }
        if self.is_locked() {
            return;
        }
        let is_same_click = |closed: Instant| closed.elapsed() < SAME_CLICK;
        if self.models.closed.take().is_some_and(is_same_click) {
            return;
        }
        let current = self.model(cx);
        let level = current.as_ref().and_then(host::level).map(str::to_owned);
        let context = current.as_ref().and_then(|current| {
            let contexts = host::contexts(self.host(cx).model(&current.id)?);
            Some(host::context(current, &contexts)?.tier.clone())
        });
        let models = self.host(cx).models.iter().map(|model| Choice {
            label: model.name.clone().into(),
            note: size(model).into(),
            is_current: current.as_ref().is_some_and(|it| it.id == model.id),
            ..Choice::default()
        });
        let models = models.collect();
        let choices = cx.new(|cx| Choices::new("Find a model", models, window, cx));
        let heard = cx.subscribe_in(&choices, window, |this, _, event, window, cx| match event {
            Event::Chosen(index) => this.take_model(Some(*index), window, cx),
            Event::Moved => cx.notify(),
            Event::Left => this.close_models(window, cx),
        });
        choices.update(cx, |choices, cx| choices.focus(window, cx));
        self.models.menu = Some(Menu {
            choices,
            level,
            context,
            explained: None,
            _heard: heard,
        });
        cx.notify();
    }

    fn close_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let menu = self.models.menu.take();
        self.models.closed = Some(Instant::now());
        // Otherwise, somebody else has the keys by now.
        if menu.is_some_and(|menu| menu.choices.read(cx).has_focus(window, cx)) {
            self.focus_editor(window, cx);
        }
        cx.notify();
    }

    /// Without an index, it's the model that the user is looking at.
    fn take_model(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = &self.models.menu else {
            return;
        };
        let index = index.or_else(|| menu.choices.read(cx).selected());
        let model = index.and_then(|index| self.host(cx).models.get(index));
        let Some(model) = model else { return };
        let level = menu.level.as_deref();
        let level = level.filter(|level| host::levels(model).contains(level));
        let contexts = host::contexts(model);
        let mut model = select_model(&model.id, level);
        if let Some(context) = context(menu, &contexts) {
            model = with_context(model, &context.tier);
        }
        if self.model(cx).as_ref() != Some(&model) {
            self.choose_model(model, cx);
        }
        self.close_models(window, cx);
        self.models.closed = None;
    }

    /// The model that the user is looking at.
    fn looks_at<'a>(&self, menu: &Menu, cx: &'a App) -> Option<&'a SessionModelInfo> {
        let selected = menu.choices.read(cx).selected()?;
        self.host(cx).models.get(selected)
    }

    /// Its levels. The first one leaves it to the model.
    fn levels(&self, menu: &Menu, cx: &App) -> Vec<Option<String>> {
        let model = self.looks_at(menu, cx);
        let levels = model.map(host::levels).unwrap_or_default();
        if levels.is_empty() {
            return Vec::new();
        }
        let levels = levels.into_iter().map(|level| Some(level.to_owned()));
        std::iter::once(None).chain(levels).collect()
    }

    fn step_level(&mut self, is_next: bool, cx: &mut Context<Self>) {
        let Some(menu) = &self.models.menu else {
            return;
        };
        let levels = self.levels(menu, cx);
        let here = levels.iter().position(|level| *level == menu.level);
        let there = match (here, is_next) {
            (Some(here), true) => here + 1,
            (Some(here), false) => here.saturating_sub(1),
            (None, _) => 0,
        };
        if let (Some(level), Some(menu)) = (levels.into_iter().nth(there), &mut self.models.menu) {
            menu.level = level;
            cx.notify();
        }
    }

    fn step_context(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = &self.models.menu else {
            return;
        };
        let contexts = self.looks_at(menu, cx).map(host::contexts);
        let contexts = contexts.unwrap_or_default();
        let here = context(menu, &contexts);
        let here = contexts.iter().position(|context| Some(context) == here);
        let there = here.map_or(0, |here| (here + 1) % contexts.len());
        let there = contexts.into_iter().nth(there);
        if let (Some(there), Some(menu)) = (there, &mut self.models.menu) {
            menu.context = Some(there.tier);
            menu.explained = None;
            cx.notify();
        }
    }

    fn thinking_line(&self, menu: &Menu, cx: &mut Context<Self>) -> Div {
        let levels = self.levels(menu, cx);
        if levels.is_empty() {
            return line("This model has no thinking levels.", Vec::new(), "", cx);
        }
        let level = Some(&menu.level).filter(|level| levels.contains(level));
        let level = level.cloned().unwrap_or_default();
        let buttons = levels.into_iter().enumerate().map(|(index, it)| {
            let label = it.clone().unwrap_or_else(|| "default".into());
            let is_on = level == it;
            let take = cx.listener(move |this, _: &ClickEvent, window, cx| {
                if let Some(menu) = &mut this.models.menu {
                    menu.level.clone_from(&it);
                }
                this.take_model(None, window, cx);
            });
            option(("level", index), label, is_on, cx).on_click(take)
        });
        let buttons = buttons.map(IntoElement::into_any_element).collect();
        line("Thinking", buttons, "tab", cx)
    }

    /// What another level costs, if the model then has to read everything again. While the user is
    /// looking at other models, the line keeps its place, so that the list above stays where it is.
    fn price_line(&self, menu: &Menu, cx: &App) -> Option<impl IntoElement + use<>> {
        let price = self.extra(cx).cost_of_new_level?;
        let price = Some(price).filter(|price| price.nanos >= LITTLE)?;
        let current = self.model(cx)?;
        let text: SharedString = match self.looks_at(menu, cx) {
            Some(model) if model.id == current.id => format!(
                "Another level costs about {}, because the model reads everything again.",
                cost(&price),
            )
            .into(),
            // Nobody should think that this is free.
            Some(_) => "This model would have to read everything first, too.".into(),
            None => SharedString::default(),
        };
        let line = note(1, cx).id("price-of-level").test_support();
        let line = line.role(Role::Label).aria_label(text.clone());
        Some(line.child(text))
    }

    /// How long the conversation can get. With some models, a long one costs more, and the user
    /// sees how much before choosing it. The others have the same lines, so that the list above
    /// stays where it is.
    fn context_lines(&self, menu: &Menu, cx: &mut Context<Self>) -> Option<Div> {
        let mut models = self.host(cx).models.iter();
        if models.all(|model| host::contexts(model).is_empty()) {
            return None;
        }
        let model = self.looks_at(menu, cx);
        let contexts = model.map(host::contexts).unwrap_or_default();
        let chosen = context(menu, &contexts).cloned();
        let is_explained = |it: &&host::Context| Some(&it.tier) == menu.explained.as_ref();
        let explained = contexts.iter().find(is_explained).or(chosen.as_ref());
        let about: SharedString = match explained {
            Some(context) => context.about.clone().into(),
            None => "As long as this model allows. Every token costs the same.".into(),
        };
        let buttons = contexts.into_iter().enumerate().map(|(index, it)| {
            let is_on = Some(&it) == chosen.as_ref();
            let (label, tier) = (it.label, it.tier);
            let explain = {
                let tier = tier.clone();
                cx.listener(move |this, is_over: &bool, _, cx| {
                    let Some(menu) = &mut this.models.menu else {
                        return;
                    };
                    match is_over {
                        true => menu.explained = Some(tier.clone()),
                        // The mouse may already be over the next one.
                        false => {
                            menu.explained.take_if(|it| *it == tier);
                        }
                    }
                    cx.notify();
                })
            };
            let take = cx.listener(move |this, _: &ClickEvent, window, cx| {
                if let Some(menu) = &mut this.models.menu {
                    menu.context = Some(tier.clone());
                }
                this.take_model(None, window, cx);
            });
            let button = option(("context", index), label, is_on, cx);
            button.on_hover(explain).on_click(take).into_any_element()
        });
        let line = line("Context", buttons.collect(), "alt-c", cx);
        Some(div().child(line).child(note(2, cx).child(about)))
    }

    /// Above the button.
    pub(super) fn model_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.models.menu.as_ref()?;
        let thinking = self.thinking_line(menu, cx);
        let price = self.price_line(menu, cx);
        let context = self.context_lines(menu, cx);
        let theme = cx.theme();
        let foot = div()
            .border_t_1()
            .border_color(theme.border)
            .child(thinking)
            .children(price)
            .children(context);
        let menu = div()
            .w(cx.space(32.0))
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow_lg()
            .occlude()
            .key_context(commands::MODELS)
            .on_action(cx.listener(|this, _: &commands::NextLevel, _, cx| {
                this.step_level(true, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::PreviousLevel, _, cx| {
                this.step_level(false, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::NextContext, _, cx| {
                this.step_context(cx);
            }))
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_models(window, cx)))
            .child(menu.choices.clone())
            .child(foot);
        // In a small window, there isn't always enough room to the right of the button.
        let menu = anchored()
            .anchor(Anchor::BottomLeft)
            .snap_to_window_with_margin(cx.space(0.4))
            .child(menu);
        let above = div().absolute().top(-cx.space(0.4)).left_0();
        Some(
            above
                .child(deferred(menu).with_priority(1))
                .into_any_element(),
        )
    }
}

/// What the user has chosen, or what a new session gets. `None` if there's nothing to choose.
fn context<'a>(menu: &Menu, contexts: &'a [host::Context]) -> Option<&'a host::Context> {
    let is_chosen = |it: &&host::Context| Some(&it.tier) == menu.context.as_ref();
    let mut all = contexts.iter();
    let chosen = all.clone().find(is_chosen);
    let default = || all.find(|it| it.is_default).or_else(|| contexts.first());
    chosen.or_else(default)
}

/// A line below the models, with the keys that step through its buttons. It's as high without
/// buttons.
fn line(name: &'static str, buttons: Vec<AnyElement>, keys: &'static str, cx: &App) -> Div {
    let keys = match buttons.is_empty() {
        true => String::new(),
        false => commands::describe(keys),
    };
    let above = cx.space(0.4);
    div()
        .px(cx.space(0.7))
        .py(above)
        .min_h(cx.space(BUTTON) + above * 2.0)
        .flex()
        .items_center()
        .gap(cx.space(0.1))
        .text_size(cx.small())
        .child(
            div()
                .flex_none()
                .min_w(cx.space(4.2))
                .text_color(cx.quiet())
                .child(name),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_wrap()
                .gap(cx.space(0.1))
                .children(buttons),
        )
        .child(
            div()
                .flex_none()
                .text_size(cx.smaller())
                .text_color(cx.quiet())
                .child(keys),
        )
}

/// Has room for so many lines of explanation, whether it needs them or not.
fn note(lines: u8, cx: &App) -> Div {
    div()
        .h(cx.space(1.5) * f32::from(lines))
        .px(cx.space(0.7))
        .text_size(cx.smaller())
        .text_color(cx.quiet())
}

/// One of several buttons, of which one is always on.
fn option<I: Into<ElementId>, L: Into<SharedString>>(
    id: I,
    label: L,
    is_on: bool,
    cx: &App,
) -> impl StatefulInteractiveElement + IntoElement + use<I, L> {
    let theme = cx.theme();
    div()
        .id(id)
        .test_support()
        .px(cx.space(0.5))
        .h(cx.space(BUTTON))
        .flex()
        .items_center()
        .rounded(theme.radius)
        .map(|button| match is_on {
            true => button.bg(theme.list_active),
            false => button
                .text_color(cx.quiet())
                .hover(|button| button.bg(theme.list_hover)),
        })
        .child(label.into())
}

/// How much fits into it.
fn size(model: &SessionModelInfo) -> String {
    let tokens = model.max_prompt_tokens.or(model.max_context_window);
    let tokens = tokens.and_then(|tokens| u64::try_from(tokens).ok());
    tokens.map_or(String::new(), |tokens| {
        format!("{} tokens", words::tokens(tokens))
    })
}
