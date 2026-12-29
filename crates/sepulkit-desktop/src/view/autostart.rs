//! The switch with which Sepulkit starts with Windows. It's in the settings, and on each page about
//! something that has to go on after a restart of the computer.
//!
//! Only Windows knows how it is, because the user can change it there, too. So each page asks when it
//! opens, and when the user comes back to the window.

use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, ParentElement as _, SharedString, Styled as _,
    Subscription, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _,
        button::{Button, ButtonGroup},
    },
    div,
};
use sepulkit_supervisor::autostart::{self, Autostart, FORBIDDEN};

use super::{look::Look as _, next::Here};

const NAME: &str = "Start with Windows";
const ID: &str = "start-with-windows";

pub struct StartWithWindows {
    /// `None` until it's known, and if there's no such switch here.
    state: Option<Autostart>,
    /// What the user has just chosen. Windows needs a moment for it.
    wanted: Option<bool>,
    /// Why the last change didn't work.
    problem: Option<SharedString>,
    /// It wasn't always on since the user came to this page.
    was_off: bool,
    looking: Option<Task<()>>,
    _activation: Subscription,
}

impl StartWithWindows {
    pub fn new(window: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let activation = cx.observe_window_activation(window, |this: &mut Self, window, cx| {
                if window.is_window_active() {
                    this.look(cx);
                }
            });
            let mut this = Self {
                state: None,
                wanted: None,
                problem: None,
                was_off: false,
                looking: None,
                _activation: activation,
            };
            this.look(cx);
            this
        })
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        if self.wanted.is_none() {
            self.looking = Some(self.ask(None, cx));
        }
    }

    fn turn(&mut self, is_on: bool, cx: &mut Context<Self>) {
        if self.wanted.is_some() {
            return;
        }
        self.wanted = Some(is_on);
        self.problem = None;
        // It could say how it was before this.
        self.looking = None;
        self.ask(Some(is_on), cx).detach();
        cx.notify();
    }

    /// Asks how it is, after doing what the user wants.
    fn ask(&self, wanted: Option<bool>, cx: &mut Context<Self>) -> Task<()> {
        let Some(here) = cx.try_global::<Here>() else {
            return Task::ready(());
        };
        let place = here.versioned.place.clone();
        let asked = cx.background_spawn(async move {
            let done = wanted.map_or(Ok(()), |is_on| autostart::set(&place, is_on));
            (done, autostart::look(&place))
        });
        cx.spawn(async move |this, cx| {
            let (done, state) = asked.await;
            let _ = this.update(cx, |this, cx| {
                this.was_off |= state != Some(Autostart::On);
                // If something else has changed it, the last problem is over.
                if done.is_err() || this.state != state {
                    this.problem = done.err().map(Into::into);
                }
                this.state = state;
                this.wanted = None;
                cx.notify();
            });
        })
    }

    fn is_on(&self) -> bool {
        let is_on = self.state == Some(Autostart::On);
        self.wanted.unwrap_or(is_on)
    }

    /// For the settings: what it's called, what there's to say about it, and the switch. `None` if
    /// there's none here.
    pub fn setting(
        this: &Entity<Self>,
        cx: &App,
    ) -> Option<(&'static str, SharedString, ButtonGroup)> {
        let it = this.read(cx);
        let about = match it.state? {
            Autostart::On | Autostart::Off => {
                "Once you've signed in, Sepulkit works in the background without a window: agents go \
                 on, and your other devices reach this computer."
            }
            Autostart::OffInWindows => {
                "It's switched off in the Task Manager or in the settings of Windows. If you turn it \
                 on here, it's on there, too."
            }
            Autostart::Forbidden => FORBIDDEN,
        };
        let about = it.problem.clone().unwrap_or(about.into());
        Some((NAME, about, Self::switch(this, cx)))
    }

    /// For any other page: a line with the switch. `off` says what doesn't work after a restart until
    /// somebody opens Sepulkit, and `on` how it is with the switch. If it was on already, there's nothing
    /// to say.
    pub fn line(this: &Entity<Self>, off: &'static str, on: &'static str, cx: &App) -> Option<Div> {
        let it = this.read(cx);
        let state = it.state.filter(|_| it.was_off)?;
        let text = match (it.is_on(), state) {
            (true, _) => on.to_owned(),
            (false, Autostart::Forbidden) => format!("{off} {FORBIDDEN}"),
            (false, _) => off.to_owned(),
        };
        let switch = (state != Autostart::Forbidden).then(|| {
            let switch = div().flex_none().flex().items_center();
            let switch = switch.gap(cx.space(0.5)).text_size(cx.small());
            switch.child(NAME).child(Self::switch(this, cx))
        });
        let problem = it.problem.clone().map(|problem| {
            div()
                .text_size(cx.small())
                .text_color(cx.theme().danger)
                .child(problem)
        });
        let words = div()
            .flex_1()
            .min_w_0()
            .text_size(cx.small())
            .text_color(cx.quiet())
            .child(text);
        let line = div()
            .w_full()
            .flex()
            .items_center()
            .gap(cx.space(1.2))
            .child(words)
            .children(switch);
        Some(div().w_full().child(line).children(problem))
    }

    fn switch(this: &Entity<Self>, cx: &App) -> ButtonGroup {
        let it = this.read(cx);
        let buttons = [(true, "On"), (false, "Off")].map(|(is_on, name)| {
            let (this, is_so) = (this.clone(), is_on == it.is_on());
            Button::new((ID, usize::from(is_on)))
                .label(name)
                .selected(is_so)
                .toggled(is_so)
                .on_click(move |_, _, cx| this.update(cx, |this, cx| this.turn(is_on, cx)))
        });
        let is_forbidden = it.state == Some(Autostart::Forbidden);
        let group = ButtonGroup::new(ID).outline().small();
        group.disabled(is_forbidden).children(buttons)
    }
}
