//! What the user has written in a conversation and the host doesn't have yet: a draft, and prompts
//! on their way. All of it is on the disk, because Android can end the app at any time.

use ahp_types::{common::Uri, state::ChatState};
use kedge_core::id::PromptId;
use kedge_desktop::{
    key::SessionKey,
    outbox::{Outbox, Packed, What, Wish},
    store::Saved,
    work::When,
};
use kedge_editor::{Draft, Outgoing, Prompt};

pub struct Desk {
    pub session: SessionKey,
    pub chat: Uri,
    pub draft: Prompt,
    pub outbox: Outbox,
}

impl Desk {
    pub fn new(session: SessionKey) -> Self {
        Self {
            chat: session.chat(),
            session,
            draft: Prompt::default(),
            outbox: Outbox::default(),
        }
    }

    /// What was on its way when the app ended goes out again.
    pub fn unpack(saved: Saved) -> Self {
        let draft = saved.draft.prompt().clone();
        let mut outbox = Outbox::default();
        outbox.restore(Packed::from_draft(
            &saved.draft,
            &saved.later,
            saved.outbox,
            &saved.orders,
        ));
        Self {
            session: saved.session,
            chat: saved.chat,
            draft,
            outbox,
        }
    }

    /// For the disk, in the same form as the desktop app's.
    pub fn pack(&self) -> Saved {
        let sent = self.outbox.iter().filter(|sending| !sending.is_removal());
        let sent = sent.map(|sending| Outgoing {
            id: sending.id,
            replaces: (sending.what != What::New).then(|| sending.name.clone()),
            prompt: Prompt::clone(&sending.prompt),
        });
        Saved {
            session: self.session.clone(),
            chat: self.chat.clone(),
            draft: Draft::from(self.draft.clone()).with_sent(sent.collect()),
            later: Vec::new(),
            outbox: self.outbox.saved(),
            orders: Vec::new(),
            start: None,
        }
    }

    pub fn write(&mut self, text: &str) {
        self.draft = match text.is_empty() {
            true => Prompt::default(),
            false => text.into(),
        };
    }

    /// The user sends this, so it isn't a draft any more.
    pub fn send(&mut self, text: &str, when: When, chat: Option<&ChatState>) {
        self.draft = Prompt::default();
        let outgoing = Outgoing {
            id: PromptId::new(),
            replaces: None,
            prompt: text.into(),
        };
        let wish = Wish {
            when: Some(when),
            ..Wish::default()
        };
        self.outbox.add(outgoing, wish, chat);
    }

    /// Puts a prompt that nobody wants before what the user is writing now. Returns its text.
    pub fn put_back(&mut self, prompt: &Prompt) -> String {
        let text = prompt.plain_text();
        let rest = self.draft.plain_text();
        let whole = match rest.trim().is_empty() {
            true => text.clone(),
            false => format!("{text}\n\n{rest}"),
        };
        self.write(&whole);
        text
    }
}

#[cfg(test)]
mod tests {
    use kedge_desktop::key::HostId;

    use super::*;

    /// Android has ended the app, and it starts again.
    fn restart(desk: &Desk) -> Desk {
        let saved = serde_json::to_string(&desk.pack()).unwrap();
        Desk::unpack(serde_json::from_str(&saved).unwrap())
    }

    #[test]
    fn a_prompt_is_never_only_in_memory() {
        let mut desk = Desk::new(SessionKey::fresh(&HostId::here()));
        assert!(desk.pack().is_empty());
        desk.write("One");
        assert_eq!(restart(&desk).draft.plain_text(), "One");
        desk.send("One", When::Now, None);
        desk.send("Two", When::Later, None);
        desk.write("Three");

        let id = desk.outbox.iter().next().unwrap().id;
        let mut desk = restart(&restart(&desk));
        assert_eq!(desk.draft.plain_text(), "Three");
        let sent = desk.outbox.iter().map(|it| (it.line.as_str(), it.when));
        assert_eq!(
            sent.collect::<Vec<_>>(),
            [("One", When::Now), ("Two", When::Later)]
        );
        // With the same ID, the host counts it only once.
        assert_eq!(desk.outbox.iter().next().unwrap().id, id);

        assert_eq!(desk.put_back(&"One".into()), "One");
        assert_eq!(desk.draft.plain_text(), "One\n\nThree");
    }
}
