//! The list of a choice. It belongs to the panel, because the keyboard can open it, too.

use std::rc::Rc;

use gpui_kit::{
    component::menu::{PopupMenu, PopupMenuItem},
    prelude::*,
    *,
};
use sepulkit_link::extensions::parts::Choice;
use sepulkit_transcript::safe;

/// Of a label, in characters. More wouldn't fit on any screen.
const LONGEST: usize = 200;

pub struct Menu {
    /// The choice that it belongs to.
    pub id: String,
    view: Entity<PopupMenu>,
    _closed: Subscription,
}

impl Menu {
    /// `choices` says of each whether it's the current one.
    pub fn open(
        id: &str,
        choices: Vec<(Choice, bool)>,
        chosen: impl Fn(&str, &mut Window, &mut App) + 'static,
        closed: impl Fn(&mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let chosen = Rc::new(chosen);
        let focus = window.focused(cx);
        let view = PopupMenu::build(window, cx, move |menu, window, _| {
            // When the menu closes, this has the focus again.
            let menu = match focus {
                Some(focus) => menu.action_context(focus),
                None => menu,
            };
            let menu = menu
                .scrollable(true)
                .max_h(window.viewport_size().height * 0.6);
            choices
                .into_iter()
                .fold(menu, |menu, (choice, is_current)| {
                    let chosen = chosen.clone();
                    let label: String = safe::line(&choice.label).chars().take(LONGEST).collect();
                    let item = PopupMenuItem::new(label)
                        .checked(is_current)
                        .on_click(move |_, window, cx| chosen(&choice.value, window, cx));
                    menu.item(item)
                })
        });
        view.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe(&view, move |_, _: &DismissEvent, cx| closed(cx));
        Self {
            id: id.to_owned(),
            view,
            _closed: closed,
        }
    }

    /// Below the place where this is.
    pub fn show(&self, window: &Window) -> impl IntoElement + use<> {
        let size = window.viewport_size();
        // A click outside only closes the menu, and nothing behind it scrolls.
        let cover = div().w(size.width).h(size.height).occlude();
        let menu = anchored()
            .snap_to_window_with_margin(px(8.0))
            .child(self.view.clone());
        let layers = div()
            .child(anchored().position(Point::default()).child(cover))
            .child(menu);
        div()
            .absolute()
            .top_full()
            .left_0()
            .child(deferred(layers).with_priority(1))
    }
}
