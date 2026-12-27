//! All commands and their keys in one list. Whoever forgets a key finds it here, and whoever
//! doesn't like keys can do without them.

use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Styled as _, Subscription, Window, component::ActiveTheme as _, deferred,
    div,
};

use super::Frame;
use crate::view::{
    choices::{Choice, Choices, Event},
    commands::{COMMANDS, HINTS, describe},
    look::Look as _,
};

pub struct Palette {
    choices: Entity<Choices>,
    _heard: Subscription,
}

impl Frame {
    pub(super) fn show_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            return self.close_palette(window, cx);
        }
        let commands = COMMANDS.iter().map(|command| Choice {
            label: command.name.into(),
            note: describe_all(command.keys).into(),
            group: command.group.into(),
            ..Choice::default()
        });
        let hints = HINTS.iter().map(|hint| Choice {
            label: hint.name.into(),
            note: hint.keys.into(),
            group: hint.group.into(),
            ..Choice::default()
        });
        let all = commands.chain(hints).collect();
        let choices = cx.new(|cx| Choices::new("Find a command or a key", all, window, cx));
        let heard = cx.subscribe_in(&choices, window, |this, _, event, window, cx| match event {
            Event::Chosen(index) => {
                this.close_palette(window, cx);
                if let Some(command) = COMMANDS.get(*index) {
                    window.dispatch_action((command.action)(), cx);
                }
            }
            Event::Moved => {}
            Event::Left => this.close_palette(window, cx),
        });
        choices.update(cx, |choices, cx| choices.focus(window, cx));
        self.palette = Some(Palette {
            choices,
            _heard: heard,
        });
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        self.focus_pane(window, cx);
        cx.notify();
    }

    pub(super) fn palette(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let palette = self.palette.as_ref()?;
        let theme = cx.theme();
        let list = div()
            .w(cx.space(40.0))
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_palette(window, cx)))
            .child(palette.choices.clone());
        let layer = div()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_start()
            .pt(cx.space(5.0))
            .child(list);
        Some(deferred(layer).with_priority(2).into_any_element())
    }
}

fn describe_all(keys: &'static [&'static str]) -> String {
    let keys: Vec<String> = keys.iter().map(|keys| describe(keys)).collect();
    keys.join(" or ")
}
