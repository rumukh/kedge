//! A list over the window, to choose something from.

use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Styled as _, Subscription, Window, component::ActiveTheme as _, deferred,
    div,
};

use super::Frame;
use crate::view::{
    choices::{Choice, Choices, Event},
    look::Look as _,
};

pub struct Picker {
    placeholder: &'static str,
    choices: Entity<Choices>,
    _heard: Subscription,
}

impl Frame {
    /// `chosen` gets the place of what the user takes. Asking for the same list again closes it.
    pub(super) fn pick(
        &mut self,
        placeholder: &'static str,
        choices: Vec<Choice>,
        chosen: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_viewer(window, cx);
        let is_open = |open: &Picker| open.placeholder == placeholder;
        if self.picker.as_ref().is_some_and(is_open) {
            return self.close_picker(window, cx);
        }
        let choices = cx.new(|cx| Choices::new(placeholder, choices, window, cx));
        let heard = cx.subscribe_in(
            &choices,
            window,
            move |this, _, event, window, cx| match event {
                Event::Chosen(index) => {
                    this.close_picker(window, cx);
                    chosen(this, *index, window, cx);
                }
                Event::Moved => {}
                Event::Left => this.close_picker(window, cx),
            },
        );
        choices.update(cx, |choices, cx| choices.focus(window, cx));
        self.picker = Some(Picker {
            placeholder,
            choices,
            _heard: heard,
        });
        cx.notify();
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = self.picker.take();
        // Otherwise, somebody else has the keys by now.
        if picker.is_some_and(|picker| picker.choices.read(cx).has_focus(window, cx)) {
            self.focus_pane(window, cx);
        }
        cx.notify();
    }

    pub(super) fn picker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picker = self.picker.as_ref()?;
        let theme = cx.theme();
        let list = div()
            .w(cx.space(40.0))
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_picker(window, cx)))
            .child(picker.choices.clone());
        let layer = div()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_start()
            .pt(cx.space(5.0))
            .px(cx.space(0.6))
            .child(list);
        Some(deferred(layer).with_priority(2).into_any_element())
    }
}
