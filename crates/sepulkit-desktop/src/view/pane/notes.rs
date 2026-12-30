//! How the [notes](Note) about a session look, and what can be done about them.

use gpui_kit::{
    App, AppContext as _, Context, Div, ParentElement as _, Styled as _, Svg, Window,
    component::{
        ActiveTheme as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
    },
    div,
};

use super::{Hint, Pane, composer::NEW_AUTOMATION};
use crate::{
    note::Note,
    view::{
        folder_picker::{FolderPicker, Picked},
        icon::Icon,
        look::Look as _,
    },
};

fn hide(id: (&'static str, usize)) -> Button {
    let hide = Button::new(id).small().ghost();
    hide.icon(Icon::Close.in_button()).tooltip("Hide this")
}

fn line(icon: Svg, text: String, buttons: Vec<Button>, cx: &App) -> Div {
    let theme = cx.theme();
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
        .child(icon)
        .child(div().flex_1().min_w_0().child(text))
        .child(
            div()
                .flex_none()
                .flex()
                .gap(cx.space(0.4))
                .children(buttons),
        )
}

impl Pane {
    pub(super) fn all_notes(&self, cx: &App) -> Vec<Note> {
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

    pub(super) fn ask_for_trust(&mut self, cx: &App) {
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
        let notes = notes.map(|(index, note)| self.show_note(index, note, cx));
        let mut notes: Vec<Div> = notes.collect();
        if self.hint == Some(Hint::Above) {
            let icon = Icon::Clock.show(cx.space(1.1), cx.quiet());
            let hide = hide(("hide-hint", 0));
            let hide = hide.on_click(cx.listener(|this, _, _, cx| this.end_automation(cx)));
            notes.push(line(icon, NEW_AUTOMATION.into(), vec![hide], cx));
        }
        notes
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
        let (text, no) = match host.allows_all_in(&self.extra(cx)) {
            true => (
                note.text_without_questions(host.place(), host.allows_all()),
                "Don't trust it",
            ),
            false => (note.text(host.place()), "Ask me every time"),
        };
        let buttons = match &note {
            Note::Old(_) | Note::NotImported(_) => vec![
                button("again", "Try again")
                    .on_click(cx.listener(|this, _, _, cx| this.follow(cx))),
            ],
            Note::NoModel(_) => vec![
                button("model", "Choose a model")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_models(window, cx))),
            ],
            Note::NoFolder(_) => vec![
                button("folder", "Choose a folder")
                    .on_click(cx.listener(|this, _, window, cx| this.choose_folder(window, cx))),
            ],
            Note::Untrusted(_) => {
                let hidden = note.clone();
                vec![
                    button("trust-it", "Trust this folder")
                        .on_click(cx.listener(|this, _, _, cx| this.trust(true, cx))),
                    button("ask-me", no)
                        .on_click(cx.listener(move |this, _, _, cx| this.hide(&hidden, cx))),
                ]
            }
            Note::Incomplete(_) | Note::Instructions(_) | Note::Failed(_) => {
                let hidden = note.clone();
                vec![
                    hide(("hide", index))
                        .on_click(cx.listener(move |this, _, _, cx| this.hide(&hidden, cx))),
                ]
            }
            Note::Coming(_) => Vec::new(),
        };
        line(icon.show(cx.space(1.1), color), text, buttons, cx)
    }

    fn hide(&mut self, note: &Note, cx: &mut Context<Self>) {
        match note {
            Note::Failed(_) => self.problem = None,
            _ => self.hidden.push(note.clone()),
        }
        cx.notify();
    }

    /// The old folder doesn't exist any more.
    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (hosts, host) = (self.hosts.clone(), self.key.host.clone());
        let missing = self.folder(cx);
        let picker = cx.new(|cx| {
            let mut picker = FolderPicker::new(hosts, host, window, cx);
            if let Some(missing) = missing {
                picker.look_beside(&missing, window, cx);
            }
            picker
        });
        // It ends with the picker.
        cx.subscribe_in(&picker, window, |this, _, Picked(folder), window, cx| {
            window.close_dialog(cx);
            let Some(folder) = folder.uri() else {
                return;
            };
            let (link, session) = (this.host(cx).link.clone(), this.key.session.clone());
            this.try_to(async move { link.move_session(&session, folder).await }, cx);
        })
        .detach();
        let title = format!("Where should the agent work now{}?", self.host(cx).on());
        window.open_dialog(cx, move |dialog, _, cx| {
            let width = cx.space(44.0);
            let title = title.clone();
            // Otherwise, Enter would close it, and not go into a folder.
            let dialog = dialog.on_ok(|_, _, _| false);
            dialog.title(title).width(width).child(picker.clone())
        });
    }
}
