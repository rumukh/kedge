//! How the [notes](Note) about a session look, and what can be done about them.

use ahp_types::common::Uri;
use gpui_kit::{
    App, Context, Div, ParentElement as _, Styled as _, Svg, Window,
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    div,
};

use super::{Hint, Pane, composer::NEW_AUTOMATION};
use crate::{
    note::Note,
    sessions::Entry,
    view::{
        commands, folder_picker::ask_for_another, icon::Icon, look::Look as _, sources::EnterKey,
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
        let (host, session) = (self.host(cx), &self.key.session);
        if self.start.is_some() {
            let model = self.model(cx).filter(|_| host.can_change());
            let note = model.and_then(|model| Note::about_key(host, &model.id));
            return note.into_iter().collect();
        }
        let mut notes = Note::all(host, session, &self.chat);
        if let Some(folder) = &self.trust {
            Note::ask_for_trust(&mut notes, folder, host, session);
        }
        let can_change = self.host(cx).can_change();
        let is_shown =
            |note: &Note| !self.hidden.contains(note) && (can_change || !note.is_a_question());
        notes.into_iter().filter(is_shown).collect()
    }

    /// If nobody has answered that yet, it stays. The user is about to choose a model, and for the host, that's
    /// already going on with the session.
    pub(super) fn ask_for_trust(&mut self, cx: &App) {
        if self.trust.is_none() {
            let mut notes = self.all_notes(cx).into_iter();
            self.trust = notes.find_map(|note| match note {
                Note::Untrusted { folder, .. } => Some(folder),
                _ => None,
            });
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
            Note::Untrusted { .. } => (Icon::Shield, theme.warning),
            Note::Incomplete(_) | Note::Instructions(_) => (Icon::Warning, cx.quiet()),
            Note::NoModel(_) | Note::NeedsKey { .. } | Note::NoFolder(_) => {
                (Icon::Warning, theme.warning)
            }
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
            false => {
                let is_locked = matches!(
                    note,
                    Note::Untrusted {
                        is_locked: true,
                        ..
                    }
                );
                let no = match is_locked {
                    true => "Don't trust it",
                    false => "Ask me every time",
                };
                (note.text(host.place()), no)
            }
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
            Note::NeedsKey { source, .. } => {
                let (host, source) = (self.key.host.clone(), Some(source.clone()));
                vec![
                    button("key", "Enter another key…")
                        .on_click(commands::run(EnterKey { host, source })),
                ]
            }
            Note::NoFolder(_) => vec![
                button("folder", "Choose a folder")
                    .on_click(cx.listener(|this, _, window, cx| this.choose_folder(window, cx))),
            ],
            Note::Untrusted { .. } => {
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

    /// The old folder may not exist any more, or the user wants to go on somewhere else.
    pub fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(start) = self.start.clone() {
            // It's too late once the first prompt is on its way.
            if !self.is_locked() {
                start.update(cx, |start, cx| start.change_folder(window, cx));
            }
            return;
        }
        let (hosts, host) = (self.hosts.clone(), self.key.host.clone());
        let missing = self.folder(cx).filter(|_| self.extra(cx).folder_missing);
        let chosen =
            |this: &mut Self, folder: Option<Uri>, _: &mut Window, cx: &mut Context<Self>| {
                let (link, session) = (this.host(cx).link.clone(), this.key.session.clone());
                let paths = &this.host(cx).paths;
                this.trust = folder.as_ref().and_then(|folder| paths.folder(folder));
                this.try_to(async move { link.move_session(&session, folder).await }, cx);
            };
        let entry = self.hosts.read(cx).entry(&self.key);
        let is_chat = entry.is_some_and(Entry::is_chat);
        ask_for_another(hosts, host, missing, is_chat, chosen, window, cx);
    }
}
