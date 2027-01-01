//! Goes to what a search in all conversations has found here, and marks the words there.

use gpui_kit::Context;
use sepulkit_text::find::Words;

use super::{
    Target, Transcript,
    find::{Marks, Ranges, share_above},
};
use crate::{
    document::{Content, Key, Mention, Row},
    find::{self, Hit},
};

/// What the user has come here for. It's marked until they do something else with the conversation.
pub(super) struct Mentioned {
    words: Words,
    pub hit: Hit,
    /// What's there.
    pub text: String,
    /// [`Transcript::moves`] when the view has gone there.
    pub moves: usize,
    /// Nobody knows yet whether it's really visible.
    pub is_unsure: bool,
    marks: Marks,
}

impl Mentioned {
    /// What has to be marked in a row.
    pub fn marks(&self, row: &Row) -> Ranges {
        let part = |key: &Key| (key.turn(), key.part(), key.is_end_of_turn());
        match part(&row.key) == part(&self.hit.key) {
            true => self.marks.of(row, || {
                let texts = find::texts(&row.content).into_iter();
                let places = texts.flat_map(|(start, text)| {
                    let (places, _) = self.words.places(text.text());
                    let places = places.into_iter();
                    places.map(move |at| start + at.start..start + at.end)
                });
                places.collect()
            }),
            false => Ranges::default(),
        }
    }

    /// Only these rows are still on the screen.
    pub fn keep(&self, is_there: impl Fn(Key) -> bool) {
        self.marks.keep(is_there);
    }
}

impl Transcript {
    /// Goes to what a search in all conversations has found, opens what it's in, and marks the words in that
    /// part. If its turn isn't loaded, this is like [`Self::go_to`].
    pub fn go_to_mention(&mut self, mention: Mention, cx: &mut Context<Self>) {
        self.go_to_target(Target::Mention(mention), cx);
    }

    /// The turn is there. `found` is what [`Document::find_mention`](crate::document::Document) says about it.
    pub(super) fn show_mention(
        &mut self,
        mention: &Mention,
        (hit, text): (Hit, String),
        cx: &mut Context<Self>,
    ) {
        let is_it = |content: &Content| find::text_at(content, &hit.at) == Some(&*text);
        let mut opened = Vec::new();
        while let Some(changes) = self.document.uncover(hit.key, &mut opened, is_it) {
            self.apply(&changes, cx);
        }
        let rows = self.document.rows();
        let row = self.document.find(hit.key).map(|row| &rows[row].content);
        if let Some(content) = row.filter(|content| is_it(content)) {
            let share = share_above(content, hit.at.start);
            self.scroll.show(hit.key, share);
        } else if let Some(nearest) = self.document.nearest(hit.key) {
            self.scroll.show(rows[nearest].key, 0.0);
        }
        self.mentioned = Some(Box::new(Mentioned {
            words: mention.words.clone(),
            hit,
            text,
            moves: self.scroll.moves(),
            is_unsure: true,
            marks: Marks::default(),
        }));
        cx.notify();
    }

    /// Whether that's marked somewhere.
    pub fn has_mention(&self) -> bool {
        self.mentioned.is_some()
    }

    /// The word that the view has gone to: the number of its row, its place, and how it's written there.
    pub(super) fn mentioned_word(&self) -> Option<(usize, (Key, usize), String)> {
        let Mentioned { hit, text, .. } = &**self.mentioned.as_ref()?;
        let row = self.document.find(hit.key).filter(|_| !text.is_empty())?;
        Some((row, (hit.key, hit.at.start), text.clone()))
    }

    /// The user goes on with something else here.
    pub(super) fn forget_mention(&mut self, cx: &mut Context<Self>) {
        if self.mentioned.take().is_some() {
            cx.notify();
        }
    }
}
