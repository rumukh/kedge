//! What the user can do with a whole session: give it another name, or delete it.

use futures_util::future::join_all;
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
use jiff::Timestamp;

use super::Frame;
use crate::{
    automations::lost_with,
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
        let key = pane.read(cx).key.clone();
        // Before the host is there, nobody knows what it's called.
        let Some(title) = pane.read(cx).title(cx) else {
            return;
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
            && pane.read(cx).title(cx).is_none_or(|old| *old != *title)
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
        let mut panes = self.panes.iter().map(|pane| pane.read(cx));
        let pane = panes.find(|pane| pane.key == key);
        let entry = self.hosts.read(cx).entry(&key);
        // It only exists here so far.
        let is_new = pane.is_some_and(Pane::is_new);
        let title = entry.map(|entry| entry.title.clone().into());
        let title = title.or_else(|| pane?.title(cx));
        let host = self.hosts.read(cx).get(&key.host);
        let on = host.on();
        let question: SharedString = match title {
            Some(title) => format!("Delete “{title}”{on}?").into(),
            // The host hasn't said yet what it's called.
            None => format!("Delete this session{on}?").into(),
        };
        let mut text = match is_new {
            true => "The agent hasn't got your prompt yet, and it will be gone.",
            false => {
                "The conversation will be gone for good. Files that the agent has changed stay as they \
                 are."
            }
        }
        .to_owned();
        if let Some(lost) = lost_with(host, &key.session, Timestamp::now()) {
            text.push_str(&format!("\n\n{lost}"));
        }
        let (this, text) = (cx.weak_entity(), SharedString::from(text));
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (this, key) = (this.clone(), key.clone());
            dialog
                .title(question.clone())
                .description(text.clone())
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
        // Without a pane, it's from the list, so the host has it.
        let may_exist = gone.is_empty() || gone.iter().any(|pane| pane.read(cx).may_exist());
        self.drafts.retain(|saved| saved.session != *key);
        if let Some(store) = cx.try_global::<Store>() {
            store.remove_draft(key, &key.chat());
        }
        let ends: Vec<_> = gone
            .into_iter()
            .map(|pane| pane.update(cx, |pane, cx| pane.give_up(cx)))
            .collect();
        if may_exist {
            let (link, session) = self.link_to(key, cx);
            let delete = async move {
                // The host may just be creating it for the first prompt. That has to come first.
                join_all(ends).await;
                link.delete(&session).await
            };
            Self::try_to(delete, window, cx);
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
