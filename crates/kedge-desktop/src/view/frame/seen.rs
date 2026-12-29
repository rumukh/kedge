//! What the user has seen. That's the session in the window in front, but only if somebody is there.
//! Otherwise, it stays new until somebody touches the keyboard or the mouse. So whoever starts a long
//! task and goes out hears about its end on their other devices.

use std::time::{Duration, Instant};

use gpui_kit::{
    App, Context, DispatchPhase, IntoElement, MouseDownEvent, MouseEvent, MouseMoveEvent,
    ScrollEvent, Styled as _, WeakEntity, Window, canvas,
};

use super::Frame;
use crate::view::{IsTest, system};

/// Whoever hasn't touched the keyboard or the mouse for so long isn't there.
const AWAY: Duration = Duration::from_secs(60);

pub(super) struct Presence {
    /// When somebody has touched the keyboard or the mouse in this window.
    touched: Instant,
    /// Nobody was there to see what's on the screen.
    has_missed: bool,
}

impl Default for Presence {
    fn default() -> Self {
        Self {
            touched: Instant::now(),
            has_missed: false,
        }
    }
}

impl Presence {
    fn is_away(&self, cx: &App) -> bool {
        // Windows knows that for all programs. In a test, the user is doing something else on this
        // computer.
        let quiet = match cx.global::<IsTest>().0 {
            true => None,
            false => system::quiet_for(),
        };
        quiet.unwrap_or_else(|| self.touched.elapsed()) >= AWAY
    }
}

impl Frame {
    /// The user looks at the session on the screen, unless they're away. As long as the agent works,
    /// there's more to come.
    pub(super) fn mark_seen(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.presence.has_missed = false;
        let Some(key) = self.pane().map(|pane| pane.read(cx).key.clone()) else {
            return;
        };
        let hosts = self.hosts.read(cx);
        let entry = hosts.entry(&key);
        if entry.is_none_or(|entry| entry.is_read || entry.is_busy())
            || self.stays_new.as_ref() == Some(&key)
            || !window.is_window_active()
        {
            return;
        }
        self.presence.has_missed = self.presence.is_away(cx);
        if !self.presence.has_missed {
            self.hosts.update(cx, |hosts, cx| hosts.mark_read(&key, cx));
        }
    }

    /// Somebody has touched the keyboard or the mouse. Windows also moves the mouse when nobody does,
    /// for example because another program shows a window. So that alone doesn't mean anything.
    pub(super) fn touched(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.presence.touched = Instant::now();
        if self.presence.has_missed {
            self.mark_seen(window, cx);
        }
    }

    /// Notices whatever the mouse does in the window, also above a dialog.
    pub(super) fn feel_mouse(cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let listen = move |_, (), window: &mut Window, _: &mut App| {
            feel::<MouseMoveEvent>(&this, window);
            feel::<MouseDownEvent>(&this, window);
            feel::<ScrollEvent>(&this, window);
        };
        canvas(|_, _, _| (), listen).absolute().size_0()
    }

    /// As if nobody had touched anything for a while. Only tests need that.
    pub fn go_away(&mut self) {
        let before = Instant::now().checked_sub(AWAY);
        self.presence.touched = before.expect("the computer has been on for longer");
    }
}

fn feel<E: MouseEvent>(this: &WeakEntity<Frame>, window: &mut Window) {
    let this = this.clone();
    window.on_mouse_event(move |_: &E, phase, window, cx| {
        if phase == DispatchPhase::Capture {
            let _ = this.update(cx, |this, cx| this.touched(window, cx));
        }
    });
}
