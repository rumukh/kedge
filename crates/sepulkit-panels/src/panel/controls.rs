//! Buttons, checkboxes, choices and fields, as everywhere in the window.

use gpui_kit::{
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
    },
    prelude::*,
    *,
};
use sepulkit_link::extensions::{
    Changed, Event as Did,
    parts::{Part, Tone},
};
use sepulkit_transcript::{
    safe,
    view::{icon::Icon, parts::Control},
};

use super::Panel;
use crate::look::Look as _;

impl Panel {
    pub(super) fn show_control(
        &mut self,
        control: &Control,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ring = match control.is_current {
            true => cx.theme().ring,
            false => transparent_black(),
        };
        let around = div()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(ring);
        match control.part {
            Part::Button {
                id,
                label,
                tone,
                disabled,
                ..
            } => {
                let is_slow = self
                    .slow
                    .values()
                    .any(|event| matches!(event, Did::Click { id: slow } if slow == id));
                let button = Button::new(name(id))
                    .label(safe::line(label))
                    .small()
                    .tab_stop(false)
                    .disabled(*disabled || is_slow)
                    .when(is_slow, |button| button.icon(Icon::Clock.in_button()));
                let click = {
                    let id = id.clone();
                    cx.listener(move |this, _, window, cx| this.click(&id, window, cx))
                };
                let button = toned(button, *tone).on_click(click);
                around.child(button).into_any_element()
            }
            Part::Checkbox {
                id,
                label,
                checked,
                disabled,
            } => {
                let choose = {
                    let id = id.clone();
                    cx.listener(move |this, checked: &bool, window, cx| {
                        this.choose(&id, Changed::Checked(*checked), window, cx);
                    })
                };
                let checkbox = Checkbox::new(name(id))
                    .label(safe::text(label).into_owned())
                    .checked(self.is_checked(id, *checked))
                    .tab_stop(false)
                    .disabled(*disabled)
                    .on_change(choose);
                around.px(px(2.0)).child(checkbox).into_any_element()
            }
            Part::Select {
                id,
                label,
                value,
                choices,
                disabled,
            } => {
                let value = match self.chosen.get(id) {
                    Some(Changed::Text(chosen)) => chosen,
                    _ => value,
                };
                let chosen = choices.iter().find(|choice| choice.value == *value);
                let chosen = chosen.map_or(value, |choice| &choice.label);
                let text = format!("{}: {}", safe::line(label), safe::line(chosen));
                let open = {
                    let id = id.clone();
                    cx.listener(move |this, _, window, cx| this.open_menu(&id, window, cx))
                };
                let button = Button::new(name(id))
                    .label(text)
                    .small()
                    .outline()
                    .dropdown_caret(true)
                    .tab_stop(false)
                    .disabled(*disabled)
                    .on_click(open);
                let menu = self.menu.as_ref().filter(|menu| menu.id == *id);
                let menu = menu.map(|menu| menu.show(window));
                // Otherwise, the button would be as wide as the panel.
                let button = around.relative().child(button).children(menu);
                div().flex().child(button).into_any_element()
            }
            Part::Input {
                id,
                label,
                placeholder,
                disabled,
                ..
            } => {
                let label = safe::line(label);
                let is_beside = control.is_beside;
                // If there's no room for the label, it stands in the field.
                let hint = placeholder.as_deref().map(safe::line);
                let hint = hint.or_else(|| is_beside.then(|| label.clone()));
                let hint: SharedString = hint.unwrap_or_default().into();
                let label: SharedString = label.into();
                let above = (!is_beside && !label.is_empty()).then(|| {
                    div()
                        .text_size(cx.small())
                        .text_color(cx.quiet())
                        .child(label.clone())
                });
                let is_disabled = *disabled;
                let Some(field) = self.field(id, window, cx) else {
                    return div().into_any_element();
                };
                let field = field.show(label, hint, is_disabled, window, cx);
                div()
                    .id(name(id))
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .children(above)
                    .child(field)
                    .into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    fn is_checked(&self, id: &str, checked: bool) -> bool {
        match self.chosen.get(id) {
            Some(Changed::Checked(chosen)) => *chosen,
            _ => checked,
        }
    }

    /// The user presses it with the keyboard.
    pub(super) fn press(&mut self, control: &Part, window: &mut Window, cx: &mut Context<Self>) {
        match control {
            Part::Button {
                id,
                disabled: false,
                ..
            } => self.click(id, window, cx),
            Part::Checkbox {
                id,
                checked,
                disabled: false,
                ..
            } => {
                let checked = self.is_checked(id, *checked);
                self.choose(id, Changed::Checked(!checked), window, cx);
            }
            Part::Select {
                id,
                disabled: false,
                ..
            } => self.open_menu(id, window, cx),
            Part::Input { id, .. } => {
                if let Some(field) = self.field(id, window, cx) {
                    field.focus(window, cx);
                }
            }
            _ => {}
        }
    }
}

fn name(id: &str) -> SharedString {
    id.to_owned().into()
}

fn toned(button: Button, tone: Tone) -> Button {
    match tone {
        Tone::Normal => button.outline(),
        Tone::Muted => button.ghost(),
        Tone::Accent => button.primary(),
        Tone::Good => button.success().outline(),
        Tone::Warning => button.warning().outline(),
        Tone::Bad => button.danger().outline(),
    }
}
