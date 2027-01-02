//! What was said in all conversations, for the list of sessions. Those that have it in their title come first,
//! and below them come those in which somebody has said it: first the user, and then the agents.
//!
//! Only the host knows that, and it [answers](sepulkit_link::extension::FIND_TEXT) in a moment. While the user
//! types, there's never more than one question at a time. The rows of the last answer stay until the next one
//! is there, so nobody waits for anything, and nothing flickers.

use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use ahp_types::common::Uri;
use jiff::Timestamp;
use sepulkit_link::extension::{FindText, FoundSession, FoundText, HOST, SaidBy};
use sepulkit_text::find::{Plain, Words};

use crate::{
    key::{HostId, SessionKey},
    sessions::{Entry, Row, Wish},
};

/// A single letter is in nearly every conversation. In bytes, because in Chinese, one character can be a word.
const SHORTEST: usize = 2;

/// Nobody goes through more conversations than this. They need another word.
const MOST: u32 = 200;

/// So many of each part are there at first. Otherwise, nobody would see what comes below it.
const FEW: usize = 5;

/// Most answers are there before anybody could read that they're on their way.
pub const PATIENCE: Duration = Duration::from_millis(400);

/// If a host is still reading, it's asked again after this time.
const PAUSE: Duration = Duration::from_millis(500);

/// A part of the list while the user searches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// Those that have it in their title.
    Titles,
    /// The user has said it.
    Prompts,
    /// Everything else: answers, and prompts from others.
    Answers,
}

impl Part {
    /// For [`Wish::full`]. No group of sessions has such a key.
    fn key(self) -> &'static str {
        match self {
            Self::Titles => "titles",
            Self::Prompts => "prompts",
            Self::Answers => "answers",
        }
    }
}

/// A prompt or a part of an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub chat: Uri,
    pub turn: String,
    /// `None` if it's the prompt.
    pub part: Option<String>,
    pub at: Timestamp,
    pub by: SaidBy,
    /// It's in the chat of a sub-agent.
    pub is_from_sub_agent: bool,
    /// The words and what's around them. It's more than a row has room for.
    pub text: String,
}

impl Place {
    fn is_in(&self, part: Part) -> bool {
        match self.by {
            SaidBy::User => part == Part::Prompts,
            SaidBy::Other | SaidBy::Agent => part == Part::Answers,
        }
    }

    /// Mostly, the first prompt is the title, too. Nobody needs to read that twice.
    fn is_title_of(&self, entry: &Entry) -> bool {
        let title = Plain::of(entry.title.trim_end_matches('…'));
        self.part.is_none() && Plain::of(&self.text).text().starts_with(title.text())
    }
}

#[derive(Default)]
pub struct Mentions {
    /// What the user looks for.
    wanted: Option<String>,
    /// Since when nobody knows where that is.
    since: Option<Instant>,
    answer: Option<Answer>,
}

struct Answer {
    /// What it's about.
    text: String,
    words: Words,
    talks: Vec<(SessionKey, Arc<Place>)>,
    /// How many others there are.
    more: usize,
    is_complete: bool,
    /// How many conversations the host still has to read.
    left: usize,
}

impl Answer {
    /// Adds what has come since the last one. Nobody should click on another row than they mean, so those that
    /// are there already stay where they are.
    fn go_on_from(&mut self, last: Self) {
        let known: HashSet<_> = last.talks.iter().map(|(key, _)| key.clone()).collect();
        let new = std::mem::replace(&mut self.talks, last.talks);
        let is_new = |(key, _): &(SessionKey, _)| !known.contains(key);
        self.talks.extend(new.into_iter().filter(is_new));
    }
}

impl Mentions {
    /// The user has typed this.
    pub fn look_for(&mut self, text: &str, wish: &mut Wish) {
        let text = text.trim();
        let is_enough = text.len() >= SHORTEST && Words::new(text).is_some();
        let wanted = is_enough.then(|| text.to_owned());
        if self.wanted == wanted {
            return;
        }
        if wanted.is_none() {
            self.answer = None;
        }
        self.wanted = wanted;
        self.since = self.question().map(|_| Instant::now());
        for part in [Part::Titles, Part::Prompts, Part::Answers] {
            wish.full.remove(part.key());
        }
    }

    /// What the host has to answer next. `None` if the last answer says everything.
    pub fn question(&self) -> Option<&str> {
        let wanted = self.wanted.as_ref()?;
        let answer = self.answer.as_ref();
        let is_known = answer.is_some_and(|it| it.text == *wanted && it.is_complete);
        (!is_known).then_some(wanted)
    }

    /// Whether the rows are still about the text before this one.
    pub fn is_outdated(&self) -> bool {
        let answer = self.answer.as_ref().map(|answer| &answer.text);
        self.wanted.is_some() && self.wanted.as_ref() != answer
    }

    /// How long to wait before that. Only a question that the host has just answered has to.
    pub fn pause(&self) -> Duration {
        match self.is_outdated() {
            true => Duration::ZERO,
            false => PAUSE,
        }
    }

    /// What the conversations were searched for.
    pub fn words(&self) -> Option<&Words> {
        self.answer.as_ref().map(|answer| &answer.words)
    }

    /// Whether the user has been waiting for a while.
    pub fn is_slow(&self) -> bool {
        self.since.is_some_and(|since| since.elapsed() >= PATIENCE)
    }

    /// Takes the answer for a text. `None` if the host can't say it, and then there's nothing to wait for.
    pub fn take(&mut self, text: String, found: Option<FoundText>) {
        // Without the first one, the user has given up.
        let (Some(_), Some(words)) = (&self.wanted, Words::new(&text)) else {
            return;
        };
        let found = found.unwrap_or_else(|| FoundText {
            is_complete: true,
            ..FoundText::default()
        });
        let mut answer = Answer {
            text,
            words,
            talks: found.sessions.into_iter().filter_map(read).collect(),
            more: found.more as usize,
            is_complete: found.is_complete,
            left: found.left as usize,
        };
        if let Some(last) = self.answer.take_if(|last| last.text == answer.text) {
            answer.go_on_from(last);
        }
        self.answer = Some(answer);
        if self.question().is_none() {
            self.since = None;
        }
    }

    /// Puts the conversations below the sessions that have it in their title. `find` knows what the list says
    /// about a session.
    pub fn add_to<'a>(
        &self,
        rows: &mut Vec<Row>,
        wish: &Wish,
        find: impl Fn(&SessionKey) -> Option<&'a Entry>,
    ) {
        if self.wanted.is_none() {
            return;
        }
        let answer = self.answer.as_ref();
        let talks = answer.iter().flat_map(|answer| &answer.talks);
        let titles: HashSet<_> = rows.iter().filter_map(Row::target).cloned().collect();
        let is_worth_it = |(key, place): &&(SessionKey, Arc<Place>)| {
            // It may just have been deleted.
            let entry = find(key).filter(|entry| wish.fits(entry));
            entry.is_some_and(|entry| !titles.contains(key) || !place.is_title_of(entry))
        };
        let talks: Vec<_> = talks.filter(is_worth_it).collect();
        let is_known = self.question().is_none();
        if !is_known || !talks.is_empty() {
            let (shown, count) = few(rows.len(), Part::Titles, wish);
            rows.truncate(shown);
            rows.extend(more(Part::Titles, count));
        }
        for (part, head) in [
            (Part::Prompts, "In your prompts"),
            (Part::Answers, "In answers"),
        ] {
            let all: Vec<_> = talks
                .iter()
                .filter(|(_, place)| place.is_in(part))
                .collect();
            if all.is_empty() {
                continue;
            }
            rows.push(Row::Said(head));
            let (shown, count) = few(all.len(), part, wish);
            for (key, place) in &all[..shown] {
                rows.push(Row::Talk(key.clone(), place.clone()));
                rows.push(Row::Place(key.clone(), place.clone()));
            }
            rows.extend(more(part, count));
        }
        // If the user only wants to see some sessions, nobody knows how many of the others are like that.
        let rest = answer
            .filter(|_| wish.only.is_none())
            .map_or(0, |it| it.more);
        let left = answer.filter(|it| !it.is_complete).map_or(0, |it| it.left);
        if rest > 0 || left > 0 {
            rows.push(Row::Missing { rest, left });
        }
    }
}

/// How many of a part are shown, and how many aren't.
fn few(count: usize, part: Part, wish: &Wish) -> (usize, usize) {
    // One more line says that there are more, so it should hide at least two.
    match count > FEW + 1 && !wish.full.contains(part.key()) {
        true => (FEW, count - FEW),
        false => (count, 0),
    }
}

fn more(part: Part, count: usize) -> Option<Row> {
    let key = part.key().to_owned();
    (count > 0).then_some(Row::More { key, count })
}

/// What to ask the host.
pub fn params(text: &str) -> FindText {
    FindText {
        channel: HOST.into(),
        text: text.to_owned(),
        most: MOST,
        // It's the best one. Whoever wants to see the others finds them in the conversation.
        places: 1,
    }
}

/// `None` if nobody has said anything.
fn read(found: FoundSession) -> Option<(SessionKey, Arc<Place>)> {
    let key = SessionKey::new(&HostId::here(), &found.session);
    let place = found.places.into_iter().next()?;
    let place = Place {
        is_from_sub_agent: place.chat != key.chat(),
        chat: place.chat,
        turn: place.turn,
        part: place.part,
        at: place.at.parse().unwrap_or(Timestamp::UNIX_EPOCH),
        by: place.by,
        text: place.text,
    };
    Some((key, Arc::new(place)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::sessions::{Member, Only, Sessions, State};

    fn sessions() -> Sessions {
        let mut sessions = Sessions::new(HostId::here());
        let summary = |number: usize| {
            let at = format!("2026-06-10T12:00:{:02}Z", 59 - number);
            serde_json::from_value(json!({
                "resource": format!("ahp-session:/{number}"),
                "title": format!("Title {number}"),
                "status": if number == 3 { 8 } else { 33 },
                "provider": "sepulkit",
                "createdAt": at,
                "modifiedAt": at,
            }))
        };
        sessions.replace((0..20).map(|number| summary(number).unwrap()).collect());
        sessions
    }

    /// The user has said it in the first ones, and agents have in the others.
    fn found(own: &[usize], others: &[usize], more: u32, left: u32) -> FoundText {
        let session = |number: &usize, by: &str| {
            json!({
                "session": format!("ahp-session:/{number}"),
                "places": [{
                    "chat": format!("ahp-chat:/{number}"),
                    "turn": "t",
                    "at": "2026-06-09T12:00:00Z",
                    "by": by,
                    "text": "a pearl",
                    "hits": [[2, 7]],
                }],
                "count": 1,
            })
        };
        let own = own.iter().map(|number| session(number, "user"));
        let others = others.iter().map(|number| session(number, "agent"));
        serde_json::from_value(json!({
            "sessions": own.chain(others).collect::<Vec<_>>(),
            "more": more,
            "isComplete": left == 0,
            "left": left,
        }))
        .unwrap()
    }

    /// `you:` and `agents:` are above these parts, and `+2` stands for two more rows.
    fn rows(mentions: &Mentions, titles: usize, wish: &Wish) -> String {
        let sessions = sessions();
        let key = |number| SessionKey::new(&HostId::here(), &format!("ahp-session:/{number}"));
        let titles = (0..titles).map(key).map(Member::new);
        let mut rows = titles.map(Row::Session).collect();
        mentions.add_to(&mut rows, wish, |key| sessions.get(&key.session));
        let rows = rows.into_iter().filter_map(|row| match row {
            Row::Session(Member { key, .. }) | Row::Place(key, _) => Some(key.id().to_owned()),
            Row::More { count, .. } => Some(format!("+{count}")),
            Row::Said("In your prompts") => Some("you:".into()),
            Row::Said(_) => Some("agents:".into()),
            Row::Talk(..) => None,
            Row::Missing { rest, left } => Some(format!("({rest}, {left} left)")),
            row => panic!("{row:?}"),
        });
        rows.collect::<Vec<_>>().join(" ")
    }

    fn mentions(text: &str) -> Mentions {
        let mut mentions = Mentions::default();
        mentions.look_for(text, &mut Wish::default());
        mentions
    }

    fn take(mentions: &mut Mentions, found: FoundText) {
        let text = mentions.question().unwrap().to_owned();
        mentions.take(text, Some(found));
    }

    #[test]
    fn each_part_leaves_room_for_the_next_one() {
        let mut wish = Wish::default();
        let mut mentions = mentions("pearl");
        assert_eq!(rows(&mentions, 2, &wish), "0 1");
        // The last one isn't in the list any more.
        take(&mut mentions, found(&[1, 5], &[7, 99], 0, 0));
        assert_eq!(rows(&mentions, 2, &wish), "0 1 you: 1 5 agents: 7");
        assert_eq!(mentions.question(), None);
        let expected = "0 1 2 3 4 5 you: 1 5 agents: 7";
        assert_eq!(rows(&mentions, 6, &wish), expected);
        let expected = "0 1 2 3 4 +4 you: 1 5 agents: 7";
        assert_eq!(rows(&mentions, 9, &wish), expected);
        // The title of the first one is its first prompt.
        mentions.look_for("the pearl", &mut wish);
        let mut answer = found(&[1, 2], &[], 0, 0);
        answer.sessions[0].places[0].text = "TITLE 1, as it was written".into();
        take(&mut mentions, answer);
        assert_eq!(rows(&mentions, 2, &wish), "0 1 you: 2");
        assert_eq!(rows(&mentions, 1, &wish), "0 you: 1 2");

        mentions.look_for("black pearl", &mut wish);
        let all: Vec<_> = (0..7).collect();
        take(&mut mentions, found(&all, &[8, 9], 30, 0));
        let expected = "you: 0 1 2 3 4 +2 agents: 8 9 (30, 0 left)";
        assert_eq!(rows(&mentions, 0, &wish), expected);
        wish.full.insert(Part::Prompts.key().into());
        let expected = "you: 0 1 2 3 4 5 6 agents: 8 9 (30, 0 left)";
        assert_eq!(rows(&mentions, 0, &wish), expected);
        // Whoever only wants to see some sessions gets no others here either.
        let only = Wish {
            only: Some(Only::In(State::Works)),
            ..Wish::default()
        };
        assert_eq!(rows(&mentions, 0, &only), "you: 3");

        // With other words, it starts again.
        mentions.look_for("the black pearl", &mut wish);
        assert!(wish.full.is_empty());
        // Nobody has said it, so there's nothing to leave room for.
        take(&mut mentions, found(&[], &[], 0, 0));
        assert_eq!(rows(&mentions, 9, &wish), "0 1 2 3 4 5 6 7 8");
        // A letter alone says nothing.
        mentions.look_for("p", &mut wish);
        assert_eq!(mentions.question(), None);
        assert_eq!(rows(&mentions, 9, &wish), "0 1 2 3 4 5 6 7 8");
    }

    #[test]
    fn the_last_rows_stay_until_there_are_others() {
        let wish = &mut Wish::default();
        let mut mentions = mentions("pea");
        mentions.look_for("pear", wish);
        mentions.take("pea".into(), Some(found(&[1], &[2], 0, 0)));
        assert_eq!(rows(&mentions, 0, wish), "you: 1 agents: 2");
        assert_eq!(mentions.question(), Some("pear"));
        assert!(mentions.is_outdated());
        take(&mut mentions, found(&[], &[2], 0, 0));
        assert_eq!(rows(&mentions, 0, wish), "agents: 2");
        assert!(!mentions.is_outdated());
        // A space changes nothing.
        mentions.look_for("pear ", wish);
        assert_eq!(mentions.question(), None);
        mentions.look_for("pearls", wish);
        // The host can't say it.
        mentions.take("pearls".into(), None);
        assert_eq!(
            (mentions.question(), &*rows(&mentions, 1, wish)),
            (None, "0")
        );
        // The user has emptied the field in the meantime.
        mentions.look_for("", wish);
        mentions.take("pearls".into(), Some(found(&[2], &[], 0, 0)));
        assert_eq!(rows(&mentions, 1, wish), "0");
    }

    #[test]
    fn no_row_moves_while_the_host_is_still_reading() {
        let wish = Wish::default();
        let mut mentions = mentions("pearl");
        assert_eq!(mentions.pause(), Duration::ZERO);
        take(&mut mentions, found(&[], &[], 0, 300));
        assert_eq!(rows(&mentions, 0, &wish), "(0, 300 left)");
        assert_eq!(
            (mentions.question(), mentions.pause()),
            (Some("pearl"), PAUSE)
        );
        take(&mut mentions, found(&[4], &[6], 0, 200));
        assert_eq!(rows(&mentions, 0, &wish), "you: 4 agents: 6 (0, 200 left)");
        take(&mut mentions, found(&[3, 4], &[5, 6], 0, 0));
        assert_eq!(rows(&mentions, 0, &wish), "you: 4 3 agents: 6 5");
        assert_eq!(mentions.question(), None);
    }
}
