//! How the [notes](Note) about a session look, and what can be done about them.

use gpui_kit::{
    Context, Div, IntoElement as _, ParentElement as _, PathPromptOptions, Styled as _,
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    div,
};

use kedge_link::files;

use super::Pane;
use crate::{
    note::Note,
    view::{icon::Icon, look::Look as _},
};

impl Pane {
    pub(super) fn all_notes(&self, cx: &gpui_kit::App) -> Vec<Note> {
        if self.start.is_some() {
            return Vec::new();
        }
        let mut notes = Note::all(self.host(cx), &self.key.session, &self.chat);
        // Choosing a model is already going on with a session, but the user hasn't answered yet.
        if let Some(trust) = &self.trust
            && !notes.contains(trust)
            && self.extra(cx).trusted == Some(false)
        {
            notes.push(trust.clone());
        }
        let can_change = self.host(cx).can_change();
        let is_shown =
            |note: &Note| !self.hidden.contains(note) && (can_change || !note.is_a_question());
        notes.into_iter().filter(is_shown).collect()
    }

    pub(super) fn ask_for_trust(&mut self, cx: &gpui_kit::App) {
        if self.trust.is_none() {
            let mut notes = self.all_notes(cx).into_iter();
            self.trust = notes.find(|note| matches!(note, Note::Untrusted(_)));
        }
    }

    /// Above the prompt.
    pub(super) fn notes(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let mut notes = self.all_notes(cx);
        notes.extend(
            self.problem
                .clone()
                .map(|problem| Note::Failed(problem.into())),
        );
        let notes = notes.into_iter().enumerate();
        notes
            .map(|(index, note)| self.show_note(index, note, cx))
            .collect()
    }

    fn show_note(&self, index: usize, note: Note, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (icon, color) = match &note {
            Note::Coming(_) => (Icon::Clock, cx.quiet()),
            Note::Untrusted(_) => (Icon::Shield, theme.warning),
            Note::Incomplete(_) | Note::Instructions(_) => (Icon::Warning, cx.quiet()),
            Note::NoModel(_) | Note::NoFolder(_) => (Icon::Warning, theme.warning),
            Note::Old(_) | Note::NotImported(_) | Note::Failed(_) => (Icon::Warning, theme.danger),
        };
        let button = |id: &'static str, label: &'static str| {
            Button::new((id, index)).small().outline().label(label)
        };
        let host = self.host(cx);
        let text = note.text(host.place());
        let buttons = match &note {
            Note::Old(_) | Note::NotImported(_) => vec![
                button("again", "Try again")
                    .on_click(cx.listener(|this, _, _, cx| this.follow(cx))),
            ],
            Note::NoModel(_) => vec![
                button("model", "Choose a model")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_models(window, cx))),
            ],
            // The window can't show the folders of another computer.
            Note::NoFolder(_) if host.device.is_some() => Vec::new(),
            Note::NoFolder(_) => vec![
                button("folder", "Choose a folder")
                    .on_click(cx.listener(|this, _, _, cx| this.browse_folder(cx))),
            ],
            Note::Untrusted(_) => {
                let hidden = note.clone();
                vec![
                    button("trust-it", "Trust this folder")
                        .on_click(cx.listener(|this, _, _, cx| this.trust(true, cx))),
                    button("ask-me", "Ask me every time")
                        .on_click(cx.listener(move |this, _, _, cx| this.hide(&hidden, cx))),
                ]
            }
            Note::Incomplete(_) | Note::Instructions(_) | Note::Failed(_) => {
                let hidden = note.clone();
                vec![
                    Button::new(("hide", index))
                        .small()
                        .ghost()
                        .icon(Icon::Close.in_button())
                        .tooltip("Hide this")
                        .on_click(cx.listener(move |this, _, _, cx| this.hide(&hidden, cx))),
                ]
            }
            Note::Coming(_) => Vec::new(),
        };
        div()
            .w_full()
            .mb(cx.space(0.5))
            .px(cx.space(0.8))
            .py(cx.space(0.55))
            .flex()
            .items_center()
            .gap(cx.space(0.6))
            .rounded(theme.radius_lg)
            .bg(theme.muted)
            .text_size(cx.small())
            .child(icon.show(cx.space(1.1), color).into_any_element())
            .child(div().flex_1().min_w_0().child(text))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(cx.space(0.4))
                    .children(buttons),
            )
    }

    fn hide(&mut self, note: &Note, cx: &mut Context<Self>) {
        match note {
            Note::Failed(_) => self.problem = None,
            _ => self.hidden.push(note.clone()),
        }
        cx.notify();
    }

    /// The old folder doesn't exist any more.
    fn browse_folder(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Work in this folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(folder) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let folder = files::uri(&folder);
                let (link, session) = (this.host(cx).link.clone(), this.key.session.clone());
                this.try_to(async move { link.move_session(&session, folder).await }, cx);
            });
        })
        .detach();
    }
}
