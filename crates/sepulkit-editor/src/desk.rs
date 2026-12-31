//! What the user is working on: the draft, a waiting prompt that's being changed, and earlier
//! prompts that were brought back.
//!
//! Nothing here may lose what the user has typed. Whatever takes the place of a text puts that text
//! aside, puts it above, or leaves it to undo.

use sepulkit_core::id::PromptId;

use crate::{
    content::{Draft, Outgoing, Prompt, Selection, Waiting},
    document::{Document, DocumentId, Mark},
    fragment::{Chip, Fragment, Picture},
};

/// Nobody leaves more changes of waiting prompts unfinished. The oldest go to the draft then.
const MOST_LEFT: usize = 20;

#[derive(Debug, Default)]
pub struct Desk {
    /// What the user sees and edits.
    document: Document,
    /// While the user changes a waiting prompt, that's the document, and the draft is in here.
    changing: Option<Changing>,
    /// Changes that the user hasn't sent. They are still there when the user comes back to them.
    left: Vec<Left>,
    /// The keys of all prompts that are waiting, if the app has said so.
    waiting: Option<Vec<String>>,
    /// From old to new.
    earlier: Vec<Prompt>,
    recalled: Option<Recalled>,
    /// Sent, but with images that aren't ready yet, or after a prompt with such images.
    leaving: Vec<Leaving>,
    /// The app has them, but hasn't said yet what became of them.
    given: Vec<Outgoing>,
    returned: Option<Returned>,
}

/// If two are the same, nothing has changed in between.
type State = (DocumentId, u64);

fn state(document: &Document) -> State {
    (document.id(), document.revision())
}

#[derive(Debug)]
struct Changing {
    /// `None` if it isn't waiting any more. What the user makes of it is a new prompt then.
    key: Option<String>,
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
    /// The key of the waiting prompt that it takes the place of.
    replaces: Option<String>,
}

/// The earlier prompt that's shown. As soon as the user does anything with it, it's just a text.
#[derive(Debug)]
struct Recalled {
    index: usize,
    document: State,
    selection: Selection,
}

/// The last prompt that came back, as long as nothing else has changed in the draft.
#[derive(Debug)]
struct Returned {
    id: PromptId,
    end: usize,
    draft: State,
}

/// What has happened to changes of prompts that aren't waiting any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gone {
    /// The user goes on with the text on the screen, and it will be a new prompt.
    NewPrompt,
    /// There were no changes in the one on the screen, so the draft is back.
    Closed,
    /// The user had left them, and now they are in the draft.
    InDraft,
}

/// Whether the user has made anything of a waiting prompt that isn't sent.
fn is_changed(document: &Document, original: &Prompt) -> bool {
    let content = document.content();
    document.has_marks() || content.is_loading() || content.to_prompt() != *original
}

/// Puts a text above the draft that the user doesn't expect there.
fn join(draft: &mut Document, text: Document) {
    draft.change_by_itself(|draft| draft.put_above(text));
}

fn save(key: Option<&String>, original: &Prompt, document: &Document) -> Waiting {
    Waiting {
        key: key.cloned(),
        original: original.clone(),
        prompt: document.content().to_prompt(),
        selection: document.saved_selection(),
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

    /// Sends what's on the screen. After that the editor is empty, or the draft is back. Returns
    /// what's ready, which can also be nothing or something from before.
    pub fn send(&mut self) -> Vec<Outgoing> {
        self.document.finish_composition();
        let content = self.document.content();
        // An empty text only says something if a waiting prompt was there before.
        let is_nothing = content.is_blank() && self.changing().is_none();
        let id = PromptId::new();
        let replaces = match self.changing.take() {
            Some(changing) => {
                self.document = changing.draft;
                changing.key
            }
            None => {
                if !is_nothing {
                    self.document.send(id);
                }
                None
            }
        };
        if !is_nothing {
            self.recalled = None;
            self.leaving.push(Leaving {
                id,
                content,
                replaces,
            });
        }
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
                replaces: leaving.replaces,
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

    /// Whether something is on its way that a [`Draft`] can't have yet: a paste, an image, or what
    /// the user is just composing with an input method.
    pub fn is_busy(&self) -> bool {
        self.is_leaving()
            || self.documents().any(|document| {
                document.has_marks() || document.is_loading() || document.composing().is_some()
            })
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

    /// Brings a prompt back that couldn't be sent.
    pub fn put_back(&mut self, id: PromptId) {
        if let Some(outgoing) = self.take_given(id) {
            self.bring_back(id, Fragment::from_prompt(&outgoing.prompt));
        }
    }

    /// Brings back what the user has sent. If there's something else by now, it comes above that.
    /// Several of them stay in the order in which they were sent.
    fn bring_back(&mut self, id: PromptId, content: Fragment) {
        let last = self.returned.take();
        let draft = self.draft_mut();
        let before = state(draft);
        if draft.change_by_itself(|draft| draft.take_back(id)) {
            draft.drop_unreadable();
            return;
        }
        if content.is_blank() {
            self.returned = last;
            return;
        }
        let last = last.filter(|last| last.id < id && last.draft == before);
        let at = last.map_or(0, |last| last.end);
        let end = draft.change_by_itself(|draft| draft.put_on_top(at, content));
        self.returned = Some(Returned {
            id,
            end,
            draft: state(draft),
        });
    }

    fn take_given(&mut self, id: PromptId) -> Option<Outgoing> {
        let index = self.given.iter().position(|outgoing| outgoing.id == id)?;
        Some(self.given.remove(index))
    }

    /// Shows a waiting prompt for the user to change. The draft stays where it is, with its cursor
    /// and everything that can be undone.
    ///
    /// Returns whether the prompt was changed somewhere else since the user has started to change
    /// it here. The new version counts then, and what the user has made of it goes to the draft.
    pub fn change(&mut self, key: String, prompt: Prompt) -> bool {
        self.leave();
        if let Some(waiting) = &mut self.waiting
            && !waiting.contains(&key)
        {
            waiting.push(key.clone());
        }
        let content = Fragment::from_prompt(&prompt);
        let original = content.to_prompt();
        let left = self.left.iter().position(|left| left.key == key);
        let mut left = left.map(|index| self.left.remove(index));
        let outdated = left.take_if(|left| left.original != original);
        // The change somewhere else may be the same.
        let outdated = outdated.filter(|left| is_changed(&left.document, &original));
        let is_outdated = outdated.is_some();
        if let Some(outdated) = outdated {
            join(&mut self.document, outdated.document);
        }
        let document = left.map_or_else(
            || {
                let end = content.len();
                let selection = Selection {
                    anchor: end,
                    head: end,
                };
                Document::new(&content, selection)
            },
            |left| left.document,
        );
        self.show(Some(key), original, document);
        is_outdated
    }

    fn show(&mut self, key: Option<String>, original: Prompt, document: Document) {
        let draft = std::mem::replace(&mut self.document, document);
        self.changing = Some(Changing {
            key,
            original,
            draft,
        });
        self.recalled = None;
    }

    /// Goes back to the draft. Returns the key of the waiting prompt, unless it isn't waiting any
    /// more, and whether something wasn't sent. That's kept, or goes to the draft.
    pub fn leave(&mut self) -> Option<(Option<String>, bool)> {
        let Changing {
            key,
            original,
            draft,
        } = self.changing.take()?;
        self.document.finish_composition();
        let document = std::mem::replace(&mut self.document, draft);
        let Some(key) = key else {
            let is_something = document.has_marks() || !document.content().is_blank();
            if is_something {
                // That's what the user wants, so it's no news.
                self.document.put_above(document);
            }
            return Some((None, is_something));
        };
        let is_changed = is_changed(&document, &original);
        if is_changed {
            self.left.push(Left {
                key: key.clone(),
                original,
                document,
            });
            if self.left.len() > MOST_LEFT {
                let oldest = self.left.remove(0);
                join(&mut self.document, oldest.document);
            }
        }
        Some((Some(key), is_changed))
    }

    /// The key of the waiting prompt that's being changed.
    pub fn changing(&self) -> Option<&str> {
        self.changing.as_ref()?.key.as_deref()
    }

    /// Whether the user is working on something else than the draft.
    pub fn is_away(&self) -> bool {
        self.changing.is_some()
    }

    /// Whether exactly these prompts are waiting, as far as the app has said.
    pub fn are_waiting(&self, keys: &[String]) -> bool {
        self.waiting.as_deref() == Some(keys)
    }

    /// Takes note of all prompts that are waiting. What the user has made of others isn't lost.
    pub fn set_waiting(&mut self, keys: Vec<String>) -> Option<Gone> {
        self.waiting = Some(keys);
        self.let_go()
    }

    /// Looks for changes of prompts that aren't waiting any more. Call this if there may be new
    /// ones.
    pub fn let_go(&mut self) -> Option<Gone> {
        let waiting = self.waiting.take()?;
        let is_gone = |key: &String| !waiting.contains(key);
        for leaving in &mut self.leaving {
            leaving.replaces.take_if(|key| is_gone(key));
        }
        self.leaving
            .retain(|leaving| leaving.replaces.is_some() || !leaving.content.is_blank());

        let mut result = None;
        let (gone, left) = std::mem::take(&mut self.left)
            .into_iter()
            .partition(|left| is_gone(&left.key));
        self.left = left;
        // The oldest comes to the top.
        let gone: Vec<Left> = gone;
        for Left {
            original, document, ..
        } in gone.into_iter().rev()
        {
            if is_changed(&document, &original) {
                join(self.draft_mut(), document);
                result = Some(Gone::InDraft);
            }
        }
        let changing = self.changing.as_mut();
        if let Some(changing) = changing
            && changing.key.take_if(|key| is_gone(key)).is_some()
        {
            if is_changed(&self.document, &changing.original) {
                result = Some(Gone::NewPrompt);
            } else {
                self.document = std::mem::take(&mut changing.draft);
                self.changing = None;
                // The next words may be meant for the prompt that was there.
                self.document.note_news();
                result = Some(Gone::Closed);
            }
        }
        self.waiting = Some(waiting);
        result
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
            recalled.document == state(&self.document)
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
            document: state(&self.document),
            selection: self.document.selection(),
        })
        .filter(|recalled| recalled.index < self.earlier.len());
        true
    }

    pub fn draft(&self) -> Draft {
        let (draft, waiting) = match &self.changing {
            None => (&self.document, None),
            Some(Changing {
                key,
                original,
                draft,
            }) => (draft, Some(save(key.as_ref(), original, &self.document))),
        };
        let left = self.left.iter();
        let left = left.map(|left| save(Some(&left.key), &left.original, &left.document));
        let unfinished = self.leaving.iter();
        Draft {
            prompt: draft.content().to_prompt(),
            selection: draft.saved_selection(),
            waiting,
            // Something may still have to be pasted into them, but that can't be saved.
            left: left.filter(|left| left.prompt != left.original).collect(),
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
        let is_in_use = |document: &Document| !document.is_empty() || document.has_marks();
        let is_late = self.is_away() || is_in_use(&self.document);
        let content = Fragment::from_prompt(&prompt);
        let document = self.draft_mut();
        if is_in_use(document) {
            document.change_by_itself(|document| document.put_on_top(0, content));
        } else {
            *document = Document::new(&content, selection);
        }
        let mut end = 0;
        for prompt in &unfinished {
            end = document.put_on_top(end, Fragment::from_prompt(prompt));
            // It may be incomplete, so the user has to look at it again.
            document.note_news();
        }
        for waiting in left {
            self.keep(waiting);
        }
        match waiting {
            // The user is already writing something else.
            Some(waiting) if is_late => self.keep(waiting),
            Some(waiting) => {
                let content = Fragment::from_prompt(&waiting.prompt);
                let document = Document::new(&content, waiting.selection);
                self.show(waiting.key, waiting.original, document);
            }
            None => {}
        }
        sent.retain(|sent| self.given.iter().all(|given| given.id != sent.id));
        self.give(&sent);
        sent
    }

    fn keep(&mut self, waiting: Waiting) {
        let Waiting {
            key,
            original,
            prompt,
            selection,
        } = waiting;
        let document = Document::new(&Fragment::from_prompt(&prompt), selection);
        match key {
            None => join(self.draft_mut(), document),
            Some(key) => self.left.push(Left {
                key,
                original,
                document,
            }),
        }
    }

    /// See [`Document::change_chips`]. This is for everything that the app doesn't have yet, and for
    /// what the user can bring back.
    pub fn change_chips(&mut self, change: impl Fn(&Chip) -> Option<Chip>) {
        for document in self.documents_mut() {
            document.change_chips(&change);
        }
        for leaving in &mut self.leaving {
            leaving.content = leaving.content.with_chips(&change);
        }
        for prompt in &mut self.earlier {
            let content = Fragment::from_prompt(prompt);
            *prompt = content.with_chips(&change).to_prompt();
        }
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

    /// Takes out images that turned out to be unreadable. Returns `None` if there weren't any.
    ///
    /// Without them, a prompt isn't what the user has sent, so it goes to the draft. If it was meant
    /// for the place of a waiting prompt, that one stays as it was. Returns the keys of those.
    pub fn drop_unreadable(&mut self) -> Option<Vec<String>> {
        let mut has_some = false;
        for document in self.documents_mut() {
            has_some |= document.change_by_itself(Document::drop_unreadable);
        }
        let mut kept = Vec::new();
        for mut leaving in std::mem::take(&mut self.leaving) {
            if leaving.content.drop_unreadable() {
                has_some = true;
                kept.extend(leaving.replaces);
                self.bring_back(leaving.id, leaving.content);
                let draft = self.draft_mut();
                if !draft.is_empty() {
                    // It isn't what the user has sent, so the user has to look at it again.
                    draft.note_news();
                }
            } else {
                self.leaving.push(leaving);
            }
        }
        has_some.then_some(kept)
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
        testing::{Random, image, rounds},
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
        assert_eq!(desk.drop_unreadable(), Some(vec![]));
        assert_eq!(text(&desk), "see \n\na");
        let next = desk.ready().remove(0);
        assert_eq!(next.prompt, "next".into());
        assert_eq!(desk.ready(), []);
        assert_eq!(desk.drop_unreadable(), None);
        desk.put_back(next.id);
        assert_eq!(text(&desk), "see \n\nnext\n\na");
    }

    #[test]
    fn a_prompt_that_couldnt_be_sent_comes_back_above_the_new_text() {
        let mut desk = typed("first");
        let id = desk.send()[0].id;
        desk.document_mut().type_text("second");
        desk.put_back(id);
        desk.put_back(id);
        assert_eq!(text(&desk), "first\n\nsecond");
    }

    #[test]
    fn if_sending_fails_at_once_everything_is_as_it_was() {
        let mut desk = typed("\n one  ");
        let id = desk.send()[0].id;
        desk.change("7".into(), "seven".into());
        desk.put_back(id);
        desk.leave();
        assert_eq!(text(&desk), "\n one  ");
        assert!(desk.document_mut().undo());
        assert_eq!(text(&desk), "");

        // Something that's still being pasted isn't part of it.
        let mut desk = typed("one");
        let id = desk.send()[0].id;
        let mark = desk.document_mut().mark();
        desk.put_back(id);
        desk.fill(mark, Fragment::from_text("two"));
        assert_eq!(text(&desk), "one\n\ntwo");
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
        // What comes next is apart from them.
        assert_eq!(text(&desk), "one\n\ntwo\n\n");
        desk.document_mut().type_text("more");
        for id in &ids[2..] {
            desk.put_back(*id);
        }
        assert_eq!(text(&desk), "three\n\nfour\n\none\n\ntwo\n\nmore");
        while desk.document_mut().undo() {}
        assert_eq!(text(&desk), "three\n\nfour\n\none\n\ntwo\n\n");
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
        assert_eq!(text(&desk), "failed\n\n");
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
        assert_eq!(desk.drop_unreadable(), Some(vec!["7".into()]));
        assert_eq!(desk.ready(), []);
        assert_eq!(text(&desk), "changed ");
    }

    #[test]
    fn breaking_off_a_change_by_mistake_loses_nothing() {
        let mut desk = typed("draft");
        desk.change("7".into(), "waiting\r\n".into());
        assert_eq!(desk.leave(), Some((Some("7".into()), false)));

        desk.change("7".into(), "waiting".into());
        desk.document_mut().type_text(" more");
        assert_eq!(desk.leave(), Some((Some("7".into()), true)));
        assert_eq!(desk.leave(), None);
        assert_eq!(text(&desk), "draft");

        desk.change("7".into(), "waiting".into());
        assert_eq!(text(&desk), "waiting more");
        desk.leave();
        for _ in 0..MOST_LEFT {
            desk.change(PromptId::new().to_string(), "a".into());
            desk.document_mut().type_text("b");
        }
        desk.leave();
        assert_eq!(text(&desk), "waiting more\n\ndraft");
    }

    #[test]
    fn a_waiting_prompt_that_was_changed_somewhere_else_counts() {
        let mut desk = typed("draft");
        assert!(!desk.change("7".into(), "waiting".into()));
        desk.document_mut().type_text(" more");
        desk.leave();
        let mut restored = Desk::default();
        restored.restore(desk.draft());
        for mut desk in [desk, restored] {
            assert!(desk.change("7".into(), "other".into()));
            assert_eq!(text(&desk), "other");
            assert_eq!(desk.leave(), Some((Some("7".into()), false)));
            assert_eq!(text(&desk), "waiting more\n\ndraft");

            // This time, somebody else had the same idea.
            desk.change("7".into(), "other".into());
            desk.document_mut().type_text("!");
            desk.leave();
            assert!(!desk.change("7".into(), "other!".into()));
            desk.leave();
            assert_eq!(text(&desk), "waiting more\n\ndraft");
        }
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
            assert_eq!(desk.leave(), Some((Some("8".into()), true)));
            desk.change("9".into(), "nine".into());
            assert_eq!(text(&desk), "nine!");
        }
    }

    fn waiting(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| (*key).to_owned()).collect()
    }

    #[test]
    fn a_prompt_that_isnt_waiting_any_more_becomes_a_new_one() {
        let mut desk = typed("draft");
        desk.change("7".into(), "seven".into());
        desk.document_mut().type_text("!");
        desk.document_mut().move_to(2);
        assert_eq!(desk.set_waiting(waiting(&["7", "8"])), None);
        assert_eq!(desk.set_waiting(waiting(&["8"])), Some(Gone::NewPrompt));
        assert_eq!(desk.set_waiting(waiting(&["8"])), None);
        desk.document_mut().type_text("X");
        assert_eq!((text(&desk), desk.changing()), ("seXven!", None));

        let restore = |draft: Draft| {
            let mut desk = Desk::default();
            desk.restore(draft);
            desk
        };
        for mut desk in [restore(desk.draft()), restore(desk.draft())] {
            assert!(desk.is_away());
            assert_eq!(sent(&mut desk), [(None, "seXven!".into())]);
            assert!(!desk.is_away());
            assert_eq!(text(&desk), "draft");
        }
        let mut emptied = restore(desk.draft());
        emptied.document_mut().set(Fragment::default());
        assert_eq!(emptied.send(), []);
        assert_eq!(text(&emptied), "draft");

        assert_eq!(desk.leave(), Some((None, true)));
        assert_eq!(text(&desk), "seXven!\n\ndraft");
        // The app may show it before it says that it's waiting.
        desk.change("9".into(), "nine".into());
        assert_eq!(desk.let_go(), None);
        // Without any changes, there's nothing to go on with.
        assert_eq!(desk.set_waiting(waiting(&["8"])), Some(Gone::Closed));
        assert_eq!(text(&desk), "seXven!\n\ndraft");
    }

    #[test]
    fn changes_that_were_left_go_to_the_draft_when_the_prompt_is_gone() {
        let mut desk = typed("draft");
        for (key, original) in [("6", "six"), ("7", "seven"), ("8", "eight")] {
            desk.change(key.into(), original.into());
            desk.document_mut().type_text("!");
        }
        // The app may know what's waiting before it has the draft, or after that.
        let mut early = Desk::default();
        assert_eq!(early.set_waiting(waiting(&["8"])), None);
        early.restore(desk.draft());
        assert_eq!(early.let_go(), Some(Gone::InDraft));
        let mut late = Desk::default();
        late.restore(desk.draft());
        assert_eq!(late.set_waiting(waiting(&["8"])), Some(Gone::InDraft));
        assert_eq!(desk.set_waiting(waiting(&["8"])), Some(Gone::InDraft));
        for mut desk in [desk, early, late] {
            assert_eq!((text(&desk), desk.changing()), ("eight!", Some("8")));
            assert!(desk.draft().left.is_empty());
            desk.leave();
            assert_eq!(text(&desk), "six!\n\nseven!\n\ndraft");
        }
    }

    /// Everything that the user would still have after a restart.
    fn everything(desk: &Desk) -> String {
        let Draft {
            prompt,
            waiting,
            left,
            sent,
            unfinished,
            ..
        } = desk.draft();
        let waiting = waiting.into_iter().chain(left);
        let prompts = waiting.map(|waiting| waiting.prompt).chain(unfinished);
        let sent = sent.into_iter().map(|sent| sent.prompt);
        let all = prompts.chain(sent).chain([prompt]);
        all.map(|prompt| prompt.plain_text()).collect()
    }

    /// Whatever the user, the app and the agent do in whatever order: each word that was typed is in
    /// exactly one place, until the host has it.
    #[test]
    fn no_word_gets_lost_or_doubled() {
        let mut random = Random::new(7);
        for _ in 0..rounds(300) {
            let mut desk = Desk::default();
            let (mut words, mut count) = (Vec::new(), 0);
            let (mut marks, mut pictures) = (Vec::new(), Vec::new());
            for _ in 0..40 {
                let mut word = || {
                    count += 1;
                    words.push(format!("({count})"));
                    words[words.len() - 1].clone()
                };
                let key = random.one_of(&["1", "2", "3"]).to_owned();
                match random.below(17) {
                    0..=3 => desk.document_mut().type_text(&word()),
                    4 => {
                        let end = desk.document().text().len();
                        desk.document_mut().move_to(random.one_of(&[0, end]));
                    }
                    5 | 6 => {
                        let original = random.one_of(&["one", "one", "", "changed"]);
                        desk.change(key, original.into());
                    }
                    7 => _ = desk.leave(),
                    8 => {
                        let keys = ["1", "2", "3"].iter().map(|key| (*key).to_owned());
                        desk.set_waiting(keys.filter(|_| random.below(2) == 0).collect());
                    }
                    9 => marks.push(desk.document_mut().mark()),
                    10 if !marks.is_empty() => {
                        let mark = marks.swap_remove(random.below(marks.len()));
                        if desk.marked(mark).is_some() {
                            desk.fill(mark, Fragment::from_text(&word()));
                        }
                    }
                    11 => {
                        let picture = Arc::new(Picture::loading(None));
                        let chip = Fragment::from_chip(Chip::Image(picture.clone()));
                        desk.document_mut().insert(chip);
                        pictures.push(picture);
                    }
                    12 => {
                        if let Some(picture) = pictures.pop() {
                            picture.arrived((random.below(2) == 0).then(image));
                            desk.drop_unreadable();
                        }
                    }
                    13 => {
                        let mut restored = Desk::default();
                        restored.restore(desk.draft());
                        (desk, marks, pictures) = (restored, Vec::new(), Vec::new());
                        desk.let_go();
                    }
                    14 | 15 => {
                        let document = desk.document_mut();
                        let _ = random.below(2) == 0 && document.undo() || document.redo();
                        // That's what the user wants.
                        let all = everything(&desk);
                        words.retain(|word| all.matches(word.as_str()).count() == 1);
                    }
                    16 => {
                        let is_known = random.below(2) == 0;
                        desk.change_chips(|chip| is_known.then(|| chip.clone()));
                    }
                    _ => {}
                }
                if random.below(4) == 0 && !desk.document().has_marks() {
                    desk.send();
                }
                desk.ready();
                for Outgoing { id, prompt, .. } in desk.given.clone() {
                    match random.below(4) {
                        0 => desk.put_back(id),
                        1 => {
                            desk.arrived(id);
                            let text = prompt.plain_text();
                            words.retain(|word| !text.contains(word));
                        }
                        _ => {}
                    }
                }
                let all = everything(&desk);
                for word in &words {
                    let count = all.matches(word.as_str()).count();
                    assert_eq!(count, 1, "{word:?} in {all:?}");
                }
            }
        }
    }

    #[test]
    fn a_prompt_that_waits_for_its_image_moves_to_another_device_as_well() {
        let mut desk = Desk::default();
        let picture = Arc::new(Picture::loading(None));
        for chip in [Chip::file("old"), Chip::Image(picture.clone())] {
            desk.document_mut().insert(Fragment::from_chip(chip));
        }
        assert_eq!(desk.send(), []);
        desk.change_chips(|chip| match chip {
            Chip::File(_) => Some(Chip::file("new")),
            _ => Some(chip.clone()),
        });
        picture.arrived(Some(image()));
        let prompt = desk.ready().remove(0).prompt;
        let [Part::File(file), Part::Image(_)] = &prompt.parts[..] else {
            panic!("{prompt:?}");
        };
        assert_eq!(file.path, "new");
    }

    #[test]
    fn what_the_agent_already_has_isnt_kept() {
        let mut desk = typed("draft");
        desk.change("7".into(), "seven".into());
        let mark = desk.document_mut().mark();
        assert_eq!(desk.leave(), Some((Some("7".into()), true)));
        assert!(desk.draft().left.is_empty(), "there's nothing to save yet");
        desk.fill(mark, Fragment::default());
        assert_eq!(desk.set_waiting(waiting(&[])), None);
        assert_eq!(text(&desk), "draft");
    }

    #[test]
    fn a_change_that_leaves_too_late_is_a_new_prompt() {
        let mut desk = Desk::default();
        let picture = Arc::new(Picture::loading(None));
        desk.change("7".into(), "seven ".into());
        let chip = Fragment::from_chip(Chip::Image(picture.clone()));
        desk.document_mut().insert(chip);
        assert_eq!(desk.send(), []);
        desk.change("8".into(), "eight".into());
        desk.document_mut().set(Fragment::default());
        assert_eq!(desk.send(), []);
        desk.set_waiting(waiting(&[]));
        picture.arrived(Some(image()));
        let ready = desk.ready();
        assert_eq!(ready.len(), 1, "nobody has to forget the other one");
        assert_eq!(ready[0].replaces, None);
    }

    #[test]
    fn something_pasted_gets_into_its_text_wherever_that_is() {
        let mut desk = typed("draft");
        let in_draft = desk.document_mut().mark();
        desk.change("7".into(), "seven".into());
        let in_seven = desk.document_mut().mark();
        desk.change("8".into(), "eight".into());
        let in_eight = desk.document_mut().mark();
        desk.change("9".into(), "nine".into());
        desk.set_waiting(waiting(&["7", "9"]));
        for (mark, new) in [(in_draft, " a"), (in_seven, " b"), (in_eight, " c")] {
            assert!(desk.marked(mark).is_some());
            desk.fill(mark, Fragment::from_text(new));
        }
        desk.leave();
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
        assert_eq!(desk.set_waiting(waiting(&[])), Some(Gone::NewPrompt));
        desk.leave();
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

        // Two texts can look alike, also in how often they have changed.
        let mut desk = typed("mi");
        desk.document_mut().type_text("ne");
        desk.set_earlier(vec!["six!".into(), "nine".into()]);
        desk.change("7".into(), Prompt::default());
        assert!(desk.recall(true));
        assert_eq!(desk.document().revision(), desk.draft_mut().revision());
        desk.leave();
        assert!(!desk.recall(true));
        assert_eq!(text(&desk), "mine");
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
            replaces: None,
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

        // The next letters are for what the user sees.
        let mut old = typed("old");
        old.change("7".into(), "seven".into());
        old.document_mut().type_text("!");
        let mut desk = typed("new");
        desk.restore(old.draft());
        assert_eq!((text(&desk), desk.changing()), ("old\n\nnew", None));
        desk.change("7".into(), "seven".into());
        assert_eq!(text(&desk), "seven!");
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
