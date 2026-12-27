//! What the user is working on: the draft, a waiting prompt that's being changed, and earlier
//! prompts that were brought back.
//!
//! Nothing here may lose what the user has typed. Whatever takes the place of a text puts that text
//! aside, puts it above, or leaves it to undo.

use std::collections::VecDeque;

use crate::{
    content::{Draft, Prompt, Selection, Waiting},
    document::Document,
    fragment::Fragment,
};

#[derive(Debug, Default)]
pub struct Desk {
    /// What the user sees and edits.
    document: Document,
    /// While the user changes a waiting prompt, that's the document, and the draft is here.
    changing: Option<Changing>,
    /// Changes of a waiting prompt that the user has broken off, in case it was a mistake.
    broken_off: Option<(String, Prompt, Document)>,
    /// From old to new.
    earlier: Vec<Prompt>,
    recalled: Option<Recalled>,
    /// Sent, but with images that aren't ready yet.
    leaving: VecDeque<(Destination, Fragment)>,
    /// The app has them, but hasn't said yet that they're safe.
    given: Vec<Outgoing>,
    last_id: u64,
}

#[derive(Debug)]
struct Changing {
    key: String,
    original: Prompt,
    draft: Document,
}

/// The earlier prompt that's shown. As soon as the user does anything with it, it's just a text.
#[derive(Debug, PartialEq)]
struct Recalled {
    index: usize,
    revision: u64,
    selection: Selection,
}

/// A prompt that the user has sent.
///
/// Until the app says that it's safe, it stays in the [`Draft`].
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub id: u64,
    pub to: Destination,
    pub prompt: Prompt,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Destination {
    /// A new prompt.
    Session,
    /// The waiting prompt with this key, which it replaces. It can be empty.
    Waiting(String),
}

impl Desk {
    pub fn document(&self) -> &Document {
        &self.document
    }

    pub fn document_mut(&mut self) -> &mut Document {
        &mut self.document
    }

    fn draft_mut(&mut self) -> &mut Document {
        match &mut self.changing {
            Some(changing) => &mut changing.draft,
            None => &mut self.document,
        }
    }

    /// Sends what's in the editor and empties it. Returns what's ready, which can also be nothing
    /// or something from before.
    pub fn send(&mut self) -> Vec<Outgoing> {
        self.document.finish_composition();
        let content = self.document.content();
        if let Some(changing) = self.changing.take() {
            self.document = changing.draft;
            let destination = Destination::Waiting(changing.key);
            self.leaving.push_back((destination, content));
        } else if !content.to_prompt().is_empty() || content.is_loading() {
            self.document.take();
            self.leaving.push_back((Destination::Session, content));
        }
        self.recalled = None;
        self.ready()
    }

    /// Call this when an image was read. Everything leaves in the order in which it was sent.
    pub fn ready(&mut self) -> Vec<Outgoing> {
        let mut ready = Vec::new();
        while let Some((to, content)) = self
            .leaving
            .pop_front_if(|(_, content)| !content.is_loading())
        {
            let prompt = trimmed(content.to_prompt());
            // If nothing is left without the images that couldn't be read, there's nothing to send.
            if prompt.is_empty() && to == Destination::Session {
                continue;
            }
            if to == Destination::Session && self.earlier.last() != Some(&prompt) {
                self.earlier.push(prompt.clone());
            }
            self.last_id += 1;
            let id = self.last_id;
            ready.push(Outgoing { id, to, prompt });
        }
        self.given.extend_from_slice(&ready);
        ready
    }

    /// Forgets a prompt that nothing can happen to any more.
    pub fn is_safe(&mut self, id: u64) -> bool {
        self.take_given(id).is_some()
    }

    /// Puts a prompt that couldn't be sent back above the draft.
    pub fn put_back(&mut self, id: u64) -> bool {
        let Some(outgoing) = self.take_given(id) else {
            return false;
        };
        self.put_above(&outgoing.prompt);
        true
    }

    fn take_given(&mut self, id: u64) -> Option<Outgoing> {
        let index = self.given.iter().position(|outgoing| outgoing.id == id)?;
        Some(self.given.remove(index))
    }

    fn put_above(&mut self, prompt: &Prompt) {
        self.draft_mut().insert_above(Fragment::from_prompt(prompt));
    }

    /// Shows a waiting prompt for the user to change. The draft stays where it is, with its cursor
    /// and everything that can be undone.
    pub fn change(&mut self, key: String, prompt: Prompt) {
        self.stop_changing();
        let again = self
            .broken_off
            .take()
            .filter(|(last, original, _)| *last == key && *original == prompt);
        let document = again.map_or_else(
            || {
                let content = Fragment::from_prompt(&prompt);
                let end = content.len();
                let selection = Selection {
                    anchor: end,
                    head: end,
                };
                Document::new(&content, selection)
            },
            |(_, _, document)| document,
        );
        self.changing = Some(Changing {
            key,
            original: prompt,
            draft: std::mem::replace(&mut self.document, document),
        });
        self.recalled = None;
    }

    /// Goes back to the draft. Returns the key of the waiting prompt, and the changed version of it
    /// if it was changed.
    pub fn stop_changing(&mut self) -> Option<(String, Option<Prompt>)> {
        let Changing {
            key,
            original,
            draft,
        } = self.changing.take()?;
        self.document.finish_composition();
        let document = std::mem::replace(&mut self.document, draft);
        let prompt = document.content().to_prompt();
        let changed = (prompt != original).then_some(prompt);
        self.broken_off = Some((key.clone(), original, document));
        Some((key, changed))
    }

    /// The key of the waiting prompt that's being changed.
    pub fn changing(&self) -> Option<&str> {
        self.changing.as_ref().map(|changing| changing.key.as_str())
    }

    /// From old to new. What's sent from here is added by itself.
    pub fn set_earlier(&mut self, prompts: Vec<Prompt>) {
        self.earlier = prompts;
        self.recalled = None;
    }

    /// Shows the earlier prompt before or after the current one. Only does that in an empty editor,
    /// or if the user has only looked at earlier prompts since then.
    pub fn recall(&mut self, is_older: bool) -> bool {
        let current = self.recalled.as_ref().filter(|recalled| {
            recalled.revision == self.document.revision()
                && recalled.selection == self.document.selection()
        });
        let index = match current {
            None if !self.document.is_empty() => return false,
            None if is_older => self.earlier.len().checked_sub(1),
            None => return false,
            Some(Recalled { index: 0, .. }) if is_older => return true,
            Some(Recalled { index, .. }) if is_older => Some(index - 1),
            Some(Recalled { index, .. }) => Some(index + 1),
        };
        let Some(index) = index else {
            return false;
        };
        let content = self.earlier.get(index).map(Fragment::from_prompt);
        self.document.set(content.unwrap_or_default());
        self.recalled = Some(Recalled {
            index,
            revision: self.document.revision(),
            selection: self.document.selection(),
        })
        .filter(|recalled| recalled.index < self.earlier.len());
        true
    }

    pub fn draft(&self) -> Draft {
        let (draft, waiting) = match &self.changing {
            None => (&self.document, None),
            Some(changing) => {
                let waiting = Waiting {
                    key: changing.key.clone(),
                    prompt: self.document.content().to_prompt(),
                    selection: self.document.selection(),
                };
                (&changing.draft, Some(waiting))
            }
        };
        let given = self.given.iter().map(|outgoing| outgoing.prompt.clone());
        let leaving = self.leaving.iter().map(|(_, content)| content.to_prompt());
        Draft {
            prompt: draft.content().to_prompt(),
            selection: draft.selection(),
            waiting,
            leaving: given.chain(leaving).collect(),
        }
    }

    /// Brings a saved draft back. If the user has already typed something, that stays below it.
    pub fn restore(&mut self, draft: Draft) {
        let Draft {
            prompt,
            selection,
            waiting,
            leaving,
        } = draft;
        let content = Fragment::from_prompt(&prompt);
        let document = self.draft_mut();
        if document.is_empty() {
            *document = Document::new(&content, selection);
        } else {
            document.insert_above(content);
        }
        // They were on their way, but nobody knows how far they got. The user can decide.
        for prompt in leaving.iter().rev() {
            self.put_above(prompt);
        }
        if let Some(Waiting {
            key,
            prompt,
            selection,
        }) = waiting
        {
            self.change(key, prompt);
            self.document.select(selection.anchor, selection.head);
        }
    }

    /// Takes out images that turned out to be unreadable. Returns whether there were any.
    pub fn drop_unreadable(&mut self) -> bool {
        let mut has_some = self.document.drop_unreadable();
        if let Some(changing) = &mut self.changing {
            has_some |= changing.draft.drop_unreadable();
        }
        has_some
    }
}

/// Without empty lines at the start, and without anything invisible at the end.
fn trimmed(mut prompt: Prompt) -> Prompt {
    use crate::content::Part;

    if let Some(Part::Text(text)) = prompt.parts.first_mut() {
        let start = text.len() - text.trim_start().len();
        let line = text[..start].rfind('\n').map_or(0, |at| at + 1);
        text.drain(..line);
    }
    if let Some(Part::Text(text)) = prompt.parts.last_mut() {
        text.truncate(text.trim_end().len());
    }
    prompt
        .parts
        .retain(|part| !matches!(part, Part::Text(text) if text.is_empty()));
    prompt
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{
        content::{Image, Part},
        fragment::{Chip, Picture},
    };

    fn typed(text: &str) -> Desk {
        let mut desk = Desk::default();
        desk.document_mut().type_text(text);
        desk
    }

    fn text(desk: &Desk) -> &str {
        desk.document().text().as_str()
    }

    fn sent(desk: &mut Desk) -> Vec<(Destination, Prompt)> {
        let ready = desk.send().into_iter();
        ready
            .map(|outgoing| (outgoing.to, outgoing.prompt))
            .collect()
    }

    fn new(prompt: impl Into<Prompt>) -> (Destination, Prompt) {
        (Destination::Session, prompt.into())
    }

    fn image() -> Image {
        Image {
            blob: kedge_core::blob::BlobId("1".into()),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            name: None,
            content: None,
        }
    }

    #[test]
    fn sending_empties_the_editor_and_undo_brings_it_back() {
        let mut desk = typed("\n\n  fix it \n");
        assert_eq!(sent(&mut desk), [new("  fix it")]);
        assert_eq!(text(&desk), "");
        assert!(desk.document_mut().undo());
        assert_eq!(text(&desk), "\n\n  fix it \n");
    }

    #[test]
    fn there_has_to_be_something_to_send() {
        assert_eq!(typed(" \n ").send(), []);
        assert_eq!(text(&typed(" \n ")), " \n ");
    }

    #[test]
    fn a_prompt_waits_for_its_images_and_the_next_one_for_the_first() {
        let picture = Arc::new(Picture::loading(None));
        let mut desk = typed("see ");
        let chip = Fragment::from_chip(Chip::Image(picture.clone()));
        desk.document_mut().insert(chip);
        assert_eq!(desk.send(), []);
        assert_eq!(text(&desk), "", "the user can go on typing");
        desk.document_mut().type_text("next");
        assert_eq!(desk.send(), []);

        picture.arrived(Some(image()));
        let first = Prompt {
            parts: vec![Part::Text("see ".into()), Part::Image(image())],
        };
        let ready = desk.ready().into_iter();
        let ready: Vec<_> = ready.map(|outgoing| outgoing.prompt).collect();
        assert_eq!(ready, [first, "next".into()]);
        assert_eq!(desk.ready(), []);
    }

    #[test]
    fn an_unreadable_image_doesnt_hold_up_the_rest() {
        let picture = Arc::new(Picture::loading(None));
        let chip = Fragment::from_chip(Chip::Image(picture.clone()));
        let mut desk = Desk::default();
        desk.document_mut().insert(chip.clone());
        assert_eq!(desk.send(), []);
        desk.document_mut().type_text("a");
        desk.document_mut().insert(chip);
        picture.arrived(None);
        assert_eq!(desk.ready(), []);
        assert!(desk.drop_unreadable());
        assert_eq!(text(&desk), "a");
        assert!(!desk.drop_unreadable());
    }

    #[test]
    fn a_prompt_that_couldnt_be_sent_comes_back_above_the_new_text() {
        let mut desk = typed("first");
        let id = desk.send()[0].id;
        desk.document_mut().type_text("second");
        assert!(desk.put_back(id));
        assert!(!desk.put_back(id));
        assert_eq!(text(&desk), "first\n\nsecond");
    }

    #[test]
    fn a_sent_prompt_stays_in_the_draft_until_its_safe() {
        let mut desk = typed("one");
        let one = desk.send()[0].id;
        desk.document_mut().type_text("two");
        let two = desk.send()[0].id;
        assert_eq!(desk.draft().leaving, ["one".into(), "two".into()]);
        assert!(desk.is_safe(one));
        assert_eq!(desk.draft().leaving, ["two".into()]);
        assert!(desk.is_safe(two));
        assert!(!desk.is_safe(two));
        assert!(desk.draft().is_empty());
    }

    #[test]
    fn the_draft_stays_while_a_waiting_prompt_is_changed() {
        let mut desk = typed("my ");
        desk.document_mut().type_text("draft");
        desk.document_mut().move_to(1);
        desk.change("7".into(), "waiting".into());
        assert_eq!((text(&desk), desk.changing()), ("waiting", Some("7")));
        desk.document_mut().type_text("!");
        desk.put_above(&"failed".into());

        let changed = (Destination::Waiting("7".into()), "waiting!".into());
        assert_eq!(sent(&mut desk), [changed]);
        assert_eq!((text(&desk), desk.changing()), ("failed\n\nmy draft", None));
        assert_eq!(desk.document().head(), 9);
        while desk.document_mut().undo() {}
        assert_eq!(text(&desk), "");
    }

    #[test]
    fn a_waiting_prompt_can_be_emptied() {
        let mut desk = Desk::default();
        desk.change("7".into(), "waiting".into());
        desk.document_mut().set(Fragment::default());
        let emptied = (Destination::Waiting("7".into()), Prompt::default());
        assert_eq!(sent(&mut desk), [emptied]);
    }

    #[test]
    fn breaking_off_a_change_by_mistake_loses_nothing() {
        let mut desk = typed("draft");
        desk.change("7".into(), "waiting".into());
        assert_eq!(desk.stop_changing(), Some(("7".into(), None)));

        desk.change("7".into(), "waiting".into());
        desk.document_mut().type_text(" more");
        let changed = Some("waiting more".into());
        assert_eq!(desk.stop_changing(), Some(("7".into(), changed)));
        assert_eq!(desk.stop_changing(), None);
        assert_eq!(text(&desk), "draft");

        desk.change("7".into(), "waiting".into());
        assert_eq!(text(&desk), "waiting more");
        // But if it was changed somewhere else in the meantime, that's what counts.
        desk.stop_changing();
        desk.change("7".into(), "other".into());
        assert_eq!(text(&desk), "other");
    }

    #[test]
    fn earlier_prompts_come_back_in_an_empty_editor() {
        let mut desk = Desk::default();
        assert!(!desk.recall(true));
        desk.set_earlier(vec!["one".into(), "two".into()]);
        desk.document_mut().type_text("three");
        desk.send();
        assert!(!desk.recall(false));

        let mut seen = Vec::new();
        for is_older in [true, true, true, true, false, false, false] {
            assert!(desk.recall(is_older));
            seen.push(text(&desk).to_owned());
        }
        assert_eq!(seen, ["three", "two", "one", "one", "two", "three", ""]);
        assert!(!desk.recall(false));
    }

    #[test]
    fn a_text_of_the_user_isnt_replaced_by_an_earlier_prompt() {
        let mut desk = typed("mine");
        desk.set_earlier(vec!["one".into(), "two".into()]);
        assert!(!desk.recall(true));

        desk.document_mut().set(Fragment::default());
        assert!(desk.recall(true));
        desk.document_mut().type_text("!");
        assert!(!desk.recall(true));
        // Moving the cursor means that the arrows are for the text now.
        desk.document_mut().set(Fragment::default());
        assert!(desk.recall(true));
        desk.document_mut().move_to(1);
        assert!(!desk.recall(true));
        assert_eq!(text(&desk), "two");
    }

    #[test]
    fn a_draft_brings_everything_back() {
        let mut desk = typed("draft");
        desk.document_mut().select(1, 3);
        let picture = Arc::new(Picture::loading(None));
        desk.leaving
            .push_back((Destination::Session, Fragment::from_prompt(&"sent ".into())));
        let chip = Fragment::from_chip(Chip::Image(picture));
        desk.leaving[0].1.push(chip);
        desk.change("7".into(), "waiting".into());
        desk.document_mut().move_to(2);

        let mut restored = Desk::default();
        restored.restore(desk.draft());
        assert_eq!(restored.changing(), Some("7"));
        assert_eq!(
            (text(&restored), restored.document().head()),
            ("waiting", 2)
        );
        restored.stop_changing();
        assert_eq!(text(&restored), "sent \n\ndraft");
        assert_eq!(restored.document().selected(), 8..10);
    }

    #[test]
    fn a_draft_that_comes_late_doesnt_replace_what_was_typed_meanwhile() {
        let draft = typed("old").draft();
        let mut desk = typed("new");
        desk.restore(draft);
        assert_eq!(text(&desk), "old\n\nnew");
        assert_eq!(desk.document().head(), desk.document().text().len());
        desk.restore(Draft::default());
        assert_eq!(text(&desk), "old\n\nnew");
    }

    #[test]
    fn a_damaged_draft_does_no_harm() {
        let mut draft = typed("aé").draft();
        draft.selection = Selection {
            anchor: 2,
            head: 99,
        };
        let mut desk = Desk::default();
        desk.restore(draft);
        assert_eq!(desk.document().selected(), 1..3);
    }
}
