//! An image of the conversation over the whole window, see [`Viewer`].

use gpui_kit::{
    Action, AnyElement, AppContext as _, Bounds, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement, IntoElement as _, ParentElement as _, Role,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window,
    base::FocusTrapElement as _,
    component::{ActiveTheme as _, WindowExt as _},
    deferred, div, point,
    prelude::FluentBuilder as _,
    px, size,
};
use sepulkit_transcript::{gallery, view::Transcript};

use super::{
    Frame,
    look::{LIGHTS, STRIP, caption_buttons, has_own_buttons},
};
use crate::view::{
    commands::COMMANDS,
    look::Look as _,
    pane::Pane,
    viewer::{Closed, Viewer},
};

pub struct Open {
    viewer: Entity<Viewer>,
    transcript: WeakEntity<Transcript>,
    /// What had the focus before. It gets it back.
    before: Option<FocusHandle>,
    _closed: Subscription,
}

impl Frame {
    pub(super) fn look(
        &mut self,
        look: gallery::Look,
        pane: &Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The user may just have gone to another session.
        let transcript = pane.read(cx).transcript().map(Entity::downgrade);
        let Some(transcript) = transcript.filter(|_| self.pane() == Some(pane)) else {
            return;
        };
        let link = pane.read(cx).host(cx).link.clone();
        let chat = pane.read(cx).chat.clone();
        let whole = window.viewport_size();
        let place = Bounds::new(
            point(px(0.0), STRIP),
            size(whole.width, whole.height - STRIP),
        );
        let small = transcript.clone();
        let viewer = cx.new(|cx| Viewer::new(link, chat, small, look, place, window, cx));
        let closed = cx.subscribe_in(&viewer, window, |this, _, _: &Closed, window, cx| {
            this.close_viewer(window, cx);
        });
        let before = match self.viewer.take() {
            Some(open) => open.before,
            None => window.focused(cx),
        };
        window.focus(&viewer.focus_handle(cx), cx);
        self.viewer = Some(Open {
            viewer,
            transcript,
            before,
            _closed: closed,
        });
        cx.notify();
    }

    /// Gives the focus back to what had it before.
    pub(super) fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.take_viewer(window, cx) else {
            return;
        };
        match open.before {
            Some(before) => window.focus(&before, cx),
            None => self.focus_pane(window, cx),
        }
    }

    pub(super) fn take_viewer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Open> {
        let open = self.viewer.take()?;
        let _ = open.transcript.update(cx, |transcript, cx| {
            transcript.has_come_back(window, cx);
        });
        cx.notify();
        Some(open)
    }

    /// The image that the user sees large.
    pub fn open_viewer(&self) -> Option<&Entity<Viewer>> {
        self.viewer.as_ref().map(|open| &open.viewer)
    }

    /// Returns whether there is one.
    pub(super) fn focus_viewer(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(viewer) = self.open_viewer() {
            window.focus(&viewer.focus_handle(cx), cx);
            return true;
        }
        false
    }

    /// Whether the keys that the user presses go to something below the image.
    pub(super) fn viewer_lacks_focus(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let viewer = self.open_viewer();
        let focus = viewer.map(|viewer| viewer.focus_handle(cx));
        let is_away = focus.is_some_and(|focus| !focus.contains_focused(window, cx));
        is_away && !window.has_active_dialog(cx)
    }

    pub(super) fn viewer(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let viewer = self.open_viewer()?.clone();
        let bar = viewer.update(cx, |viewer, cx| viewer.bar(window, cx));
        let head = self
            .handle_of_window(cx)
            .h(STRIP)
            .flex_none()
            .w_full()
            .flex()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .px(cx.space(0.6))
                    .when(cfg!(target_os = "macos"), |bar| bar.pl(LIGHTS))
                    .flex()
                    .child(bar),
            )
            .when(has_own_buttons(window), |head| {
                head.child(caption_buttons(window, cx))
            });
        let theme = cx.theme();
        let layer = div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            // An approval doesn't count as long as this covers the question.
            .occlude()
            .bg(theme.sidebar)
            .text_color(theme.foreground)
            .text_size(theme.font_size)
            .child(head)
            .child(div().flex_1().min_h_0().child(viewer.clone()));
        let layer = viewer.update(cx, |_, cx| Viewer::listen(layer, cx));
        let layer = Self::leave_first(layer, cx)
            .focus_trap("viewer", &viewer.focus_handle(cx))
            .role(Role::Dialog)
            .aria_label(viewer.read(cx).label(cx));
        Some(deferred(layer).with_priority(3).into_any_element())
    }

    /// What these commands are about is below the image, so it goes away first.
    fn leave_first<E: InteractiveElement>(layer: E, cx: &mut Context<Self>) -> E {
        let is_below = |group: &str| group != "Sepulkit";
        let commands = COMMANDS.iter().filter(|command| is_below(command.group));
        commands.fold(layer, |layer, command| {
            let leave = cx.listener(|this, action: &dyn Action, window, cx| {
                this.close_viewer(window, cx);
                window.dispatch_action(action.boxed_clone(), cx);
            });
            layer.on_boxed_action(&*(command.action)(), leave)
        })
    }
}
