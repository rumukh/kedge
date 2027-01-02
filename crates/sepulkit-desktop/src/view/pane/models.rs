//! The picker for the model and how hard it thinks.

use std::time::{Duration, Instant};

use ahp_types::state::SessionModelInfo;
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, ClickEvent, Context, Div, ElementId, Entity,
    InteractiveElement as _, IntoElement, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement, Styled as _, Subscription, Task, Window, anchored,
    base::TestSupportExt as _, component::ActiveTheme as _, deferred, div,
    prelude::FluentBuilder as _,
};
use sepulkit_link::{
    extension::{ModelExtra, select_model, with_context},
    sources::COPILOT,
};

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

/// How long somebody has to stop typing before the host looks for a model.
const BEFORE_SEARCH: Duration = Duration::from_millis(150);

/// So many of them come at once. Whoever doesn't see theirs then types more of its name.
const MOST_FOUND: u32 = 200;

/// The buttons below the models, as a multiple of the font's size.
const BUTTON: f32 = 1.8;

#[derive(Default)]
pub struct Models {
    menu: Option<Menu>,
    closed: Option<Instant>,
}

struct Menu {
    choices: Entity<Choices>,
    /// What's in there, in the same order. The list of the host can change in the meantime.
    models: Vec<SessionModelInfo>,
    /// The first ones are from that list, and the others from a search.
    listed: usize,
    /// What the last search was for, and as long as the host hasn't answered, the search itself.
    text: String,
    searching: Option<Task<()>>,
    /// What the user has looked at last.
    last: Option<SessionModelInfo>,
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
        let last = current.and_then(|current| self.host(cx).model(&current.id));
        let (last, models) = (last.cloned(), self.host(cx).models.clone());
        let find: SharedString = match self.host(cx).unlisted() {
            0 => "Find a model".into(),
            others => format!("Find one of {} models", models.len() + others).into(),
        };
        let all = self.choices_of(&models, cx);
        let choices = cx.new(|cx| Choices::new(find, all, window, cx).naming_groups());
        let heard = cx.subscribe_in(&choices, window, |this, _, event, window, cx| match event {
            Event::Chosen(index) => this.take_model(Some(*index), window, cx),
            Event::Moved => {
                this.find_more(cx);
                cx.notify();
            }
            Event::Left => this.close_models(window, cx),
        });
        choices.update(cx, |choices, cx| choices.focus(window, cx));
        self.models.menu = Some(Menu {
            choices,
            listed: models.len(),
            models,
            text: String::new(),
            searching: None,
            last,
            level,
            context,
            explained: None,
            _heard: heard,
        });
        cx.notify();
    }

    /// Those of each source have a head if there's more than one.
    fn choices_of(&self, models: &[SessionModelInfo], cx: &App) -> Vec<Choice> {
        let (host, current) = (self.host(cx), self.model(cx));
        let has_heads = host.has_several_sources();
        let choices = models.iter().map(|model| {
            let source = host.source_of(&model.id);
            let source = source.map_or(COPILOT, |source| &source.name);
            Choice {
                label: model.name.clone().into(),
                // That's how it's called in commands.
                words: model.id.clone().into(),
                note: size(model).into(),
                group: if has_heads { source } else { "" }.to_owned().into(),
                is_current: current.as_ref().is_some_and(|it| it.id == model.id),
                ..Choice::default()
            }
        });
        choices.collect()
    }

    /// Some sources have hundreds of models. Those that somebody has used before are in the list, and the host finds
    /// the others.
    fn find_more(&mut self, cx: &mut Context<Self>) {
        let host = self.host(cx);
        let (link, has_more) = (host.link.clone(), host.unlisted() > 0);
        let Some(menu) = &mut self.models.menu else {
            return;
        };
        let selected = menu.choices.read(cx).selected();
        let selected = selected.and_then(|index| menu.models.get(index));
        menu.last = selected.cloned().or(menu.last.take());
        let text = menu.choices.read(cx).text(cx);
        // The user may just have gone to another one.
        if !has_more || text == menu.text {
            return;
        }
        menu.text.clone_from(&text);
        if text.is_empty() {
            return self.show_found(Vec::new(), cx);
        }
        let choices = &menu.choices;
        choices.update(cx, |choices, cx| choices.set_looking(true, cx));
        menu.searching = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(BEFORE_SEARCH).await;
            let found = link.find_models(&text, MOST_FOUND).await;
            let found = found.map(|found| found.models).unwrap_or_else(|error| {
                tracing::warn!("can't look for models: {error}");
                Vec::new()
            });
            let _ = this.update(cx, |this, cx| this.show_found(found, cx));
        }));
    }

    fn show_found(&mut self, found: Vec<SessionModelInfo>, cx: &mut Context<Self>) {
        let Some(menu) = &mut self.models.menu else {
            return;
        };
        menu.searching = None;
        menu.models.truncate(menu.listed);
        let is_new = |it: &SessionModelInfo| menu.models.iter().all(|known| known.id != it.id);
        let found: Vec<_> = found.into_iter().filter(is_new).collect();
        menu.models.extend(found);
        let (choices, models) = (menu.choices.clone(), menu.models.clone());
        let all = self.choices_of(&models, cx);
        choices.update(cx, |choices, cx| {
            choices.set(all, cx);
            choices.set_looking(false, cx);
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
        let Some(info) = index.and_then(|index| menu.models.get(index)) else {
            return;
        };
        let level = menu.level.as_deref();
        let level = level.filter(|level| host::levels(info).contains(level));
        let mut model = select_model(&info.id, level);
        if let Some(context) = context(menu, &host::contexts(info)) {
            model = with_context(model, &context.tier);
        }
        if index >= Some(menu.listed) {
            let (host, info) = (self.key.host.clone(), info.clone());
            self.hosts
                .update(cx, |hosts, _| hosts.get_mut(&host).take_found(info));
        }
        if self.model(cx).as_ref() != Some(&model) {
            self.choose_model(model, cx);
        }
        self.close_models(window, cx);
        self.models.closed = None;
    }

    /// The model that the user is looking at. While the host is still searching, there may be none for a moment.
    /// What's below the list shouldn't come and go because of that.
    fn looks_at<'a>(menu: &'a Menu, cx: &App) -> Option<&'a SessionModelInfo> {
        let selected = menu.choices.read(cx).selected();
        let selected = selected.and_then(|index| menu.models.get(index));
        selected.or_else(|| menu.last.as_ref().filter(|_| menu.searching.is_some()))
    }

    /// Its levels. The first one leaves it to the model.
    fn levels(menu: &Menu, cx: &App) -> Vec<Option<String>> {
        let model = Self::looks_at(menu, cx);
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
        let levels = Self::levels(menu, cx);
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
        let contexts = Self::looks_at(menu, cx).map(host::contexts);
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

    fn thinking_line(menu: &Menu, cx: &mut Context<Self>) -> Div {
        let levels = Self::levels(menu, cx);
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

    /// What's different with the model that the user is looking at: whether the conversation would go to somebody else,
    /// whether it has to be read again, and what each token costs if the user gets a bill for that. While they go
    /// through the list, this keeps its height, so that the list above stays where it is.
    fn about_costs(&self, menu: &Menu, cx: &App) -> Option<impl IntoElement + use<>> {
        let price = self.extra(cx).cost_of_new_level;
        let price = price.filter(|price| price.nanos >= LITTLE);
        let host = self.host(cx);
        let can_move = self.start.is_none() && host.has_several_sources();
        let has_bills = host.about.as_ref().is_some_and(|it| !it.sources.is_empty());
        let lines = u8::from(price.is_some() || can_move) + u8::from(has_bills);
        if lines == 0 {
            return None;
        }
        let (model, current) = (Self::looks_at(menu, cx)?, self.model(cx));
        let is_current = current.as_ref().is_some_and(|it| it.id == model.id);
        let source = |model: &str| host.source_of(model).map_or(COPILOT, |source| &source.name);
        let goes_to =
            current.filter(|current| can_move && source(&current.id) != source(&model.id));
        let about_talk = match (goes_to, price) {
            (Some(_), price) => {
                let reads = match price {
                    Some(_) => ", which reads all of it first",
                    None => "",
                };
                let source = source(&model.id);
                Some(format!("This conversation would go to {source}{reads}."))
            }
            (None, Some(price)) if is_current => Some(format!(
                "Another level costs about {}, because the model reads everything again.",
                price.words(),
            )),
            // Nobody should think that this is free.
            (None, Some(_)) => Some("This model would have to read everything first, too.".into()),
            (None, None) => None,
        };
        let about_tokens = ModelExtra::of(model).prices.map(|prices| prices.words());
        let text = about_talk.into_iter().chain(about_tokens);
        let text = SharedString::from(text.collect::<Vec<_>>().join(" "));
        let note = note(lines, cx).id("price-of-level").test_support();
        let note = note.role(Role::Label).aria_label(text.clone());
        Some(note.child(text))
    }
    /// How long the conversation can get. With some models, a long one costs more, and the user
    /// sees how much before choosing it. The others have the same lines, so that the list above
    /// stays where it is.
    fn context_lines(menu: &Menu, cx: &mut Context<Self>) -> Option<Div> {
        let mut models = menu.models.iter();
        if models.all(|model| host::contexts(model).is_empty()) {
            return None;
        }
        let model = Self::looks_at(menu, cx);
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
        let foot = Self::looks_at(menu, cx).is_some().then(|| {
            div()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(Self::thinking_line(menu, cx))
                .children(self.about_costs(menu, cx))
                .children(Self::context_lines(menu, cx))
        });
        let theme = cx.theme();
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
            .children(foot);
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
