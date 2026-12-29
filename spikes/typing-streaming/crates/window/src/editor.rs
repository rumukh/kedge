//! The prompt editor: gpui-kit's multi-line text area with a few inline chips.

use gpui_kit::{
    component::input::{InlineToken, InputEvent, Textarea, TextareaState},
    prelude::*,
    *,
};

use crate::reuse::KnownHeight;

/// Emitted when typing has changed the text.
pub struct Typed;

impl EventEmitter<Typed> for PromptEditor {}

/// The text area wraps its longest line anew in every layout, so its picture is worth reusing.
pub struct PromptEditor {
    state: Entity<TextareaState>,
    /// Characters in the editor that weren't typed.
    untyped: usize,
    /// Typed characters that were cleared away again.
    cleared: u64,
    clear_after: usize,
    pub(crate) height: KnownHeight,
    renders: u64,
}

impl PromptEditor {
    /// Starts with chips and `prefill` characters of text. Empties itself again after
    /// `clear_after` typed characters, unless that is 0.
    pub fn new(
        prefill: usize,
        clear_after: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("Ask Sepulkit to change something")
        });
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&state, window, Self::on_input).detach();
        state.update(cx, |state, cx| state.focus(window, cx));

        let mut editor = Self {
            state,
            untyped: 0,
            cleared: 0,
            clear_after,
            height: KnownHeight::default(),
            renders: 0,
        };
        editor.fill(prefill, window, cx);
        editor
    }

    fn fill(&mut self, prefill: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.insert("Compare ", window, cx);
            for (id, label) in [
                ("file:crates/store/src/journal.rs", "@journal.rs"),
                ("file:docs/design.md", "@design.md"),
                ("skill:review", "/review"),
            ] {
                let chip = InlineToken::new(id, label);
                if let Err(error) = state.replace_with_token(chip, window, cx) {
                    eprintln!("no chip: {error}");
                }
                state.insert(" ", window, cx);
            }
            if prefill > 0 {
                let words = "and keep every line of this prompt short enough to read ";
                let text: String = words.chars().cycle().take(prefill).collect();
                state.insert(text, window, cx);
            }
        });
        self.untyped = self.length(cx);
    }

    fn length(&self, cx: &App) -> usize {
        self.state.read(cx).text().len_chars()
    }

    /// How often the editor was laid out instead of reusing its last picture.
    pub fn renders(&self) -> u64 {
        self.renders
    }

    /// Characters typed so far, as the editor's text shows them.
    pub fn typed(&self, cx: &App) -> u64 {
        self.cleared + (self.length(cx) - self.untyped) as u64
    }

    fn on_input(
        &mut self,
        _: &Entity<TextareaState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        cx.emit(Typed);
        if self.clear_after > 0 && self.length(cx) - self.untyped >= self.clear_after {
            self.cleared = self.typed(cx);
            self.fill(0, window, cx);
        }
    }
}

impl Render for PromptEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.height
            .record(div().p_3().child(Textarea::new(&self.state)), cx)
    }
}
