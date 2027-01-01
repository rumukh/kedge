//! What the user has written in a conversation and the host doesn't have yet: a draft, and prompts
//! on their way. All of it is on the disk, because Android can end the app at any time.

use ahp_types::{common::Uri, state::ChatState};
use sepulkit_core::id::PromptId;
use sepulkit_desktop::{
    key::SessionKey,
    message,
    outbox::{Outbox, Packed, What, Wish},
    store::{Saved, Start},
    work::When,
};
use sepulkit_editor::{Draft, File, Image, Outgoing, Part, Prompt};

pub struct Desk {
    pub session: SessionKey,
    pub chat: Uri,
    /// What the user is writing.
    pub text: String,
    /// The pictures that belong to it.
    pub images: Vec<Image>,
    /// The other files, such as recordings. All of them are still on the phone.
    pub files: Vec<File>,
    pub outbox: Outbox,
    /// Commands on their way to an extension, as the user has written them.
    orders: Vec<(PromptId, String)>,
    /// The ones that were on their way when the app ended the last time. Nobody knows whether they've done
    /// something, so the user decides whether they go out again, see [`Self::find_lost`].
    lost: Vec<(PromptId, String)>,
    /// What the user has chosen for a new session. It's gone as soon as the host has the session.
    pub start: Option<Start>,
}

impl Desk {
    pub fn new(session: SessionKey) -> Self {
        Self {
            chat: session.chat(),
            session,
            text: String::new(),
            images: Vec::new(),
            files: Vec::new(),
            outbox: Outbox::default(),
            orders: Vec::new(),
            lost: Vec::new(),
            start: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
            && !self.has_attached()
            && self.outbox.is_empty()
            && self.commands().next().is_none()
    }

    pub fn has_attached(&self) -> bool {
        !self.images.is_empty() || !self.files.is_empty()
    }

    /// All commands that the user may still need.
    fn commands(&self) -> impl Iterator<Item = &(PromptId, String)> {
        self.lost.iter().chain(&self.orders)
    }

    /// What it's about, in one line.
    pub fn line(&self) -> String {
        if let Some(sent) = self.outbox.iter().next() {
            return sent.line.clone();
        }
        let mut commands = self.commands();
        match commands.next() {
            Some((_, written)) => message::line(&written.as_str().into()),
            None => message::line(&prompt(&self.text, self.files.clone(), self.images.clone())),
        }
    }

    /// What was on its way when the app ended goes out again. Its images need their content.
    pub fn unpack(saved: Saved) -> Self {
        let draft = saved.draft.prompt();
        let (text, images) = (text_of(draft), draft.images().cloned().collect());
        let files = files_in(draft).cloned().collect();
        let lost = saved.draft.sent().iter();
        let lost = lost.filter(|outgoing| saved.orders.contains(&outgoing.id));
        let lost = lost.map(|outgoing| (outgoing.id, text_of(&outgoing.prompt)));
        let lost = lost.collect();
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
            text,
            images,
            files,
            outbox,
            orders: Vec::new(),
            lost,
            start: saved.start,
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
        let orders = self.commands().map(|(id, written)| Outgoing {
            id: *id,
            replaces: None,
            prompt: written.as_str().into(),
        });
        Saved {
            session: self.session.clone(),
            chat: self.chat.clone(),
            draft: Draft::from(self.draft()).with_sent(sent.chain(orders).collect()),
            later: Vec::new(),
            outbox: self.outbox.saved(),
            orders: self.commands().map(|(id, _)| *id).collect(),
            start: self.start.clone(),
        }
    }

    fn draft(&self) -> Prompt {
        let text = Some(&self.text).filter(|text| !text.is_empty());
        let text = text.map(|text| Part::Text(text.clone()));
        let files = self.files.iter().cloned().map(Part::File);
        let images = self.images.iter().cloned().map(Part::Image);
        Prompt {
            parts: text.into_iter().chain(files).chain(images).collect(),
        }
    }

    /// The user sends this with all the pictures, so it isn't a draft any more. `usual` is what's likely if they
    /// haven't said `when`.
    pub fn send(&mut self, text: &str, when: Option<When>, usual: When, chat: Option<&ChatState>) {
        self.text.clear();
        let outgoing = Outgoing {
            id: PromptId::new(),
            replaces: None,
            prompt: prompt(
                text,
                std::mem::take(&mut self.files),
                std::mem::take(&mut self.images),
            ),
        };
        let start = self.start.as_ref();
        let wish = Wish {
            when,
            usual,
            model: start.and_then(|start| start.model.clone()),
            ..Wish::default()
        };
        self.outbox.add(outgoing, wish, chat);
    }

    /// The user gives this to an extension, so it isn't a draft any more. But it stays on the disk until
    /// [that's over](Self::is_over), or it would be gone if Android ends the app in the meantime.
    pub fn order(&mut self, id: PromptId, written: &str) {
        self.text.clear();
        self.orders.push((id, written.to_owned()));
    }

    pub fn is_over(&mut self, order: PromptId) {
        self.orders.retain(|(id, _)| *id != order);
    }

    /// Puts the commands that nobody knows more about back into the prompt. Returns the first line of each.
    /// Whoever calls this tells the user.
    pub fn find_lost(&mut self) -> Vec<String> {
        let lost = std::mem::take(&mut self.lost);
        let lost: Vec<Prompt> = lost.iter().map(|(_, text)| text.as_str().into()).collect();
        for command in lost.iter().rev() {
            self.put_back(command);
        }
        lost.iter().map(message::line).collect()
    }

    /// Everything that the user has written here, also what was on its way. Nothing of it is left, and
    /// nothing goes to the host any more.
    pub fn take_all(&mut self) -> Prompt {
        let sent = self.outbox.give_back();
        let sent = sent.iter().filter(|sending| !sending.is_removal());
        for sending in sent.rev() {
            self.put_back(&sending.prompt);
        }
        self.lost.append(&mut self.orders);
        self.find_lost();
        let all = self.draft();
        self.text.clear();
        self.images.clear();
        self.files.clear();
        all
    }

    /// Puts a prompt that nobody wants before what the user is writing now. Returns its text.
    pub fn put_back(&mut self, prompt: &Prompt) -> String {
        let text = text_of(prompt).trim_end().to_owned();
        self.text = match self.text.trim().is_empty() {
            true => text.clone(),
            false => format!("{text}\n\n{}", self.text),
        };
        self.images.splice(0..0, prompt.images().cloned());
        self.files.splice(0..0, files_in(prompt).cloned());
        text
    }
}

/// Each file has a line below the text. The pictures are all in the last one, so they're shown beside each
/// other.
fn prompt(text: &str, files: Vec<File>, images: Vec<Image>) -> Prompt {
    let mut parts = Vec::new();
    let text = text.trim_end();
    if !text.is_empty() {
        parts.push(Part::Text(text.to_owned()));
    }
    let files = files.into_iter().map(|file| ("\n", Part::File(file)));
    let images = images.into_iter().enumerate();
    let images = images.map(|(index, image)| {
        let before = if index == 0 { "\n" } else { " " };
        (before, Part::Image(image))
    });
    for (before, part) in files.chain(images) {
        if !parts.is_empty() {
            parts.push(Part::Text(before.to_owned()));
        }
        parts.push(part);
    }
    Prompt { parts }
}

/// Those that are still on the phone.
pub fn files_in(prompt: &Prompt) -> impl Iterator<Item = &File> {
    prompt.parts.iter().filter_map(|part| match part {
        Part::File(file) if file.is_here => Some(file),
        _ => None,
    })
}

/// What the user has typed in a prompt.
fn text_of(prompt: &Prompt) -> String {
    let parts = prompt.parts.iter().filter_map(|part| match part {
        Part::Image(_) => None,
        Part::File(file) if file.is_here => None,
        Part::Text(text) => Some(text.as_str()),
        Part::File(file) => Some(file.label.as_str()),
        Part::Session(session) => Some(session.title.as_str()),
        Part::Pasted(text) => Some(text),
    });
    parts.collect()
}

#[cfg(test)]
mod tests {
    use sepulkit_core::blob::BlobId;
    use sepulkit_desktop::{folder::Folder, key::HostId};
    use sepulkit_link::extension::select_model;

    use super::*;

    fn send(desk: &mut Desk, text: &str, when: When) {
        desk.send(text, Some(when), When::default(), None);
    }

    /// Android has ended the app, and it starts again.
    fn restart(desk: &Desk) -> Desk {
        let saved = serde_json::to_string(&desk.pack()).unwrap();
        Desk::unpack(serde_json::from_str(&saved).unwrap())
    }

    #[test]
    fn a_prompt_is_never_only_in_memory() {
        let mut desk = Desk::new(SessionKey::fresh(&HostId::here()));
        assert!(desk.pack().is_empty());
        desk.text = "One".into();
        assert_eq!(restart(&desk).text, "One");
        send(&mut desk, "One", When::Now);
        send(&mut desk, "Two", When::Later);
        desk.text = "Three".into();

        let id = desk.outbox.iter().next().unwrap().id;
        let mut desk = restart(&restart(&desk));
        assert_eq!(desk.text, "Three");
        let sent = desk.outbox.iter().map(|it| (it.line.as_str(), it.when));
        assert_eq!(
            sent.collect::<Vec<_>>(),
            [("One", When::Now), ("Two", When::Later)]
        );
        // With the same ID, the host counts it only once.
        assert_eq!(desk.outbox.iter().next().unwrap().id, id);

        assert_eq!(desk.put_back(&"One".into()), "One");
        assert_eq!(desk.text, "One\n\nThree");
    }

    #[test]
    fn a_command_comes_back_if_nobody_knows_how_it_ended() {
        let mut desk = Desk::new(SessionKey::fresh(&HostId::here()));
        send(&mut desk, "One", When::Now);
        let (first, second) = (PromptId::new(), PromptId::new());
        desk.text = "/todo.add Milk".into();
        desk.order(first, "/todo.add Milk");
        desk.order(second, "/todo.add Bread");
        desk.is_over(first);
        desk.text = "Two".into();
        assert!(!desk.is_empty());
        // Until the user has heard of it, that can happen again and again.
        let mut desk = restart(&restart(&desk));
        assert_eq!(desk.text, "Two");
        let sent = desk.outbox.iter().map(|it| it.line.as_str());
        assert_eq!(sent.collect::<Vec<_>>(), ["One"], "it isn't for the agent");
        assert_eq!(desk.find_lost(), ["/todo.add Bread"]);
        assert_eq!(desk.text, "/todo.add Bread\n\nTwo");
        desk.text.clear();
        assert_eq!(restart(&desk).find_lost(), [""; 0]);

        // The same if the user takes everything to another session.
        let mut desk = Desk::new(SessionKey::fresh(&HostId::here()));
        desk.order(first, "/todo.add Milk\nand more");
        assert_eq!(desk.line(), "/todo.add Milk");
        let mut desk = restart(&desk);
        desk.order(second, "/todo.add Bread");
        desk.text = "Two".into();
        let all = text_of(&desk.take_all());
        assert_eq!(all, "/todo.add Milk\nand more\n\n/todo.add Bread\n\nTwo");
        assert!(desk.is_empty());
    }

    #[test]
    fn pictures_go_along_with_the_text() {
        let image = |blob: &str| Image {
            blob: BlobId(blob.into()),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            name: None,
            content: None,
        };
        let mut desk = Desk::new(SessionKey::fresh(&HostId::here()));
        desk.text = "Look".into();
        desk.images = vec![image("aa"), image("bb")];
        let mut desk = restart(&desk);
        assert_eq!((&*desk.text, desk.images.len()), ("Look", 2));
        assert_eq!(desk.line(), "Look");
        send(&mut desk, "Look ", When::Now);
        assert!(desk.text.is_empty() && desk.images.is_empty());
        desk.images = vec![image("cc")];
        send(&mut desk, "", When::Later);
        let desk = restart(&desk);
        let sent: Vec<_> = desk.outbox.iter().map(|it| it.prompt.clone()).collect();
        let text = |prompt: &Prompt| message::message(prompt, None, Vec::new()).text;
        assert_eq!(text(&sent[0]), "Look\n[Image 1] [Image 2]");
        assert_eq!(text(&sent[1]), "[Image]");

        let mut other = Desk::new(SessionKey::fresh(&HostId::here()));
        (other.text, other.images) = ("More".into(), vec![image("dd")]);
        assert_eq!(other.put_back(&sent[0]), "Look");
        assert_eq!(other.text, "Look\n\nMore");
        let images = other.images.iter().map(|image| &*image.blob.0);
        assert_eq!(images.collect::<Vec<_>>(), ["aa", "bb", "dd"]);
    }

    #[test]
    fn files_go_along_until_a_computer_has_them() {
        let file = |name: &str| File {
            path: format!("/files/1/{name}"),
            label: name.into(),
            is_here: true,
        };
        let mut desk = Desk::new(SessionKey::fresh(&HostId::here()));
        desk.text = "Listen".into();
        desk.files = vec![file("a.ogg"), file("b.ogg")];
        let mut desk = restart(&desk);
        assert_eq!((&*desk.text, desk.files.len()), ("Listen", 2));
        send(&mut desk, "Listen", When::Now);
        assert!(desk.files.is_empty());
        let desk = restart(&desk);
        let sent = desk.outbox.iter().next().unwrap().prompt.clone();
        let text = message::message(&sent, None, Vec::new()).text;
        assert_eq!(text, "Listen\n`/files/1/a.ogg`\n`/files/1/b.ogg`");

        let mut other = Desk::new(SessionKey::fresh(&HostId::here()));
        other.files = vec![file("c.ogg")];
        assert_eq!(other.put_back(&sent), "Listen");
        let names = other.files.iter().map(|file| &*file.label);
        assert_eq!(names.collect::<Vec<_>>(), ["a.ogg", "b.ogg", "c.ogg"]);
    }

    #[test]
    fn a_new_session_keeps_what_the_user_has_chosen() {
        let mut desk = Desk::new(SessionKey::fresh(&HostId::here()));
        desk.start = Some(Start {
            folder: Some(Folder::new("/srv/site")),
            has_trusted: true,
            model: Some(select_model("large", Some("high"))),
            ..Start::default()
        });
        desk.text = "Half a thou".into();
        let mut desk = restart(&desk);
        assert_eq!(desk.line(), "Half a thou");
        send(&mut desk, "Fix it\nnow", When::Later);
        let desk = restart(&desk);
        let start = desk.start.as_ref().unwrap();
        assert_eq!(start.folder, Some(Folder::new("/srv/site")));
        assert!(start.has_trusted);
        let sent = desk.outbox.iter().next().unwrap();
        assert_eq!(sent.model, start.model, "the host has to know it at once");
        assert_eq!(desk.line(), sent.line);
    }
}
