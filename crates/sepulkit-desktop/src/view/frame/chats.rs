//! What sub-agents did. Each of them has a chat of its own in the session, and nobody can write
//! there.

use ahp_types::state::SessionStatus;
use gpui_kit::{App, Context, SharedString, Window};
use jiff::Zoned;

use super::Frame;
use crate::{host, view::choices::Choice, words};

impl Frame {
    /// How many chats there are besides the one with the user.
    pub(super) fn count_chats(&self, cx: &App) -> usize {
        let Some(pane) = self.pane().map(|pane| pane.read(cx)) else {
            return 0;
        };
        let session = pane.host(cx).session(&pane.key.session);
        session.map_or(0, |session| host::chats(session).count().saturating_sub(1))
    }

    /// The title of the chat on the screen, unless it's the one with the user.
    pub(super) fn chat_title(&self, cx: &App) -> Option<SharedString> {
        let pane = self.pane()?.read(cx);
        if pane.chat == pane.key.chat() {
            return None;
        }
        let session = pane.host(cx).session(&pane.key.session);
        let mut chats = session.into_iter().flat_map(host::chats);
        let chat = chats.find(|chat| chat.resource == pane.chat);
        let title = chat.map(|chat| chat.title.clone());
        Some(title.unwrap_or_else(|| "Sub-agent".into()).into())
    }

    pub(super) fn show_chats(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.pane().map(|pane| pane.read(cx)) else {
            return;
        };
        let Some(session) = pane.host(cx).session(&pane.key.session) else {
            return;
        };
        let now = Zoned::now();
        let key = pane.key.clone();
        let (chats, choices): (Vec<_>, Vec<_>) = host::chats(session)
            .map(|chat| {
                let status = SessionStatus(chat.status);
                let age = chat.modified_at.parse();
                let note = if status.contains(SessionStatus::InProgress) {
                    "working".to_owned()
                } else if status.contains(SessionStatus::Error) {
                    "failed".to_owned()
                } else {
                    age.map(|at| words::age(at, &now)).unwrap_or_default()
                };
                let is_main = chat.resource == key.chat();
                let choice = Choice {
                    label: match is_main {
                        true => "Your conversation with the agent".into(),
                        false => chat.title.clone().into(),
                    },
                    note: note.into(),
                    is_current: chat.resource == pane.chat,
                    ..Choice::default()
                };
                (chat.resource.clone(), choice)
            })
            .unzip();
        if chats.len() < 2 {
            return;
        }
        let open =
            move |this: &mut Self, index: usize, window: &mut Window, cx: &mut Context<Self>| {
                if let Some(chat) = chats.get(index) {
                    this.open_chat(key.clone(), chat.clone(), window, cx);
                }
            };
        self.pick("Find what a sub-agent did", choices, open, window, cx);
    }

    /// From a sub-agent to the chat with the user.
    pub(super) fn show_main_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = self.pane().map(|pane| pane.read(cx).key.clone()) {
            let chat = key.chat();
            self.open_chat(key, chat, window, cx);
        }
    }
}
