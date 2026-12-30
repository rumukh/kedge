//! Looking for a text in the conversation, with a small field above it.

use gpui_kit::{
    AppContext as _, Context, Div, Entity, FocusHandle, Focusable as _, InteractiveElement as _,
    ParentElement as _, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window,
    base::TestSupportExt as _,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        input::{Input, InputEvent, InputState},
    },
    div, relative,
};
use sepulkit_transcript::{view::Progress, words};

use super::Pane;
use crate::view::{
    commands::{self, tip},
    icon::Icon,
    look::Look as _,
};

/// As a multiple of the font's size.
const WIDTH: f32 = 26.0;

pub struct Finder {
    input: Entity<InputState>,
    /// What had the focus before.
    before: Option<FocusHandle>,
    _heard: Subscription,
}

impl Pane {
    /// Opens the field, or goes back there.
    pub fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // There's no conversation.
        if self.start.is_some() || self.trouble.is_some() {
            return;
        }
        let focused = window.focused(cx);
        let finder = &mut self.finder;
        let finder = finder.get_or_insert_with(|| Finder::new(self.sought.clone(), window, cx));
        let has_focus = finder.input.focus_handle(cx).is_focused(window);
        if !has_focus {
            finder.before = focused;
        }
        let selected = self.transcript.as_ref().and_then(|transcript| {
            transcript.update(cx, |transcript, cx| {
                transcript.find_from_here();
                // Whoever has selected a word usually wants to find that.
                match has_focus {
                    true => None,
                    false => transcript.find_selected(cx),
                }
            })
        });
        finder.input.update(cx, |input, cx| {
            if let Some(selected) = selected {
                self.sought = selected.into();
                input.set_value(self.sought.clone(), window, cx);
            }
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    /// Goes to the next hit, or to the one before. If the field isn't there, it comes back with the last
    /// text.
    pub fn find_next(&mut self, is_next: bool, window: &mut Window, cx: &mut Context<Self>) {
        let is_known = self.finder.is_none() && !self.sought.is_empty();
        if let Some(transcript) = self.transcript.as_ref().filter(|_| is_known) {
            self.finder = Some(Finder::new(self.sought.clone(), window, cx));
            transcript.update(cx, |transcript, cx| {
                transcript.find_again(&self.sought, is_next, cx);
            });
            return cx.notify();
        }
        let Some((finder, transcript)) = self.finder.as_ref().zip(self.transcript.clone()) else {
            return self.find(window, cx);
        };
        match transcript.read(cx).found() {
            Some(_) => transcript.update(cx, |transcript, cx| transcript.find_next(is_next, cx)),
            None if finder.input.read(cx).value().is_empty() => self.find(window, cx),
            None => self.look_for_text(cx),
        }
    }

    /// Tells the conversation what's in the field.
    pub(super) fn look_for_text(&mut self, cx: &mut Context<Self>) {
        let Some(finder) = &self.finder else { return };
        self.sought = finder.input.read(cx).value();
        if let Some(transcript) = &self.transcript {
            transcript.update(cx, |transcript, cx| transcript.find(&self.sought, cx));
        }
    }

    pub fn is_finding(&self) -> bool {
        self.finder.is_some()
    }

    /// Closes the field. Returns whether it was there.
    pub(super) fn stop_finding(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(finder) = self.finder.take() else {
            return false;
        };
        if finder.input.focus_handle(cx).is_focused(window) {
            match finder.before {
                Some(before) => window.focus(&before, cx),
                None => self.focus(window, cx),
            }
        }
        if let Some(transcript) = &self.transcript {
            transcript.update(cx, |transcript, cx| transcript.end_finding(cx));
        }
        cx.notify();
        true
    }

    /// The field, above the end of the first lines.
    pub(super) fn finder(&self, cx: &mut Context<Self>) -> Option<Div> {
        let finder = self.finder.as_ref()?;
        let transcript = self.transcript.as_ref().map(|it| it.read(cx));
        let found = transcript.and_then(|transcript| transcript.found());
        let count = found.map(say);
        let has_hits = found.is_some_and(|found| found.count > 0);
        let missing = found.and_then(missing);
        let theme = cx.theme();
        let input = Input::new(&finder.input)
            .small()
            .appearance(false)
            .aria_label("Find in the conversation")
            .prefix(Icon::Search.show(cx.space(1.0), cx.quiet()));
        let step = |id: &'static str, icon: Icon, text: &str, is_next: bool| {
            let tip = match is_next {
                true => tip(text, &commands::FindNext),
                false => tip(text, &commands::FindPrevious),
            };
            Button::new(id)
                .icon(icon.in_button())
                .xsmall()
                .ghost()
                .tab_stop(false)
                .disabled(!has_hits)
                .tooltip(tip)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.find_next(is_next, window, cx);
                }))
        };
        let close = Button::new("close")
            .icon(Icon::Close.in_button())
            .xsmall()
            .ghost()
            .tab_stop(false)
            .tooltip("Close  Esc")
            .on_click(cx.listener(|this, _, window, cx| {
                this.stop_finding(window, cx);
            }));
        let quiet = |text: SharedString| {
            div()
                .text_size(cx.small())
                .text_color(cx.quiet())
                .child(text)
        };
        let line = div()
            .flex()
            .items_center()
            .gap(cx.space(0.1))
            .child(div().flex_1().min_w_0().child(input))
            .children(count.map(|count| {
                let label = quiet(count.clone()).flex_none().px(cx.space(0.4));
                let label = label.id("found").test_support();
                label.role(Role::Status).aria_label(count)
            }))
            .child(step("previous", Icon::Up, "The one before", false))
            .child(step("next", Icon::Down, "The next one", true))
            .child(close);
        let field = div()
            .key_context(commands::FIND)
            .on_action(cx.listener(|this, _: &commands::Leave, window, cx| {
                this.stop_finding(window, cx);
            }))
            // What's below it can't be clicked, and an approval doesn't count.
            .occlude()
            .w(cx.space(WIDTH))
            .max_w(relative(1.0))
            .p(cx.space(0.25))
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.input)
            .bg(theme.popover)
            .shadow_md()
            .child(line)
            .children(missing.map(|text| quiet(text).px(cx.space(0.5)).pb(cx.space(0.2))));
        let place = div()
            .absolute()
            .top(cx.space(0.5))
            .left(cx.space(0.8))
            // Beside the scroll bar.
            .right(cx.space(1.2))
            .flex()
            .justify_end();
        Some(place.child(field))
    }
}

impl Finder {
    fn new(text: SharedString, window: &mut Window, cx: &mut Context<Pane>) -> Self {
        let input = cx.new(|cx| {
            let input = InputState::new(window, cx).placeholder("Find");
            input.default_value(text)
        });
        let heard =
            cx.subscribe_in(
                &input,
                window,
                |pane, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => pane.look_for_text(cx),
                    InputEvent::PressEnter { shift, .. } => pane.find_next(!shift, window, cx),
                    InputEvent::Focus | InputEvent::Blur => {}
                },
            );
        Self {
            input,
            before: None,
            _heard: heard,
        }
    }
}

/// How the search is going, such as `3 of 17`.
fn say(progress: &Progress) -> SharedString {
    let Progress {
        number,
        count,
        is_cut,
        is_looking,
        ..
    } = *progress;
    if number == 0 {
        let text = if is_looking {
            "Looking…"
        } else {
            "Nothing found"
        };
        return text.into();
    }
    let more = if is_cut { "+" } else { "" };
    let so_far = if is_looking { " so far" } else { "" };
    let (number, count) = (words::grouped(number), words::grouped(count));
    format!("{number} of {count}{more}{so_far}").into()
}

/// What nobody has searched, if that's going to stay so.
fn missing(progress: &Progress) -> Option<SharedString> {
    if let Some(problem) = &progress.problem {
        let text = format!("The older turns couldn't be loaded: {problem}");
        return Some(text.into());
    }
    let is_partial = progress.is_partial && !progress.is_looking;
    is_partial.then(|| "Some long outputs weren't searched.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_says_how_far_it_is() {
        let progress = |number, count, is_cut, is_looking| Progress {
            number,
            count,
            is_cut,
            is_looking,
            ..Progress::default()
        };
        for (progress, expected) in [
            (progress(0, 0, false, true), "Looking…"),
            (progress(0, 17, false, true), "Looking…"),
            (progress(3, 17, false, true), "3 of 17 so far"),
            (progress(3, 1_017, false, false), "3 of 1,017"),
            (progress(3, 100_000, true, false), "3 of 100,000+"),
            (progress(0, 0, false, false), "Nothing found"),
        ] {
            assert_eq!(say(&progress), expected);
        }
    }
}
