//! Where the words are that a search in all conversations has found.

use sepulkit_text::find::Words;

use super::{Change, Content, Document, Key};
use crate::{
    contents::Contents,
    find::{self, Hit},
};

/// A prompt or a part of an answer that has some words. Whoever has found it in a search of all
/// conversations knows nothing else about it, and maybe the chat isn't even there yet.
#[derive(Clone, Debug)]
pub struct Mention {
    /// The ID that AHP has for the turn.
    pub turn: String,
    /// The same for the part, or for the call if the user has said it to one. `None` if it's the prompt.
    pub part: Option<String>,
    pub words: Words,
}

impl Document {
    /// The first word in the row that has the most of them, and how it's written there. If nobody can read any
    /// of them, it's the start of the part. `None` if the turn isn't there.
    pub fn find_mention(&self, mention: &Mention) -> Option<(Hit, String)> {
        let turn = self.turns.iter().find(|turn| turn.id == mention.turn)?;
        let mut piece = turn.piece(mention.part.as_deref());
        let (rows, _) = piece.rows(&mut Contents::default());
        let mut best = None;
        let mut most = 0;
        for row in &rows {
            for (start, text) in find::texts(&row.content) {
                let (places, count) = mention.words.places(text.text());
                if let Some(first) = places.first().filter(|_| count > most) {
                    let word = text.text()[first.clone()].to_owned();
                    let at = start + first.start..start + first.end;
                    (best, most) = (Some((Hit { key: row.key, at }, word)), count);
                }
            }
        }
        Some(best.unwrap_or_else(|| {
            let key = rows.first().map_or(turn.start(), |row| row.key);
            (Hit { key, at: 0..0 }, String::new())
        }))
    }

    /// Opens what hides this word. That's one step, and there can be several, as in [`Self::uncover`].
    pub fn uncover_mention(
        &mut self,
        (hit, word): &(Hit, String),
        opened: &mut Vec<Key>,
    ) -> Option<Vec<Change>> {
        self.uncover(hit.key, opened, |content| is_there(hit, word, content))
    }

    /// The row with this word, and how much of it is above that. If it isn't there, it's the nearest one.
    pub fn place_of_mention(&self, (hit, word): &(Hit, String)) -> Option<(Key, f32)> {
        let row = self.find(hit.key).map(|row| &self.rows[row].content);
        match row.filter(|content| is_there(hit, word, content)) {
            Some(content) => Some((hit.key, find::share_above(content, hit.at.start))),
            None => Some((self.rows[self.nearest(hit.key)?].key, 0.0)),
        }
    }
}

fn is_there(hit: &Hit, word: &str, content: &Content) -> bool {
    find::text_at(content, &hit.at) == Some(word)
}
