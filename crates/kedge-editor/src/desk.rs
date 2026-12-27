//! What the user is working on: the draft, a waiting prompt that's being changed, and earlier
//! prompts that were brought back.
//!
//! Nothing here may lose what the user has typed. Whatever takes the place of a text puts that text
//! aside, puts it above, or leaves it to undo.

use kedge_core::id::PromptId;

use crate::{
    content::{Draft, Outgoing, Prompt, Selection, Waiting},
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
    /// Sent, but with images that aren't ready yet, or after a prompt with such images.
    leaving: Vec<Leaving>,
    /// The app has them, but hasn't said yet what became of them.
    given: Vec<Outgoing>,
}

#[derive(Debug)]
struct Leaving {
    id: PromptId,
    content: Fragment,
    /// The key of the waiting prompt that it takes the place of, and what that says.
    waiting: Option<(String, Prompt)>,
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

    /// Call this when an image was read. Everything leaves in the order in which it was sent.
    pub fn ready(&mut self) -> Vec<Outgoing> {
        let mut waiting = self.leaving.iter();
        let first = waiting.position(|leaving| leaving.content.is_loading());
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

    /// Puts a prompt that couldn't be sent back above the draft.
    pub fn put_back(&mut self, id: PromptId) -> bool {
        let Some(outgoing) = self.take_given(id) else {
            return false;
        };
        self.put_above(&outgoing.prompt);
        true
    }

    fn take_given(&mut self, id: PromptId) -> Option<Outgoing> {
        let index = self.given.iter().position(|outgoing| outgoing.id == id)?;
        Some(self.given.remove(index))
    }

    /// Puts a text above the draft that would have no place otherwise.
    pub fn put_above(&mut self, prompt: &Prompt) {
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
                    selection: self.document.saved_selection(),
                };
                (&changing.draft, Some(waiting))
            }
        };
        let unfinished = self.leaving.iter();
        Draft {
            prompt: draft.content().to_prompt(),
            selection: draft.saved_selection(),
            waiting,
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
            mut sent,
            unfinished,
        } = draft;
        let content = Fragment::from_prompt(&prompt);
        let document = self.draft_mut();
        if document.is_empty() {
            *document = Document::new(&content, selection);
        } else {
            document.insert_above(content);
        }
        // They may be incomplete, so the user has to look at them again.
        for prompt in unfinished.iter().rev() {
            self.put_above(prompt);
        }
        match waiting {
            // The user is already changing another one.
            Some(waiting) if self.changing.is_some() => self.put_above(&waiting.prompt),
            Some(waiting) => {
                let Selection { anchor, head } = waiting.selection;
                self.change(waiting.key, waiting.prompt);
                self.document.select(anchor, head);
            }
            None => {}
        }
        sent.retain(|sent| self.given.iter().all(|given| given.id != sent.id));
        self.give(&sent);
        sent
    }

    /// Takes out images that turned out to be unreadable. Returns whether there were any.
    ///
    /// Without them, a prompt isn't what the user has sent. So it comes back, and a waiting prompt
    /// stays as it was.
    pub fn drop_unreadable(&mut self) -> bool {
        let mut has_some = self.document.drop_unreadable();
        if let Some(changing) = &mut self.changing {
            has_some |= changing.draft.drop_unreadable();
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
        for content in returned.into_iter().rev() {
            self.draft_mut().insert_above(content);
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
        let mut desk = typed("my ");
        desk.document_mut().type_text("draft");
        desk.document_mut().move_to(1);
        desk.change("7".into(), "waiting".into());
        assert_eq!((text(&desk), desk.changing()), ("waiting", Some("7")));
        desk.document_mut().type_text("!");
        desk.put_above(&"failed".into());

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
    fn a_draft_doesnt_interrupt_the_change_of_a_waiting_prompt() {
        let mut old = typed("old");
        old.change("7".into(), "seven".into());
        let mut desk = typed("new");
        desk.change("8".into(), "eight".into());
        desk.restore(old.draft());
        assert_eq!((text(&desk), desk.changing()), ("eight", Some("8")));
        desk.stop_changing();
        assert_eq!(text(&desk), "seven\n\nold\n\nnew");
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
