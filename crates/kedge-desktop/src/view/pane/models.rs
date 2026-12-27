//! The picker for the model and how hard it thinks.

use std::time::{Duration, Instant};

use ahp_types::state::SessionModelInfo;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    component::ActiveTheme as _, deferred, div, prelude::FluentBuilder as _, relative,
};
use kedge_link::extension::select_model;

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

#[derive(Default)]
pub struct Models {
    menu: Option<Menu>,
    closed: Option<Instant>,
}

struct Menu {
    choices: Entity<Choices>,
    /// `None` leaves it to the model.
    level: Option<String>,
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
            _heard: heard,
        });
        cx.notify();
    }

    fn close_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.models.menu = None;
        self.models.closed = Some(Instant::now());
        self.focus_editor(window, cx);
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
        let model = select_model(&model.id, level);
        if self.model(cx).as_ref() != Some(&model) {
            self.choose_model(model, cx);
        }
        self.close_models(window, cx);
        self.models.closed = None;
    }

    /// The levels of the model that the user is looking at. The first one leaves it to the model.
    fn levels(&self, menu: &Menu, cx: &App) -> Vec<Option<String>> {
        let selected = menu.choices.read(cx).selected();
        let model = selected.and_then(|index| self.host(cx).models.get(index));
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

    /// Above the button.
    pub(super) fn model_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.models.menu.as_ref()?;
        let levels = self.levels(menu, cx);
        let level = Some(&menu.level).filter(|level| levels.contains(level));
        let buttons: Vec<_> = levels
            .iter()
            .enumerate()
            .map(|(index, it)| {
                let theme = cx.theme();
                let is_on = level.unwrap_or(&None) == it;
                let chosen = it.clone();
                div()
                    .id(("level", index))
                    .px(cx.space(0.5))
                    .h(cx.space(1.8))
                    .flex()
                    .items_center()
                    .rounded(theme.radius)
                    .map(|button| match is_on {
                        true => button.bg(theme.list_active),
                        false => button
                            .text_color(cx.quiet())
                            .hover(|button| button.bg(theme.list_hover)),
                    })
                    .child(it.clone().unwrap_or_else(|| "default".into()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(menu) = &mut this.models.menu {
                            menu.level.clone_from(&chosen);
                        }
                        this.take_model(None, window, cx);
                    }))
            })
            .collect();
        let theme = cx.theme();
        let has_levels = !buttons.is_empty();
        let foot = div()
            .border_t_1()
            .border_color(theme.border)
            .px(cx.space(0.7))
            .py(cx.space(0.4))
            .flex()
            .items_center()
            .gap(cx.space(0.1))
            .text_size(cx.small())
            .child(
                div()
                    .flex_none()
                    .pr(cx.space(0.5))
                    .text_color(cx.quiet())
                    .child(match has_levels {
                        true => "Thinking",
                        false => "This model has no thinking levels.",
                    }),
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
            .when(has_levels, |foot| {
                foot.child(
                    div()
                        .flex_none()
                        .text_size(cx.smaller())
                        .text_color(cx.quiet())
                        .child("Tab"),
                )
            });
        let menu = div()
            .absolute()
            .bottom(relative(1.0))
            .left_0()
            .mb(cx.space(0.4))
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
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_models(window, cx)))
            .child(menu.choices.clone())
            .child(foot);
        Some(deferred(menu).with_priority(1).into_any_element())
    }
}

/// How much fits into it.
fn size(model: &SessionModelInfo) -> String {
    let tokens = model.max_prompt_tokens.or(model.max_context_window);
    let tokens = tokens.and_then(|tokens| u64::try_from(tokens).ok());
    tokens.map_or(String::new(), |tokens| {
        format!("{} tokens", words::tokens(tokens))
    })
}
