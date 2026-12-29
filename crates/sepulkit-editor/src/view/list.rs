//! The list that opens after `@` and `/`.

use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, ScrollEvent, SharedString, StatefulInteractiveElement as _, Styled as _,
    accesskit::Role, canvas, component::ActiveTheme as _, div, prelude::FluentBuilder as _, px,
};

use super::{
    Editor,
    icons::{self, Icon},
};
use crate::suggest::{Choice, Trigger};

/// How many entries are visible at once.
const ROWS: usize = 8;
const ROW_HEIGHT: f32 = 28.;

/// Which part of the list is visible.
#[derive(Default)]
pub struct Scroll {
    first: usize,
    /// The view only follows the selection when that moves, so that the wheel works as well.
    selected: usize,
}

impl Scroll {
    fn follow(&mut self, selected: usize, count: usize) {
        if selected != self.selected || selected == 0 && self.first >= count {
            self.selected = selected;
            self.first = self
                .first
                .min(selected)
                .max((selected + 1).saturating_sub(ROWS));
        }
        self.first = self.first.min(count.saturating_sub(ROWS));
    }
}

pub fn element(editor: &mut Editor, trigger: Trigger, cx: &mut Context<Editor>) -> AnyElement {
    let theme = cx.theme().clone();
    let Some(list) = editor.field.suggestions().list() else {
        return div().into_any_element();
    };
    let count = list.items().len();
    let selected = list.selected();
    editor.list.follow(selected, count);
    let first = editor.list.first;

    let message = (count == 0).then(|| {
        let text = match (list.is_waiting(), trigger) {
            (true, _) => "Searching…",
            (false, Trigger::Mention) => "No files or sessions found",
            (false, Trigger::Command) => "No commands found",
        };
        div()
            .flex()
            .items_center()
            .h(px(ROW_HEIGHT))
            .px_2()
            .text_color(theme.muted_foreground)
            .child(text)
    });
    let rows = list.items().iter().enumerate().skip(first).take(ROWS);
    let rows = rows.map(|(index, item)| {
        let icon = match &item.choice {
            Choice::File(_) => Some(Icon::File),
            Choice::Session(_) => Some(Icon::Session),
            Choice::Text(_) => None,
        };
        let is_selected = index == selected;
        let quiet = theme.muted_foreground;
        let icon = icon.map(|icon| {
            let paint = canvas(
                |_, _, _| {},
                move |area, (), window, cx| icon.paint(area, quiet, window, cx),
            );
            paint.size(px(icons::SIZE)).flex_none()
        });
        div()
            .id(("suggestion", index))
            .role(Role::ListBoxOption)
            .aria_label(SharedString::from(item.label.clone()))
            .aria_selected(is_selected)
            .flex()
            .items_center()
            .gap_2()
            .h(px(ROW_HEIGHT))
            .px_2()
            .rounded(theme.radius * 0.75)
            .when(is_selected, |row| {
                row.bg(theme.accent).text_color(theme.accent_foreground)
            })
            .when(!is_selected, |row| {
                row.hover(|row| row.bg(theme.list_hover))
            })
            .children(icon)
            .child(
                div()
                    .flex_none()
                    .max_w(px(260.))
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(SharedString::from(item.label.clone())),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_grow(1.)
                    .truncate()
                    .text_color(quiet)
                    .child(SharedString::from(item.detail.clone())),
            )
            // Before the editor could lose the focus.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |editor, _, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    editor.field.choose(Some(index));
                    editor.follow_up(cx);
                }),
            )
    });
    let rows: Vec<_> = rows.collect();
    let position = (count > ROWS).then(|| {
        let height = ROW_HEIGHT * ROWS as f32;
        let part = |entries: usize| px(height * entries as f32 / count as f32);
        div()
            .absolute()
            .right(px(2.))
            .top(px(4.) + part(first))
            .w(px(3.))
            .h(part(ROWS))
            .rounded(px(1.5))
            .bg(theme.scrollbar_thumb)
    });

    div()
        .id("suggestions")
        .role(Role::ListBox)
        .occlude()
        .relative()
        .w_full()
        .p_1()
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .text_size(theme.font_size * 0.875)
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius)
        .shadow_md()
        .children(message)
        .children(rows)
        .children(position)
        .on_scroll(cx.listener(move |editor, event: &ScrollEvent, _, cx| {
            let rows = -event.delta.pixel_delta(px(ROW_HEIGHT)).y / px(ROW_HEIGHT);
            let first = editor.list.first as f32 + rows;
            editor.list.first = (first.round().max(0.) as usize).min(count.saturating_sub(ROWS));
            cx.stop_propagation();
            cx.notify();
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selected_entry_is_always_visible() {
        let mut scroll = Scroll::default();
        for (selected, count, expected) in [
            (0, 20, 0),
            (7, 20, 0),
            (8, 20, 1),
            (19, 20, 12),
            (12, 20, 12),
            (11, 20, 11),
            (0, 20, 0),
            (0, 3, 0),
        ] {
            scroll.follow(selected, count);
            assert_eq!(scroll.first, expected, "{selected} of {count}");
        }
    }
}
