//! What the user is working on: the draft, a waiting prompt that's being changed, and earlier
//! prompts that were brought back.
//!
//! Nothing here may lose what the user has typed. Whatever takes the place of a text puts that text
//! aside, puts it above, or leaves it to undo.

use kedge_core::id::PromptId;

use crate::{
    content::{Draft, Outgoing, Prompt, Selection, Waiting},
    document::{Document, DocumentId, Mark},
    fragment::{Fragment, Picture},
};

/// Nobody leaves more changes of waiting prompts unfinished.
const MOST_LEFT: usize = 20;

#[derive(Debug, Default)]
pub struct Desk {
    /// What the user sees and edits.
    document: Document,
    /// While the user changes a waiting prompt, that's the document, and the draft is in here.
    changing: Option<Changing>,
    /// Changes that the user hasn't sent. They are still there when the user comes back to them.
    left: Vec<Left>,
    /// From old to new.
    earlier: Vec<Prompt>,
    recalled: Option<Recalled>,
    /// Sent, but with images that aren't ready yet, or after a prompt with such images.
    leaving: Vec<Leaving>,
    /// The app has them, but hasn't said yet what became of them.
    given: Vec<Outgoing>,
    returned: Option<Returned>,
}

#[derive(Debug)]
struct Changing {
    key: String,
    /// What the waiting prompt says as long as nothing is sent.
    original: Prompt,
    draft: Document,
}

/// A waiting prompt with changes that aren't sent.
#[derive(Debug)]
struct Left {
    key: String,
    original: Prompt,
    document: Document,
}

#[derive(Debug)]
struct Leaving {
    id: PromptId,
    content: Fragment,
    /// The key of the waiting prompt that it takes the place of, and what that says.
    waiting: Option<(String, Prompt)>,
}

/// The earlier prompt that's shown. As soon as the user does anything with it, it's just a text.
#[derive(Debug, PartialEq)]
struct Recalled {
    index: usize,
    revision: u64,
    selection: Selection,
}

/// The last prompt that came back, as long as nothing else has changed in the draft.
#[derive(Debug)]
struct Returned {
    id: PromptId,
    end: usize,
    draft: (DocumentId, u64),
}

impl Left {
    fn is_changed(&self) -> bool {
        let content = self.document.content();
        self.document.has_marks() || content.is_loading() || content.to_prompt() != self.original
    }

    fn save(key: &str, original: &Prompt, document: &Document) -> Waiting {
        Waiting {
            key: key.into(),
            original: original.clone(),
            prompt: document.content().to_prompt(),
            selection: document.saved_selection(),
        }
    }
}

impl From<Waiting> for Left {
    fn from(waiting: Waiting) -> Self {
        let content = Fragment::from_prompt(&waiting.prompt);
        Self {
            key: waiting.key,
            original: waiting.original,
            document: Document::new(&content, waiting.selection),
        }
    }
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

    fn documents(&self) -> impl Iterator<Item = &Document> {
        let draft = self.changing.iter().map(|changing| &changing.draft);
        let left = self.left.iter().map(|left| &left.document);
        std::iter::once(&self.document).chain(draft).chain(left)
    }

    fn documents_mut(&mut self) -> impl Iterator<Item = &mut Document> {
        let draft = self.changing.iter_mut().map(|changing| &mut changing.draft);
        let left = self.left.iter_mut().map(|left| &mut left.document);
        std::iter::once(&mut self.document).chain(draft).chain(left)
    }

    /// The document that something still has to be pasted into. That may not be the one that the
    /// user sees now.
    pub fn marked(&self, mark: Mark) -> Option<&Document> {
        self.documents()
            .find(|document| document.marked(mark).is_some())
    }

    pub fn fill(&mut self, mark: Mark, new: Fragment) {
        let mut documents = self.documents_mut();
        if let Some(document) = documents.find(|document| document.marked(mark).is_some()) {
            document.fill(mark, new);
        }
    }

    /// Sends what's in the editor and empties it. Returns what's ready, which can also be nothing
    /// or something from before.
    pub fn send(&mut self) -> Vec<Outgoing> {
        self.document.finish_composition();
        let content = self.document.content();
        let waiting = self.changing.take().map(|changing| {
            self.document = changing.draft;
            (changing.key, changing.original)
        });
        if waiting.is_none() {
            if content.is_blank() {
                return self.ready();
            }
            self.document.take();
        }
        self.recalled = None;
        self.leaving.push(Leaving {
            id: PromptId::new(),
            content,
            waiting,
        });
        self.ready()
    }

    /// What can leave now. Call this when an image was read. Everything leaves in the order in which
    /// it was sent.
    pub fn ready(&mut self) -> Vec<Outgoing> {
        let mut waiting = self.leaving.iter();
        let first = waiting.position(|leaving| !leaving.content.is_complete());
        let ready = self.leaving.drain(..first.unwrap_or(self.leaving.len()));
        let ready: Vec<_> = ready
            .map(|leaving| Outgoing {
                id: leaving.id,
                replaces: leaving.waiting.map(|(key, _)| key),
                prompt: trimmed(leaving.content.to_prompt()),
            })
            .collect();
        self.give(&ready);
        ready
    }

    /// Whether something that the user has sent is still here.
    pub fn is_leaving(&self) -> bool {
        !self.leaving.is_empty()
    }

    fn give(&mut self, outgoing: &[Outgoing]) {
        for Outgoing {
            replaces, prompt, ..
        } in outgoing
        {
            if replaces.is_none() && self.earlier.last() != Some(prompt) {
                self.earlier.push(prompt.clone());
            }
        }
        self.given.extend_from_slice(outgoing);
    }

    /// Forgets a prompt that nothing can happen to any more.
    pub fn arrived(&mut self, id: PromptId) -> bool {
        self.take_given(id).is_some()
    }

    /// Puts a prompt that couldn't be sent back above the draft. Several of them stay in the order
    /// in which they were sent.
    pub fn put_back(&mut self, id: PromptId) -> bool {
        let Some(outgoing) = self.take_given(id) else {
            return false;
        };
        let last = self.returned.take();
        let draft = self.draft_mut();
        let state = (draft.id(), draft.revision());
        let last = last.filter(|last| last.id < id && last.draft == state);
        let at = last.map_or(0, |last| last.end);
        let end = draft.insert_paragraph(at, Fragment::from_prompt(&outgoing.prompt));
        self.returned = Some(Returned {
            id,
            end,
            draft: (draft.id(), draft.revision()),
        });
        true
    }

    fn take_given(&mut self, id: PromptId) -> Option<Outgoing> {
        let index = self.given.iter().position(|outgoing| outgoing.id == id)?;
        Some(self.given.remove(index))
    }

    /// Shows a waiting prompt for the user to change. The draft stays where it is, with its cursor
    /// and everything that can be undone.
    pub fn change(&mut self, key: String, prompt: Prompt) {
        self.leave();
        let left = self.left.iter().position(|left| left.key == key);
        let left = left.map(|index| self.left.remove(index));
        let content = Fragment::from_prompt(&prompt);
        let original = content.to_prompt();
        // If it was changed somewhere else in the meantime, that's what counts.
        let left = left.filter(|left| left.original == original);
        self.show(left.unwrap_or_else(|| {
            let end = content.len();
            let selection = Selection {
                anchor: end,
                head: end,
            };
            Left {
                key,
                original,
                document: Document::new(&content, selection),
            }
        }));
    }

    fn show(&mut self, waiting: Left) {
        let Left {
            key,
            original,
            document,
        } = waiting;
        let draft = std::mem::replace(&mut self.document, document);
        self.changing = Some(Changing {
            key,
            original,
            draft,
        });
        self.recalled = None;
    }

    fn back_to_draft(&mut self) -> Option<Left> {
        let Changing {
            key,
            original,
            draft,
        } = self.changing.take()?;
        self.document.finish_composition();
        Some(Left {
            key,
            original,
            document: std::mem::replace(&mut self.document, draft),
        })
    }

    /// Goes back to the draft. Returns the key of the waiting prompt, and whether there are changes
    /// that weren't sent. They are kept.
    pub fn leave(&mut self) -> Option<(String, bool)> {
        let left = self.back_to_draft()?;
        let key = left.key.clone();
        let is_changed = left.is_changed();
        if is_changed {
            self.left.push(left);
            if self.left.len() > MOST_LEFT {
                self.left.remove(0);
            }
        }
        Some((key, is_changed))
    }

    /// Goes back to the draft because the waiting prompt is gone. Changes go into the draft. Returns
    /// whether the user was changing one.
    pub fn stopped_waiting(&mut self) -> bool {
        let Some(left) = self.back_to_draft() else {
            return false;
        };
        if left.is_changed() {
            self.document.put_above(left.document);
        }
        true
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
                let waiting = Left::save(&changing.key, &changing.original, &self.document);
                (&changing.draft, Some(waiting))
            }
        };
        let left = self.left.iter();
        let unfinished = self.leaving.iter();
        Draft {
            prompt: draft.content().to_prompt(),
            selection: draft.saved_selection(),
            waiting,
            left: left
                .map(|left| Left::save(&left.key, &left.original, &left.document))
                .collect(),
            sent: self.given.clone(),
            unfinished: unfinished
                .map(|leaving| leaving.content.to_prompt())
                .collect(),
        }
    }

    /// Brings a saved draft back. If the user has already typed something, that stays below it.
    ///
    /// Returns what was on its way to the host. Nobody knows whether it got there, so it has to be
    /// sent again.
    pub fn restore(&mut self, draft: Draft) -> Vec<Outgoing> {
        let Draft {
            prompt,
            selection,
            waiting,
            left,
            mut sent,
            unfinished,
        } = draft;
        let content = Fragment::from_prompt(&prompt);
        let document = self.draft_mut();
        if document.is_empty() && !document.has_marks() {
            *document = Document::new(&content, selection);
        } else {
            document.insert_paragraph(0, content);
        }
        // They may be incomplete, so the user has to look at them again.
        let mut end = 0;
        for prompt in &unfinished {
            end = document.insert_paragraph(end, Fragment::from_prompt(prompt));
        }
        self.left.extend(left.into_iter().map(Left::from));
        if let Some(waiting) = waiting {
            let waiting = Left::from(waiting);
            // The user may already be changing another one.
            if self.changing.is_none() {
                self.show(waiting);
            } else if waiting.is_changed() {
                self.left.push(waiting);
            }
        }
        sent.retain(|sent| self.given.iter().all(|given| given.id != sent.id));
        self.give(&sent);
        sent
    }

    /// Whether an image is part of anything here, or of its copies.
    pub fn has_picture(&self, picture: &Picture) -> bool {
        let leaving = self.leaving.iter().map(|leaving| &leaving.content);
        self.documents()
            .any(|document| document.has_picture(picture))
            || leaving
                .flat_map(Fragment::chips)
                .any(|chip| chip.is(picture))
    }

    /// Takes out images that turned out to be unreadable. Returns whether there were any.
    ///
    /// Without them, a prompt isn't what the user has sent. So it comes back, and a waiting prompt
    /// stays as it was.
    pub fn drop_unreadable(&mut self) -> bool {
        let mut has_some = false;
        for document in self.documents_mut() {
            has_some |= document.drop_unreadable();
        }
        let mut returned = Vec::new();
        self.leaving.retain_mut(|leaving| {
            if !leaving.content.drop_unreadable() {
                return true;
            }
            has_some = true;
            let original = leaving.waiting.as_ref();
            let original = original.map(|(_, original)| Fragment::from_prompt(original));
            returned.push(std::mem::take(&mut leaving.content));
            leaving.content = original.unwrap_or_default();
            leaving.waiting.is_some()
        });
        returned.retain(|content| !content.is_blank());
        let mut end = 0;
        for content in returned {
            end = self.draft_mut().insert_paragraph(end, content);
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
        content::Part,
        fragment::{Chip, Picture},
        testing::image,
    };

    fn typed(text: &str) -> Desk {
        let mut desk = Desk::default();
        desk.document_mut().type_text(text);
        desk
    }

    fn text(desk: &Desk) -> &str {
        desk.document().text().as_str()
    }

    /// Each with the key of the waiting prompt that it replaces.
    fn sent(desk: &mut Desk) -> Vec<(Option<String>, Prompt)> {
        let ready = desk.send().into_iter();
        ready
            .map(|outgoing| (outgoing.replaces, outgoing.prompt))
            .collect()
    }

    #[test]
    fn sending_empties_the_editor_and_undo_brings_it_back() {
        let mut desk = typed("\n\n  fix it \n");
        assert_eq!(sent(&mut desk), [(None, "  fix it".into())]);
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
    fn a_prompt_comes_back_if_its_image_cant_be_read() {
        let picture = Arc::new(Picture::loading(None));
        let chip = Fragment::from_chip(Chip::Image(picture.clone()));
        let mut desk = typed("see ");
        desk.document_mut().insert(chip.clone());
        assert_eq!(desk.send(), []);
        desk.document_mut().type_text("next");
        assert_eq!(desk.send(), []);
        desk.document_mut().insert(chip.clone());
        assert_eq!(desk.send(), []);
        desk.document_mut().insert(chip);
        desk.document_mut().type_text("a");

        picture.arrived(None);
        assert!(desk.drop_unreadable());
        assert_eq!(text(&desk), "see \n\na");
        assert_eq!(desk.ready()[0].prompt, "next".into());
        assert_eq!(desk.ready(), []);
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
    fn several_prompts_come_back_in_their_order() {
        let mut desk = Desk::default();
        let ids = ["one", "two", "three", "four"].map(|text| {
            desk.document_mut().type_text(text);
            desk.send()[0].id
        });
        for id in &ids[..2] {
            desk.put_back(*id);
        }
        assert_eq!(text(&desk), "one\n\ntwo");
        desk.document_mut().type_text(" and more");
        for id in &ids[2..] {
            desk.put_back(*id);
        }
        assert_eq!(text(&desk), "three\n\nfour\n\none\n\ntwo and more");
    }

    #[test]
    fn a_sent_prompt_stays_in_the_draft_until_it_has_arrived() {
        let mut desk = typed("one");
        let one = desk.send()[0].id;
        desk.document_mut().type_text("two");
        let two = desk.send()[0].id;
        let sent = |desk: &Desk| -> Vec<(PromptId, String)> {
            let draft = desk.draft();
            let sent = draft.sent().iter();
            sent.map(|sent| (sent.id, sent.prompt.plain_text()))
                .collect()
        };
        assert_eq!(sent(&desk), [(one, "one".into()), (two, "two".into())]);
        assert!(desk.arrived(one));
        assert_eq!(sent(&desk), [(two, "two".into())]);
        assert!(desk.arrived(two));
        assert!(!desk.arrived(two));
        assert!(desk.draft().is_empty());
    }

    #[test]
    fn after_a_crash_a_prompt_is_sent_again_with_the_same_id() {
        let mut desk = typed("one");
        let outgoing = desk.send();
        desk.document_mut().type_text("draft");
        let mut restored = Desk::default();
        assert_eq!(restored.restore(desk.draft()), outgoing);
        assert_eq!(text(&restored), "draft");
        assert!(!restored.draft().sent().is_empty(), "it can crash again");
        assert_eq!(restored.restore(desk.draft()), [], "only once");
        assert!(restored.arrived(outgoing[0].id));
        restored.document_mut().set(Fragment::default());
        assert!(restored.recall(true));
        assert_eq!(text(&restored), "one");
    }

    #[test]
    fn the_draft_stays_while_a_waiting_prompt_is_changed() {
        let mut desk = typed("failed");
        let id = desk.send()[0].id;
        desk.document_mut().type_text("my ");
        desk.document_mut().type_text("draft");
        desk.document_mut().move_to(1);
        desk.change("7".into(), "waiting".into());
        assert_eq!((text(&desk), desk.changing()), ("waiting", Some("7")));
        desk.document_mut().type_text("!");
        desk.put_back(id);

        assert_eq!(sent(&mut desk), [(Some("7".into()), "waiting!".into())]);
        assert_eq!(desk.draft().sent()[0].replaces, Some("7".into()));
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
        assert_eq!(sent(&mut desk), [(Some("7".into()), Prompt::default())]);
    }

    #[test]
    fn an_unreadable_image_doesnt_empty_a_waiting_prompt() {
        let picture = Arc::new(Picture::loading(None));
        let mut desk = Desk::default();
        desk.change("7".into(), "waiting".into());
        desk.document_mut().set(Fragment::from_text("changed "));
        let chip = Fragment::from_chip(Chip::Image(picture.clone()));
        desk.document_mut().insert(chip);
        assert_eq!(desk.send(), []);
        picture.arrived(None);
        assert!(desk.drop_unreadable());
        let ready = desk.ready().remove(0);
        assert_eq!(ready.replaces, Some("7".into()));
        assert_eq!(ready.prompt, "waiting".into());
        assert_eq!(text(&desk), "changed ");
    }

    #[test]
    fn breaking_off_a_change_by_mistake_loses_nothing() {
        let mut desk = typed("draft");
        desk.change("7".into(), "waiting\r\n".into());
        assert_eq!(desk.leave(), Some(("7".into(), false)));

        desk.change("7".into(), "waiting".into());
        desk.document_mut().type_text(" more");
        assert_eq!(desk.leave(), Some(("7".into(), true)));
        assert_eq!(desk.leave(), None);
        assert_eq!(text(&desk), "draft");

        desk.change("7".into(), "waiting".into());
        assert_eq!(text(&desk), "waiting more");
        // But if it was changed somewhere else in the meantime, that's what counts.
        desk.leave();
        desk.change("7".into(), "other".into());
        assert_eq!(text(&desk), "other");
    }

    #[test]
    fn changes_of_several_waiting_prompts_are_kept_even_after_a_restart() {
        let mut desk = typed("draft");
        for (key, original) in [("8", "eight"), ("9", "nine")] {
            desk.change(key.into(), original.into());
            desk.document_mut().type_text("!");
        }
        let mut restored = Desk::default();
        restored.restore(desk.draft());
        assert_eq!(restored.draft(), desk.draft());
        for mut desk in [desk, restored] {
            assert_eq!(text(&desk), "nine!");
            desk.change("8".into(), "eight".into());
            assert_eq!(text(&desk), "eight!");
            assert_eq!(desk.leave(), Some(("8".into(), true)));
            desk.change("9".into(), "nine".into());
            assert_eq!(text(&desk), "nine!");
            assert!(desk.stopped_waiting());
            assert_eq!(text(&desk), "nine!\n\ndraft");
            assert!(!desk.stopped_waiting());
        }
    }

    #[test]
    fn something_pasted_gets_into_its_text_wherever_that_is() {
        let mut desk = typed("draft");
        let in_draft = desk.document_mut().mark();
        desk.change("7".into(), "seven".into());
        let in_seven = desk.document_mut().mark();
        desk.change("8".into(), "eight".into());
        let in_eight = desk.document_mut().mark();
        desk.stopped_waiting();
        for (mark, new) in [(in_draft, " a"), (in_seven, " b"), (in_eight, " c")] {
            assert!(desk.marked(mark).is_some());
            desk.fill(mark, Fragment::from_text(new));
        }
        assert_eq!(text(&desk), "eight c\n\ndraft a");
        desk.change("7".into(), "seven".into());
        assert_eq!(text(&desk), "seven b");
        assert!(desk.documents().all(|document| !document.has_marks()));
    }

    #[test]
    fn a_picture_isnt_lost_with_its_waiting_prompt() {
        let picture = Arc::new(Picture::loading(None));
        let mut desk = Desk::default();
        desk.change("7".into(), "waiting ".into());
        let chip = Fragment::from_chip(Chip::Image(picture.clone()));
        desk.document_mut().insert(chip);
        desk.stopped_waiting();
        picture.arrived(Some(image()));
        assert!(desk.has_picture(&picture));
        let parts = vec![Part::Text("waiting ".into()), Part::Image(image())];
        assert_eq!(desk.send()[0].prompt, Prompt { parts });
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
        let mut content = Fragment::from_prompt(&"sent ".into());
        content.push(Fragment::from_chip(Chip::Image(picture)));
        desk.leaving.push(Leaving {
            id: PromptId::new(),
            content,
            waiting: None,
        });
        desk.change("7".into(), "waiting".into());
        desk.document_mut().move_to(2);

        let mut restored = Desk::default();
        assert_eq!(restored.restore(desk.draft()), [], "its image is missing");
        assert_eq!(restored.changing(), Some("7"));
        assert_eq!(
            (text(&restored), restored.document().head()),
            ("waiting", 2)
        );
        restored.leave();
        assert_eq!(text(&restored), "sent \n\ndraft");
        assert_eq!(restored.document().selected(), 8..10);
    }

    #[test]
    fn a_prompt_can_be_put_in_with_the_cursor_at_its_end() {
        let parts = vec![Part::Text("é ".into()), Part::Image(image())];
        let mut desk = Desk::default();
        desk.restore(Prompt { parts }.into());
        assert_eq!(desk.document().head(), desk.document().text().len());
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
    fn a_draft_doesnt_interrupt_the_change_of_a_waiting_prompt() {
        let mut old = typed("old");
        old.change("7".into(), "seven".into());
        old.document_mut().type_text("!");
        let mut desk = typed("new");
        desk.change("8".into(), "eight".into());
        desk.restore(old.draft());
        assert_eq!((text(&desk), desk.changing()), ("eight", Some("8")));
        desk.leave();
        assert_eq!(text(&desk), "old\n\nnew");
        desk.change("7".into(), "seven".into());
        assert_eq!(text(&desk), "seven!");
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
