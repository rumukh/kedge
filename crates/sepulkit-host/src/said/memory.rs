//! What was said, in memory and in a form in which somebody can look through all of it at once.

use std::{cmp::Reverse, collections::HashMap};

use sepulkit_core::id::SessionId;
use sepulkit_store::{
    StoreError,
    said::{News, Said, SaidHead, Speaker},
};
use sepulkit_text::find::{Texts, Words};

/// Only there while somebody searches.
#[derive(Default)]
pub struct Memory(HashMap<SessionId, Session>);

#[derive(Default)]
struct Session {
    texts: Texts,
    /// The same for each of them: its number in the file, and more about it.
    heads: Vec<(i64, SaidHead)>,
}

/// A session in which somebody has said it.
#[derive(Debug, PartialEq, Eq)]
pub struct Hit {
    pub session: SessionId,
    /// The one that decides about its place comes first, and then the newest ones, by their numbers in the file.
    pub places: Vec<i64>,
    /// How many there are in all.
    pub count: usize,
}

impl Memory {
    /// Reads all of it from the file.
    pub fn load(said: &Said) -> Result<Self, StoreError> {
        let mut memory = Self::default();
        said.read_all(|session, number, head, text| {
            let session = memory.0.entry(session).or_default();
            session.add(number, head, text);
        })?;
        Ok(memory)
    }

    /// The same that somebody has just [added](Said::add) to the file, with the numbers from there.
    pub fn add(&mut self, session: SessionId, news: &News, numbers: &[i64]) {
        if news.is_all {
            self.forget(session);
        }
        let session = self.0.entry(session).or_default();
        for (number, text) in numbers.iter().zip(&news.texts) {
            session.add(*number, text.head(), &text.text);
        }
    }

    pub fn forget(&mut self, session: SessionId) {
        self.0.remove(&session);
    }

    /// Looks for these words, in one session or in all of them. Returns up to `most` sessions with up to
    /// `places` of each, and how many more there are. In a single session, it's always the newest places.
    pub fn find(
        &self,
        words: &Words,
        only: Option<SessionId>,
        most: usize,
        places: usize,
    ) -> (Vec<Hit>, usize) {
        let sessions = self.0.iter();
        let sessions = sessions.filter(|(id, _)| only.is_none_or(|only| only == **id));
        let found = sessions.filter_map(|(id, session)| {
            let found = session.texts.find(words);
            let ranks = found.iter().map(|number| {
                let (_, head) = &session.heads[*number];
                // People remember their own words best. And what only a sub-agent has said is rarely what
                // they look for.
                (head.who == Speaker::User, !head.is_in_branch, head.at)
            });
            Some((ranks.max()?, *id, session, found))
        });
        let mut found: Vec<_> = found.collect();
        found.sort_unstable_by_key(|(rank, id, ..)| Reverse((*rank, *id)));
        let more = found.len().saturating_sub(most);
        found.truncate(most);
        let hits = found.into_iter().map(|(_, session, texts, found)| Hit {
            session,
            count: found.len(),
            places: texts.best(found, places, only.is_none()),
        });
        (hits.collect(), more)
    }
}

impl Session {
    fn add(&mut self, number: i64, head: SaidHead, text: &str) {
        self.texts.add(text);
        self.heads.push((number, head));
    }

    /// The newest ones first, and those of sub-agents last. With `own_first`, the newest one of the user comes
    /// before all of them.
    fn best(&self, mut found: Vec<usize>, most: usize, own_first: bool) -> Vec<i64> {
        let head = |number: &usize| self.heads[*number].1;
        found.sort_unstable_by_key(|number| {
            let SaidHead {
                at, is_in_branch, ..
            } = head(number);
            (is_in_branch, Reverse((at, *number)))
        });
        let own = found.iter().position(|it| head(it).who == Speaker::User);
        if let Some(own) = own.filter(|_| own_first) {
            found[..=own].rotate_right(1);
        }
        found.truncate(most);
        found.iter().map(|it| self.heads[*it].0).collect()
    }
}

#[cfg(test)]
mod tests {
    use sepulkit_core::time::Timestamp;
    use sepulkit_store::said::SaidText;
    use uuid::Uuid;

    use super::*;

    fn session(number: u128) -> SessionId {
        SessionId(Uuid::from_u128(number))
    }

    fn text(at: u64, who: Speaker, is_in_branch: bool, text: &str) -> SaidText {
        SaidText {
            at: Timestamp(at),
            who,
            branch: is_in_branch.then(|| session(99)),
            turn: "turn".into(),
            part: None,
            text: text.into(),
        }
    }

    /// Adds these with the number of their time.
    fn add(memory: &mut Memory, number: u128, is_all: bool, texts: Vec<SaidText>) {
        let numbers: Vec<i64> = texts.iter().map(|text| text.at.0 as i64).collect();
        let news = News {
            is_all,
            texts,
            mark: String::new(),
            state: String::new(),
        };
        memory.add(session(number), &news, &numbers);
    }

    fn find(
        memory: &Memory,
        words: &str,
        most: usize,
        places: usize,
    ) -> Vec<(u128, Vec<i64>, usize)> {
        let (hits, more) = memory.find(&Words::new(words).unwrap(), None, most, places);
        assert!(more == 0 || hits.len() == most);
        let hits = hits.into_iter();
        hits.map(|hit| (hit.session.0.as_u128(), hit.places, hit.count))
            .collect()
    }

    #[test]
    fn the_sessions_with_the_best_places_come_first() {
        use Speaker::{Agent, Other, User};
        let mut memory = Memory::default();
        add(
            &mut memory,
            1,
            false,
            vec![
                text(1, User, false, "a pearl"),
                text(8, Agent, false, "The pearl is here."),
            ],
        );
        add(
            &mut memory,
            2,
            false,
            vec![
                text(2, User, false, "a shell"),
                text(9, Agent, false, "No pearl, no shell."),
            ],
        );
        add(
            &mut memory,
            3,
            false,
            vec![text(7, Other, true, "Look for the pearl.")],
        );
        add(
            &mut memory,
            4,
            false,
            vec![
                text(20, Agent, true, "A pearl!"),
                text(3, Agent, false, "Here's a pearl."),
            ],
        );

        // The user has only said it in the first one, and that was long ago.
        let all = [
            (1, vec![1, 8], 2),
            (2, vec![9], 1),
            (4, vec![3, 20], 2),
            (3, vec![7], 1),
        ];
        assert_eq!(find(&memory, "pearl", 9, 9), all);
        assert_eq!(find(&memory, "pearl", 2, 9), all[..2]);
        assert_eq!(find(&memory, "pearl shell", 9, 9), [(2, vec![9], 1)]);
        let only = memory.find(&Words::new("pearl").unwrap(), Some(session(1)), 9, 9);
        let expected = Hit {
            session: session(1),
            places: vec![8, 1],
            count: 2,
        };
        assert_eq!(only, (vec![expected], 0));

        // Somebody has read one of them once more, and another one is gone.
        add(&mut memory, 2, true, vec![text(2, User, false, "a shell")]);
        add(
            &mut memory,
            1,
            false,
            vec![text(21, User, false, "Sell the pearl.")],
        );
        memory.forget(session(4));
        assert_eq!(
            find(&memory, "pearl", 9, 1),
            [(1, vec![21], 3), (3, vec![7], 1)]
        );
    }

    #[test]
    fn what_the_user_has_said_comes_before_everything_else() {
        let mut memory = Memory::default();
        let mut texts = vec![
            text(1, Speaker::User, false, "pearl"),
            text(2, Speaker::User, false, "pearl"),
        ];
        texts.extend((3..8).map(|at| text(at, Speaker::Agent, false, "pearl")));
        add(&mut memory, 1, false, texts);
        for (most, places) in [
            (0, vec![]),
            (1, vec![2]),
            (3, vec![2, 7, 6]),
            (9, vec![2, 7, 6, 5, 4, 3, 1]),
        ] {
            assert_eq!(find(&memory, "pearl", 1, most), [(1, places, 7)]);
        }
    }
}
