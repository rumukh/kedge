//! The prompt editor: gpui-kit's multi-line text area with a few inline chips, or the one that
//! Kedge got after this test.

use std::str::FromStr;

use anyhow::bail;
use gpui_kit::{
    component::input::{InlineToken, InputEvent, Textarea, TextareaState},
    prelude::*,
    *,
};
use kedge_editor::{Editor, Event, File, Part, Prompt};

use crate::reuse::KnownHeight;

/// Emitted when typing has changed the text.
pub struct Typed;

impl EventEmitter<Typed> for PromptEditor {}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum EditorKind {
    #[default]
    GpuiKit,
    Kedge,
}

impl FromStr for EditorKind {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> anyhow::Result<Self> {
        Ok(match text {
            "gpui-kit" => Self::GpuiKit,
            "kedge" => Self::Kedge,
            _ => bail!("expected gpui-kit or kedge, got {text}"),
        })
    }
}

enum Field {
    GpuiKit(Entity<TextareaState>),
    Kedge(Entity<Editor>),
}

/// gpui-kit's text area wraps its longest line anew in every layout, so its picture is worth
/// reusing.
pub struct PromptEditor {
    field: Field,
    /// Characters in the editor.
    length: usize,
    /// Those that weren't typed.
    untyped: usize,
    /// Typed characters that were cleared away again.
    cleared: u64,
    clear_after: usize,
    pub(crate) height: KnownHeight,
    renders: u64,
}

const CHIPS: [(&str, &str); 3] = [
    ("file:crates/store/src/journal.rs", "@journal.rs"),
    ("file:docs/design.md", "@design.md"),
    ("skill:review", "/review"),
];

impl PromptEditor {
    /// Starts with chips and `prefill` characters of text. Empties itself again after
    /// `clear_after` typed characters, unless that is 0.
    pub fn new(
        kind: EditorKind,
        prefill: usize,
        clear_after: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = match kind {
            EditorKind::GpuiKit => Field::GpuiKit(Self::gpui_kit(window, cx)),
            EditorKind::Kedge => Field::Kedge(Self::kedge(window, cx)),
        };
        let mut editor = Self {
            field,
            length: 0,
            untyped: 0,
            cleared: 0,
            clear_after,
            height: KnownHeight::default(),
            renders: 0,
        };
        editor.fill(prefill, window, cx);
        editor
    }

    fn gpui_kit(window: &mut Window, cx: &mut Context<Self>) -> Entity<TextareaState> {
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("Ask Kedge to change something")
        });
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&state, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) {
                this.changed(window, cx);
            }
        })
        .detach();
        state.update(cx, |state, cx| state.focus(window, cx));
        state
    }

    fn kedge(window: &mut Window, cx: &mut Context<Self>) -> Entity<Editor> {
        // Whoever uses this PC keeps their clipboard.
        kedge_editor::init_for_tests(cx);
        let editor = cx.new(|cx| Editor::new(window, cx));
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(
            &editor,
            window,
            |this, editor, event, window, cx| match event {
                Event::Changed => this.changed(window, cx),
                Event::Send(outgoing) => {
                    editor.update(cx, |editor, cx| editor.arrived(outgoing.id, cx));
                }
                Event::Query(_) | Event::Kept(_) => {}
            },
        )
        .detach();
        editor.update(cx, |editor, cx| {
            editor.set_placeholder("Ask Kedge to change something", cx);
        });
        window.focus(&editor.focus_handle(cx), cx);
        editor
    }

    fn fill(&mut self, prefill: usize, window: &mut Window, cx: &mut Context<Self>) {
        let words = "and keep every line of this prompt short enough to read ";
        let text: String = words.chars().cycle().take(prefill).collect();
        match &self.field {
            Field::GpuiKit(state) => state.update(cx, |state, cx| {
                state.set_value("", window, cx);
                state.insert("Compare ", window, cx);
                for (id, label) in CHIPS {
                    let chip = InlineToken::new(id, label);
                    if let Err(error) = state.replace_with_token(chip, window, cx) {
                        eprintln!("no chip: {error}");
                    }
                    state.insert(" ", window, cx);
                }
                if prefill > 0 {
                    state.insert(text, window, cx);
                }
            }),
            Field::Kedge(editor) => {
                let mut parts = vec![Part::Text("Compare ".into())];
                let has_chips = std::env::var_os("SPIKE_NO_CHIPS").is_none();
                for (path, label) in CHIPS.into_iter().filter(|_| has_chips) {
                    parts.push(Part::File(File {
                        path: path.into(),
                        label: label.into(),
                    }));
                    parts.push(Part::Text(" ".into()));
                }
                parts.push(Part::Text(text));
                editor.update(cx, |editor, cx| {
                    // That empties it.
                    editor.send(cx);
                    editor.restore(Prompt { parts }.into(), cx);
                });
            }
        }
        self.length = self.count(cx);
        self.untyped = self.length;
    }

    fn count(&self, cx: &App) -> usize {
        match &self.field {
            Field::GpuiKit(state) => state.read(cx).text().len_chars(),
            Field::Kedge(editor) => {
                let draft = editor.read(cx).draft();
                draft.prompt().plain_text().chars().count()
            }
        }
    }

    /// How often the editor was laid out instead of reusing its last picture.
    pub fn renders(&self) -> u64 {
        self.renders
    }

    /// Characters typed so far, as the editor's text shows them.
    pub fn typed(&self) -> u64 {
        self.cleared + (self.length - self.untyped) as u64
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.length = self.count(cx);
        if std::env::var_os("SPIKE_DRAW_TWICE").is_some() {
            let view = cx.entity_id();
            window.on_next_frame(move |_, cx| cx.notify(view));
        }
        cx.emit(Typed);
        if self.clear_after > 0 && self.length - self.untyped >= self.clear_after {
            self.cleared = self.typed();
            self.fill(0, window, cx);
        }
    }
}

impl Render for PromptEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let field = match &self.field {
            Field::GpuiKit(state) => div().p_3().child(Textarea::new(state)),
            Field::Kedge(editor) => div().child(editor.clone()),
        };
        self.height.record(field, cx)
    }
}
