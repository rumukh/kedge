//! What the user can do with a whole session: give it another name, or delete it.

use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Styled as _, Subscription, Window,
    component::{
        Sizable as _, WindowExt as _,
        button::ButtonVariant,
        input::{Input, InputEvent, InputState},
    },
    div,
};

use super::Frame;
use crate::{
    key::SessionKey,
    store::Store,
    view::{commands, look::Look as _, pane::Pane},
};

/// The title of the session on the screen, while the user changes it.
pub struct Renaming {
    key: SessionKey,
    input: Entity<InputState>,
    _heard: Subscription,
}

impl Frame {
    pub(super) fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.pane().filter(|pane| !pane.read(cx).is_new()) else {
            return;
        };
        let (key, title) = {
            let pane = pane.read(cx);
            (pane.key.clone(), pane.title(cx))
        };
        let input = cx.new(|cx| InputState::new(window, cx));
        let heard = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                this.end_renaming(true, cx);
                this.focus_pane(window, cx);
            }
            // The user has clicked somewhere else.
            InputEvent::Blur => this.end_renaming(true, cx),
            _ => {}
        });
        input.update(cx, |input, cx| {
            input.set_value(title, window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.renaming = Some(Renaming {
            key,
            input,
            _heard: heard,
        });
        cx.notify();
    }

    pub(super) fn end_renaming(&mut self, is_wanted: bool, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        cx.notify();
        let title = renaming.input.read(cx).value().trim().to_owned();
        let pane = self.pane().cloned();
        let pane = pane.filter(|pane| pane.read(cx).key == renaming.key);
        if let Some(pane) = pane
            && is_wanted
            && !title.is_empty()
            && title != *pane.read(cx).title(cx)
        {
            pane.update(cx, |pane, cx| pane.rename(title, cx));
        }
    }

    pub(super) fn title_input(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let renaming = self.renaming.as_ref()?;
        let input = Input::new(&renaming.input).small();
        let title = div()
            .w(cx.space(26.0))
            .occlude()
            .key_context(commands::TITLE)
            .on_action(cx.listener(|this, _: &commands::Leave, window, cx| {
                this.end_renaming(false, cx);
                this.focus_pane(window, cx);
            }))
            .child(input);
        Some(title)
    }

    /// Asks first, because nobody can bring it back.
    pub(super) fn ask_to_delete(
        &mut self,
        key: SessionKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entry = self.hosts.read(cx).entry(&key);
        let is_new = entry.is_none();
        let title: SharedString = match entry {
            Some(entry) => entry.title.clone().into(),
            // It only exists here so far.
            None => {
                let mut panes = self.panes.iter().map(|pane| pane.read(cx));
                let Some(pane) = panes.find(|pane| pane.key == key) else {
                    return;
                };
                pane.title(cx)
            }
        };
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let text: SharedString = match is_new {
                true => "Your prompt was never sent, and it will be gone.".into(),
                false => {
                    "The conversation will be gone for good. Files that the agent has changed \
                          stay as they are."
                        .into()
                }
            };
            let (this, key) = (this.clone(), key.clone());
            dialog
                .title(format!("Delete \"{title}\"?"))
                .description(text)
                .show_cancel(true)
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.remove(&key, window, cx));
                    true
                })
        });
    }

    fn remove(&mut self, key: &SessionKey, window: &mut Window, cx: &mut Context<Self>) {
        let is_shown = self.pane().is_some_and(|pane| pane.read(cx).key == *key);
        let is_it = |pane: &mut Entity<Pane>| pane.read(cx).key == *key;
        let gone: Vec<_> = self.panes.extract_if(.., is_it).collect();
        if gone.is_empty() {
            self.drafts.retain(|saved| saved.session != *key);
            if let Some(store) = cx.try_global::<Store>() {
                store.remove_draft(key, &key.chat());
            }
            let (link, session) = self.link_to(key, cx);
            Self::try_to(async move { link.delete(&session).await }, window, cx);
        }
        for (index, pane) in gone.into_iter().enumerate() {
            pane.update(cx, |pane, cx| pane.delete(index == 0, cx));
        }
        self.tell_unsent(cx);
        self.save_soon(cx);
        if is_shown {
            self.is_empty = true;
            self.list.update(cx, |list, cx| list.set_current(None, cx));
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }
}
