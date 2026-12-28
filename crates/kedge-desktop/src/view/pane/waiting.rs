//! Prompts that wait: which ones there are, when the agent gets them, and what can be done with
//! them.

use ahp_types::state::PendingMessage;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Div, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    div,
    prelude::FluentBuilder as _,
};

use super::{Pane, Sending, When};
use crate::{
    message,
    view::{commands, icon::Icon, look::Look as _},
    words,
};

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
    pub fn focus_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.all_waiting(cx).len();
        if count > 0 && self.host(cx).can_change() {
            // It's the one next to the editor.
            self.waiting.selected = count - 1;
            window.focus(&self.waiting.focus, cx);
            cx.notify();
        }
    }

    fn select_waiting(&mut self, is_next: bool, window: &mut Window, cx: &mut Context<Self>) {
        let last = self.all_waiting(cx).len().saturating_sub(1);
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
        let waiting = self.all_waiting(cx);
        let last = waiting.len().checked_sub(1)?;
        Some(waiting[self.waiting.selected.min(last)].id.clone())
    }

    /// What the user has made of a waiting prompt, as long as the host has the old one.
    fn new_version(&self, waiting: &PendingMessage) -> Option<&Sending> {
        let mut sending = self.sending.iter();
        sending.find(|sending| sending.replaces.as_ref() == Some(waiting))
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
        let Some(waiting) = self.settled(id, cx) else {
            return;
        };
        let prompt = message::prompt(&waiting.message);
        self.editor
            .update(cx, |editor, cx| editor.change(id, prompt, cx));
        self.focus_editor(window, cx);
        cx.notify();
    }

    fn remove_waiting(&mut self, id: &str, cx: &mut Context<Self>) {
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
        let has_focus = self.waiting.focus.is_focused(window);
        let selected = self.waiting.selected.min(waiting.len().saturating_sub(1));
        let rows: Vec<AnyElement> = waiting
            .iter()
            .enumerate()
            .map(|(index, waiting)| {
                self.waiting_prompt(index, waiting, has_focus && index == selected, cx)
            })
            .collect();
        // Only those that take a while, or the list would flicker with every prompt.
        let sending = self.sending.iter().filter(|sending| sending.is_slow());
        let sending = sending.filter(|sending| sending.replaces.is_none());
        let sending = sending.filter(|sending| !self.has_arrived(sending, cx));
        let sending: Vec<Div> = sending
            .map(|sending| self.sending_prompt(sending, cx))
            .collect();
        if rows.is_empty() && sending.is_empty() {
            return None;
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
        Some(list.children(rows).children(sending))
    }

    fn waiting_line(&self, when: When, text: SharedString, cx: &App) -> Div {
        let icon = match when {
            When::Now => Icon::Send,
            When::Later => Icon::Later,
        };
        div()
            .h(cx.space(2.0))
            .flex_none()
            .px(cx.space(0.7))
            .flex()
            .items_center()
            .gap(cx.space(0.6))
            .child(icon.show(cx.space(1.0), cx.quiet()))
            .child(div().flex_1().min_w_0().truncate().child(text))
    }

    fn note(&self, text: SharedString, cx: &App) -> Div {
        div()
            .flex_none()
            .text_size(cx.smaller())
            .text_color(cx.quiet())
            .child(text)
    }

    /// The chat already shows it, only the answer of the host isn't here yet.
    fn has_arrived(&self, sending: &Sending, cx: &App) -> bool {
        let id = sending.id.to_string();
        self.turn(cx) == Some(&*id) || self.find_waiting(&id, cx).is_some()
    }

    /// Why the host doesn't have it yet.
    fn on_its_way(&self, sending: &Sending, cx: &App) -> SharedString {
        let host = self.host(cx);
        match (&sending.problem, host.is_connected()) {
            (Some(problem), _) => problem.clone(),
            (None, true) => "Sending…".into(),
            (None, false) => {
                let host = host.place().unwrap_or("the host");
                format!("goes to {host} as soon as it's there").into()
            }
        }
    }

    fn sending_prompt(&self, sending: &Sending, cx: &App) -> Div {
        let line = self.waiting_line(sending.when, sending.line.clone(), cx);
        line.child(self.note(self.on_its_way(sending, cx), cx))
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
        let is_working = self.turn(cx).is_some();
        let is_changing = self.editor.read(cx).changing() == Some(&*waiting.id);
        let note: SharedString = match (when, new) {
            (_, Some(new)) if new.is_slow() => self.on_its_way(new, cx),
            _ if is_changing => "you're changing it".into(),
            _ if !is_working => "waits for you".into(),
            (When::Now, _) if self.is_asking(cx) => "after the answer".into(),
            (When::Now, _) => "at the next step".into(),
            (When::Later, _) => "after this turn".into(),
        };
        let id: SharedString = waiting.id.clone().into();
        let has_up = self.neighbour(&id, false, cx).is_some();
        let has_down = self.neighbour(&id, true, cx).is_some();
        let button =
            |name: &'static str,
             icon: Icon,
             tooltip: &'static str,
             work: fn(&mut Self, &str, &mut Window, &mut Context<Self>)| {
                let id = id.clone();
                Button::new((name, index))
                    .ghost()
                    .xsmall()
                    .tab_stop(false)
                    .icon(icon.in_button())
                    .disabled(new.is_some())
                    .tooltip(tooltip)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        work(this, &id, window, cx);
                    }))
            };
        let up = has_up.then(|| {
            button("up", Icon::Up, "Move up  Alt+Up", |this, id, _, cx| {
                this.move_waiting(id, false, cx);
            })
        });
        let down = has_down.then(|| {
            button(
                "down",
                Icon::Down,
                "Move down  Alt+Down",
                |this, id, _, cx| {
                    this.move_waiting(id, true, cx);
                },
            )
        });
        let switch = match when {
            _ if !is_working => button("start", Icon::Send, "Send it", |this, id, _, cx| {
                this.start_waiting(id, cx);
            }),
            When::Now => button(
                "when",
                Icon::Later,
                "Send it after this turn instead",
                |this, id, _, cx| this.change_when(id, When::Later, cx),
            ),
            When::Later => button(
                "when",
                Icon::Send,
                "Send it now instead",
                |this, id, _, cx| {
                    this.change_when(id, When::Now, cx);
                },
            ),
        };
        let change = button(
            "change",
            Icon::Pencil,
            "Change  Enter",
            Self::change_waiting,
        );
        let remove = button(
            "remove",
            Icon::Close,
            "Remove  Delete",
            |this, id, _, cx| {
                this.remove_waiting(id, cx);
            },
        );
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
                true => "An image".into(),
                false => line.into(),
            }
        });
        let theme = cx.theme();
        self.waiting_line(when, line, cx)
            .id(("waiting", index))
            .when(is_changing, |row| row.text_color(cx.quiet()))
            .map(|row| match is_selected {
                true => row.bg(theme.list_active),
                false => row.hover(|row| row.bg(theme.list_hover)),
            })
            .child(self.note(note, cx))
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
