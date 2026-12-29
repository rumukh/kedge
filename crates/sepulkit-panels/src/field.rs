//! A field for text in a panel.

use std::rc::Rc;

use gpui_kit::{
    component::{
        Sizable as _,
        input::{
            IndentInline, Input, InputEvent, InputState, OutdentInline, Textarea, TextareaState,
        },
    },
    prelude::*,
    *,
};
use sepulkit_transcript::view::{NextSpot, PreviousSpot};

use crate::given::Given;

/// How many lines a field has room for before it scrolls.
const LEAST_LINES: usize = 3;
const MOST_LINES: usize = 12;

/// What happens in a field.
pub enum Heard {
    /// It looks different now.
    Looks,
    /// The user has changed the text to this.
    Written(String),
    /// The user has pressed Enter, or Ctrl+Enter if there are several lines.
    Sent(String),
    /// The user writes here now.
    Focus,
}

/// Goes to another part of the panel.
fn go_on(action: impl Action, window: &mut Window, cx: &mut App) {
    cx.stop_propagation();
    window.dispatch_action(action.boxed_clone(), cx);
}

pub struct Field {
    editor: Editor,
    pub given: Given,
    _heard: [Subscription; 2],
}

enum Editor {
    Line(Entity<InputState>),
    Lines(Entity<TextareaState>),
}

/// Does the same with both kinds.
macro_rules! with {
    ($editor:expr, |$state:ident| $work:expr) => {
        match $editor {
            Editor::Line($state) => $work,
            Editor::Lines($state) => $work,
        }
    };
}

impl Field {
    pub fn new(
        text: Option<String>,
        has_lines: bool,
        heard: impl Fn(Heard, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let editor = match has_lines {
            false => Editor::Line(cx.new(|cx| InputState::new(window, cx))),
            true => Editor::Lines(
                cx.new(|cx| TextareaState::new(window, cx).auto_grow(LEAST_LINES, MOST_LINES)),
            ),
        };
        let mut given = Given::default();
        let text = text.map(|text| fitting(text, has_lines));
        let start = given.arrive(text.as_deref(), "", true, true);
        if let Some(start) = start {
            with!(&editor, |state| state
                .update(cx, |state, cx| state.set_value(start, window, cx)));
        }
        let heard = Rc::new(heard);
        let looks = {
            let heard = heard.clone();
            move |window: &mut Window, cx: &mut App| heard(Heard::Looks, window, cx)
        };
        let events = move |event: &InputEvent, text: String, window: &mut Window, cx: &mut App| {
            let event = match event {
                InputEvent::Change => Heard::Written(text),
                InputEvent::PressEnter { secondary, .. } if !has_lines || *secondary => {
                    Heard::Sent(text)
                }
                InputEvent::Focus => Heard::Focus,
                InputEvent::PressEnter { .. } | InputEvent::Blur => return,
            };
            heard(event, window, cx);
        };
        let heard = with!(&editor, |state| [
            window.observe(state, cx, move |_, window, cx| looks(window, cx)),
            window.subscribe(state, cx, move |state, event: &InputEvent, window, cx| {
                let text = state.read(cx).value().to_string();
                events(event, text, window, cx);
            }),
        ]);
        Self {
            editor,
            given,
            _heard: heard,
        }
    }

    /// Goes on with what the user has written in another one.
    pub fn take_over(&mut self, old: Self, window: &mut Window, cx: &mut App) {
        let (text, cursor) = with!(&old.editor, |state| {
            let state = state.read(cx);
            (state.value().to_string(), state.cursor())
        });
        let text = self.fitting(text);
        with!(&self.editor, |state| state.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            state.set_selected_range(cursor..cursor, cx);
        }));
        if old.has_focus(window, cx) {
            self.focus(window, cx);
        }
        self.given = old.given;
    }

    /// Goes on with what the user has written in an earlier window.
    pub fn go_on_with(&self, text: String, window: &mut Window, cx: &mut App) {
        let text = self.fitting(text);
        let end = text.len();
        with!(&self.editor, |state| state.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            state.set_selected_range(end..end, cx);
        }));
    }

    pub fn has_lines(&self) -> bool {
        matches!(self.editor, Editor::Lines(_))
    }

    /// What this field can show of a text.
    pub fn fitting(&self, text: String) -> String {
        fitting(text, self.has_lines())
    }

    pub fn text(&self, cx: &App) -> String {
        with!(&self.editor, |state| state.read(cx).value().to_string())
    }

    /// Somebody is just writing a letter that needs several keys.
    pub fn is_composing(&self, cx: &App) -> bool {
        with!(&self.editor, |state| state.read(cx).is_composing())
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        with!(&self.editor, |state| state
            .update(cx, |state, cx| state.focus(window, cx)));
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        with!(&self.editor, |state| state
            .focus_handle(cx)
            .is_focused(window))
    }

    pub fn select_all(&self, window: &mut Window, cx: &mut App) {
        with!(&self.editor, |state| state
            .update(cx, |state, cx| state.select_all(window, cx)));
    }

    /// Shows another text. The cursor stays where it is if the text before it is the same.
    pub fn set(&self, text: &str, window: &mut Window, cx: &mut App) {
        with!(&self.editor, |state| state.update(cx, |state, cx| {
            let cursor = state.cursor();
            let old = state.value();
            let is_same = old
                .get(..cursor)
                .is_some_and(|before| text.starts_with(before));
            let cursor = if is_same { cursor } else { text.len() };
            state.set_value(text.to_owned(), window, cx);
            state.set_selected_range(cursor..cursor, cx);
        }));
    }

    pub fn show(
        &self,
        label: SharedString,
        placeholder: SharedString,
        is_disabled: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        with!(&self.editor, |state| {
            if *state.read(cx).presentation().placeholder() != placeholder {
                state.update(cx, |state, cx| {
                    state.set_placeholder(placeholder, window, cx);
                });
            }
        });
        match &self.editor {
            Editor::Line(state) => Input::new(state)
                .small()
                .aria_label(label)
                .disabled(is_disabled)
                .into_any_element(),
            Editor::Lines(state) => {
                let field = Textarea::new(state)
                    .small()
                    .aria_label(label)
                    .disabled(is_disabled);
                // It would take these keys for itself.
                div()
                    .capture_action(|_: &IndentInline, window, cx| go_on(NextSpot, window, cx))
                    .capture_action(|_: &OutdentInline, window, cx| {
                        go_on(PreviousSpot, window, cx);
                    })
                    .child(field)
                    .into_any_element()
            }
        }
    }
}

/// Without lines, there are spaces instead of line breaks. The editor would leave those out, and the
/// words on both sides would become one.
fn fitting(text: String, has_lines: bool) -> String {
    match has_lines {
        true => text,
        false => text.replace("\r\n", "\n").replace(['\n', '\r'], " "),
    }
}
