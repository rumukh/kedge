//! Prompts that wait: which ones there are, when the agent gets them, and what can be done with
//! them.

use ahp_types::state::{Message, PendingMessage};
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Div, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Svg, Window,
    base::TestSupportExt as _,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    div,
    prelude::FluentBuilder as _,
};

use super::{Pane, When};
use crate::{
    automations,
    outbox::Sending,
    view::{
        commands,
        icon::Icon,
        look::{Look as _, explain},
    },
    waiting::{is_for_run, waits_for},
    words,
};

const CHANGE: (Icon, &str) = (Icon::Pencil, "Change  Enter");
const REMOVE: (Icon, &str) = (Icon::Close, "Remove  Delete");

/// Why one for now isn't with the agent yet.
const NOT_YET: &str = "The model can't take it while it's thinking or writing. The agent gets it before \
                       its next step.";

/// As many characters as could fit into a line.
const LINE: usize = 160;

pub struct Waiting {
    /// The one that keys do something with.
    selected: usize,
    focus: FocusHandle,
}

impl Waiting {
    pub fn new(cx: &mut Context<Pane>) -> Self {
        Self {
            selected: 0,
            focus: cx.focus_handle(),
        }
    }
}

/// What the user does with them.
impl Pane {
    /// The names of the prompts in the list: those that wait at the host, and those that it doesn't
    /// have yet.
    fn listed(&self, cx: &App) -> Vec<String> {
        let waiting = self.all_waiting(cx).into_iter();
        let waiting = waiting.map(|waiting| waiting.id.clone());
        let sending = self.outbox.slow(self.state(cx));
        waiting
            .chain(sending.map(|sending| sending.name.clone()))
            .collect()
    }

    pub fn focus_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.listed(cx).len();
        if count > 0 && self.host(cx).can_change() {
            // It's the one next to the editor.
            self.waiting.selected = count - 1;
            window.focus(&self.waiting.focus, cx);
            cx.notify();
        }
    }

    fn select_waiting(&mut self, is_next: bool, window: &mut Window, cx: &mut Context<Self>) {
        let last = self.listed(cx).len().saturating_sub(1);
        let selected = self.waiting.selected.min(last);
        if is_next && selected == last {
            self.focus_editor(window, cx);
        }
        self.waiting.selected = match is_next {
            true => (selected + 1).min(last),
            false => selected.saturating_sub(1),
        };
        cx.notify();
    }

    pub fn focus_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.editor.focus_handle(cx), cx);
    }

    fn selected_waiting(&self, cx: &App) -> Option<String> {
        let listed = self.listed(cx);
        let last = listed.len().checked_sub(1)?;
        listed.into_iter().nth(self.waiting.selected.min(last))
    }

    /// What the user has made of a waiting prompt, if that's still on its way.
    fn new_version(&self, waiting: &PendingMessage) -> Option<&Sending> {
        self.outbox.find(&waiting.id)
    }

    /// One that the user can do something with. If there's a new version of it on its way, the old
    /// one would come back.
    fn settled(&self, id: &str, cx: &App) -> Option<PendingMessage> {
        let waiting = self.find_waiting(id, cx);
        let waiting = waiting.filter(|waiting| self.new_version(waiting).is_none());
        waiting.cloned()
    }

    /// Loads it into the editor. The draft comes back afterwards.
    fn change_waiting(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let is_connected = self.host(cx).is_connected();
        let chat = self.state(cx);
        let Some(prompt) = self.outbox.hold(id, chat, is_connected) else {
            return;
        };
        self.editor
            .update(cx, |editor, cx| editor.change(id, prompt, cx));
        self.focus_editor(window, cx);
        cx.notify();
    }

    fn remove_waiting(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.outbox.find(id).is_some() {
            return self.take_back(id, cx);
        }
        let Some(waiting) = self.settled(id, cx) else {
            return;
        };
        let when = When::of(waiting.kind);
        let (link, chat, id) = (self.host(cx).link.clone(), self.chat.clone(), id.to_owned());
        self.try_to(
            async move { link.remove_waiting(&chat, &id, when).await },
            cx,
        );
    }

    /// The ones for now always go first, so a prompt can't change places with one of the others.
    fn neighbour(&self, id: &str, is_next: bool, cx: &App) -> Option<(usize, usize)> {
        let waiting = self.all_waiting(cx);
        let here = waiting.iter().position(|waiting| waiting.id == id)?;
        let there = if is_next {
            here + 1
        } else {
            here.checked_sub(1)?
        };
        let when = |index: usize| Some(When::of(waiting.get(index)?.kind));
        (when(here)? == when(there)?).then_some((here, there))
    }

    fn move_waiting(&mut self, id: &str, is_next: bool, cx: &mut Context<Self>) {
        let Some((here, there)) = self.neighbour(id, is_next, cx) else {
            return;
        };
        let waiting = self.all_waiting(cx).into_iter();
        let mut order: Vec<String> = waiting.map(|waiting| waiting.id.clone()).collect();
        order.swap(here, there);
        self.waiting.selected = there;
        let (link, chat) = (self.host(cx).link.clone(), self.chat.clone());
        self.try_to(async move { link.order_waiting(&chat, order).await }, cx);
    }

    fn change_when(&mut self, id: &str, when: When, cx: &mut Context<Self>) {
        let Some(waiting) = self.settled(id, cx) else {
            return;
        };
        let (link, chat) = (self.host(cx).link.clone(), self.chat.clone());
        let change = async move {
            let PendingMessage { id, message, .. } = &waiting;
            link.change_waiting(&chat, id, message, when).await
        };
        self.try_to(change, cx);
    }

    /// Whether it only goes on once the user says so: they've stopped the agent, or it has failed.
    fn is_held(&self, waiting: &PendingMessage, cx: &App) -> bool {
        self.extra(cx).held.contains(&waiting.id)
    }

    /// After a stop or a failure, prompts wait until the user says so.
    fn start_waiting(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(PendingMessage { id, message, .. }) = self.settled(id, cx) else {
            return;
        };
        let (link, chat) = (self.host(cx).link.clone(), self.chat.clone());
        let start = async move { link.start_waiting(&chat, &id, message).await };
        self.try_to(start, cx);
    }
}

/// How they look.
impl Pane {
    pub(super) fn waiting_prompts(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let waiting: Vec<PendingMessage> = {
            let waiting = self.all_waiting(cx).into_iter();
            waiting.cloned().collect()
        };
        let count = self.listed(cx).len();
        if count == 0 {
            return None;
        }
        let has_focus = self.waiting.focus.is_focused(window);
        let selected = has_focus.then(|| self.waiting.selected.min(count - 1));
        let rows = waiting.iter().enumerate();
        let mut rows: Vec<AnyElement> = rows
            .map(|(index, waiting)| {
                self.waiting_prompt(index, waiting, selected == Some(index), cx)
            })
            .collect();
        let sending = self.outbox.slow(self.state(cx)).map(|sending| {
            let line = (sending.name.clone(), sending.line.clone());
            (line, sending.when, self.on_its_way(sending, cx))
        });
        for ((name, line), when, note) in sending.collect::<Vec<_>>() {
            let index = rows.len();
            let row = self.waiting_line(self.sign(when, cx), line.into(), cx);
            let row = row.child(self.note(index, note, None, cx));
            rows.push(self.sending_prompt(index, name, row, selected == Some(index), cx));
        }
        let theme = cx.theme();
        let list = div()
            .id("waiting")
            .key_context(commands::WAITING)
            .track_focus(&self.waiting.focus)
            .mx(cx.space(0.8))
            .py(cx.space(0.25))
            .max_h(cx.space(12.0))
            .overflow_y_scroll()
            .rounded_t(theme.radius_lg)
            .border_1()
            .border_b_0()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .text_size(cx.small())
            .on_action(cx.listener(|this, _: &commands::Previous, window, cx| {
                this.select_waiting(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::Next, window, cx| {
                this.select_waiting(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::Leave, window, cx| {
                this.focus_editor(window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::Choose, window, cx| {
                if let Some(id) = this.selected_waiting(cx) {
                    this.change_waiting(&id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &commands::MoveUp, _, cx| {
                if let Some(id) = this.selected_waiting(cx) {
                    this.move_waiting(&id, false, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &commands::MoveDown, _, cx| {
                if let Some(id) = this.selected_waiting(cx) {
                    this.move_waiting(&id, true, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &commands::Remove, _, cx| {
                if let Some(id) = this.selected_waiting(cx) {
                    this.remove_waiting(&id, cx);
                }
            }));
        Some(list.children(rows))
    }

    /// `start` is what comes before its text.
    fn waiting_line(&self, start: impl IntoElement, text: SharedString, cx: &App) -> Div {
        div()
            .h(cx.space(2.0))
            .flex_none()
            .px(cx.space(0.7))
            .flex()
            .items_center()
            .gap(cx.space(0.6))
            .child(start)
            .child(div().flex_1().min_w_0().truncate().child(text))
    }

    fn sign(&self, when: When, cx: &App) -> Svg {
        let icon = match when {
            When::Now => Icon::Send,
            When::Later => Icon::Later,
        };
        icon.show(cx.space(1.0), cx.quiet())
    }

    /// The same if it isn't the user's own.
    fn sign_of_automation(
        &self,
        index: usize,
        message: &Message,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let name = automations::sender(message, self.host(cx));
        div()
            .id(("automation", index))
            .test_support()
            .role(Role::Label)
            .aria_label(format!("An automation, “{name}”"))
            .flex_none()
            .max_w(cx.space(14.0))
            .flex()
            .items_center()
            .gap(cx.space(0.6))
            .text_color(cx.quiet())
            .child(Icon::Clock.show(cx.space(1.0), cx.quiet()))
            .child(div().min_w_0().truncate().child(name))
    }

    /// What it waits for, and maybe why.
    fn note(
        &self,
        index: usize,
        text: SharedString,
        why: Option<&'static str>,
        cx: &App,
    ) -> impl IntoElement + use<> {
        div()
            .id(("waits-for", index))
            .test_support()
            .role(Role::Label)
            .aria_label(text.clone())
            .flex_none()
            .text_size(cx.smaller())
            .text_color(cx.quiet())
            .when_some(why, |note, why| note.tooltip(explain(why)))
            .child(text)
    }

    /// Why the host doesn't have it yet.
    fn on_its_way(&self, sending: &Sending, cx: &App) -> SharedString {
        let host = self.host(cx);
        if self.editor.read(cx).changing() == Some(&*sending.name) {
            return "you're changing it".into();
        }
        match &sending.problem {
            Some(problem) if sending.is_stuck || host.is_connected() => problem.into(),
            _ if host.is_connected() => "Sending…".into(),
            _ => {
                let place = host.place().unwrap_or("the host");
                let when = match host.is_locked_out() {
                    true => "when the two are paired again",
                    false => "as soon as it's there",
                };
                format!("goes to {place} {when}").into()
            }
        }
    }

    /// Turns the line of a prompt that the host doesn't have yet into one that the user can do
    /// something with.
    fn sending_prompt(
        &self,
        index: usize,
        name: String,
        line: Div,
        is_selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = SharedString::from(name);
        let change = self.button_of(&name, ("change", index), CHANGE, Self::change_waiting, cx);
        let remove = self.button_of(&name, ("remove", index), REMOVE, Self::remove_this, cx);
        let theme = cx.theme();
        line.id(("waiting", index))
            .map(|row| match is_selected {
                true => row.bg(theme.list_active),
                false => row.hover(|row| row.bg(theme.list_hover)),
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(cx.space(0.1))
                    .child(change)
                    .child(remove),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.waiting.selected = index;
                this.change_waiting(&name, window, cx);
            }))
            .into_any_element()
    }

    /// Does something with the prompt that has this name.
    fn button_of(
        &self,
        name: &SharedString,
        id: (&'static str, usize),
        (icon, tooltip): (Icon, &'static str),
        work: fn(&mut Self, &str, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Button {
        let name = name.clone();
        Button::new(id)
            .ghost()
            .xsmall()
            .tab_stop(false)
            .icon(icon.in_button())
            .tooltip(tooltip)
            .on_click(cx.listener(move |this, click: &ClickEvent, window, cx| {
                cx.stop_propagation();
                // After the first click of two, this button does something else, or it belongs to another one.
                if click.click_count() == 1 {
                    work(this, &name, window, cx);
                }
            }))
    }

    fn remove_this(&mut self, name: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.remove_waiting(name, cx);
    }

    fn waiting_prompt(
        &self,
        index: usize,
        waiting: &PendingMessage,
        is_selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let new = self.new_version(waiting);
        let when = new.map_or(When::of(waiting.kind), |new| new.when);
        let (is_held, has_turn) = (self.is_held(waiting, cx), self.turn(cx).is_some());
        let goes_on = has_turn && !is_held;
        let is_for_run = is_for_run(&waiting.message);
        let is_changing = self.editor.read(cx).changing() == Some(&*waiting.id);
        let note: SharedString = match (when, new) {
            (_, Some(new)) if new.is_slow() => self.on_its_way(new, cx),
            _ if is_changing => "you're changing it".into(),
            _ => {
                let chat = self.state(cx);
                let waits_for = chat.map(|chat| waits_for(waiting, when, chat, &self.extra(cx)));
                waits_for.unwrap_or_default().into()
            }
        };
        let comes_first = when == When::Now && goes_on;
        let note = self.note(index, note, comes_first.then_some(NOT_YET), cx);
        let id: SharedString = waiting.id.clone().into();
        let has_up = self.neighbour(&id, false, cx).is_some();
        let has_down = self.neighbour(&id, true, cx).is_some();
        let is_new = new.is_some();
        // The host has the old version, so all of this has to wait for the new one.
        let mut button =
            |name: &'static str,
             what: (Icon, &'static str),
             work: fn(&mut Self, &str, &mut Window, &mut Context<Self>)| {
                let button = self.button_of(&id, (name, index), what, work, cx);
                button.disabled(is_new)
            };
        let up = has_up.then(|| {
            button("up", (Icon::Up, "Move up  Alt+Up"), |this, id, _, cx| {
                this.move_waiting(id, false, cx);
            })
        });
        let down = has_down.then(|| {
            let what = (Icon::Down, "Move down  Alt+Down");
            button("down", what, |this, id, _, cx| {
                this.move_waiting(id, true, cx);
            })
        });
        let switch = match when {
            _ if !goes_on => button("start", (Icon::Send, "Send it"), |this, id, _, cx| {
                this.start_waiting(id, cx);
            }),
            When::Now => {
                let what = (Icon::Later, "Send it after this turn instead");
                button("when", what, |this, id, _, cx| {
                    this.change_when(id, When::Later, cx);
                })
            }
            When::Later => {
                let what = (Icon::Send, "Send it before the next step instead");
                button("when", what, |this, id, _, cx| {
                    this.change_when(id, When::Now, cx);
                })
            }
        };
        let change = self.button_of(&id, ("change", index), CHANGE, Self::change_waiting, cx);
        let remove = self.button_of(&id, ("remove", index), REMOVE, Self::remove_this, cx);
        let can_change = self.host(cx).can_change();
        let buttons = can_change.then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(cx.space(0.1))
                .children(up)
                .children(down)
                .child(switch)
                .child(change)
                .child(remove)
        });
        // One that's being removed has no text any more.
        let line = new.map(|new| new.line.clone());
        let line = line.filter(|line| !line.is_empty());
        let line = line.unwrap_or_else(|| {
            let line = words::first_line(&waiting.message.text, LINE);
            match line.is_empty() {
                true => "An image".to_owned(),
                false => line,
            }
        });
        let theme = cx.theme();
        let sign = match is_for_run {
            true => {
                let sign = self.sign_of_automation(index, &waiting.message, cx);
                sign.into_any_element()
            }
            false => self.sign(when, cx).into_any_element(),
        };
        self.waiting_line(sign, line.into(), cx)
            .id(("waiting", index))
            .when(is_changing, |row| row.text_color(cx.quiet()))
            .map(|row| match is_selected {
                true => row.bg(theme.list_active),
                false => row.hover(|row| row.bg(theme.list_hover)),
            })
            .child(note)
            .children(buttons)
            .when(can_change, |row| {
                row.on_click(cx.listener(move |this, _, window, cx| {
                    this.waiting.selected = index;
                    this.change_waiting(&id, window, cx);
                }))
            })
            .into_any_element()
    }
}
