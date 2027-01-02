//! What was said in all conversations, for the list of sessions. Those that have it in their title come first,
//! and below them come those in which somebody has said it: first the user, and then the agents.
//!
//! Only the hosts know that, and they [answer](sepulkit_link::extension::FIND_TEXT) in a moment. All of them are
//! asked at the same time. While the user types, none of them ever has more than one question at a time. The
//! rows of the last answer stay until the next one is there, so nobody waits for anything, and nothing flickers.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    mem::take,
    sync::Arc,
    time::{Duration, Instant},
};

use ahp_types::{common::Uri, errors::json_rpc_error_codes::METHOD_NOT_FOUND};
use jiff::Timestamp;
use sepulkit_link::{
    client::Failure,
    extension::{FindText, FoundSession, FoundText, HOST, Rank, SaidBy},
};
use sepulkit_text::find::{Plain, Words};
use sepulkit_transcript::words::count;

use crate::{
    host::Host,
    key::{HostId, SessionKey},
    sessions::{Entry, Row, Wish},
};

/// A single letter is in nearly every conversation. In bytes, because in Chinese, one character can be a word.
const SHORTEST: usize = 2;

/// Nobody goes through more conversations than this. They need another word.
pub const MOST: u32 = 200;

/// So many of each part are there at first. Otherwise, nobody would see what comes below it.
const FEW: usize = 5;

/// Most answers are there before anybody could read that they're on their way.
const PATIENCE: Duration = Duration::from_millis(400);

/// As soon as a host has answered, the others have this time to do the same. So mostly, all rows come at once,
/// and a slow one never holds up the others for longer than anybody notices.
const GRACE: Duration = Duration::from_millis(100);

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
    rank: Option<Rank>,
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
    /// What each host was asked, as long as it hasn't answered.
    asked: HashMap<HostId, String>,
    /// The rows are about this.
    shown: Option<Answer>,
    /// This takes its place as soon as enough hosts have answered.
    next: Option<Answer>,
    /// A host can still say more.
    is_open: bool,
    /// The rows aren't right any more.
    has_news: bool,
    /// The list says that it takes a while.
    was_slow: bool,
}

/// What the hosts have said about a text.
struct Answer {
    text: String,
    words: Words,
    talks: Vec<(SessionKey, Arc<Place>)>,
    replies: HashMap<HostId, Reply>,
    /// When the first host has answered.
    since: Option<Instant>,
}

/// What a host has said about it, without its conversations.
#[derive(Default)]
struct Reply {
    /// How many others there are.
    more: usize,
    /// How many it still has to read.
    left: usize,
    /// It knows more by then, so it's worth another question.
    again: Option<Instant>,
    /// Why it can't say anything.
    problem: Option<String>,
}

/// What has to happen now.
#[derive(Debug, Default)]
pub struct Step {
    /// Whom to ask, and what. Each answer goes to [`Mentions::take`].
    pub questions: Vec<(HostId, String)>,
    /// The list has to be drawn anew.
    pub has_news: bool,
    /// When the next step has to come at the latest. Whatever changes before that needs one, too.
    pub due: Option<Instant>,
}

impl Answer {
    fn new(text: &str) -> Option<Self> {
        Some(Self {
            words: Words::new(text)?,
            text: text.to_owned(),
            talks: Vec::new(),
            replies: HashMap::new(),
            since: None,
        })
    }

    /// Adds what a host has found that it hasn't found before. Nobody should click on another row than they
    /// mean, so those that are there already stay where they are.
    fn take(&mut self, host: &HostId, found: Result<FoundText, Failure>, now: Instant) {
        // One that can't be reached hasn't said anything, so the others still have all their time.
        if !matches!(found, Err(Failure::Away | Failure::Lost)) {
            self.since.get_or_insert(now);
        }
        let again = Some(now + PAUSE);
        let reply = match found {
            Ok(found) => {
                let known: HashSet<_> = self.talks.iter().map(|(key, _)| key.clone()).collect();
                let new = found.sessions.into_iter();
                let new = new.filter_map(|found| read(host, found));
                self.talks
                    .extend(new.filter(|(key, _)| !known.contains(key)));
                Reply {
                    more: found.more as usize,
                    left: found.left as usize,
                    again: again.filter(|_| !found.is_complete),
                    problem: None,
                }
            }
            // That's only about the connection.
            Err(Failure::Away | Failure::Lost) => Reply {
                again,
                ..Reply::default()
            },
            Err(failure) => Reply {
                problem: Some(match failure.code() {
                    Some(METHOD_NOT_FOUND) => "That needs a newer Sepulkit.".into(),
                    _ => failure.to_string(),
                }),
                ..Reply::default()
            },
        };
        self.replies.insert(host.clone(), reply);
    }
}

impl Mentions {
    /// The user has typed this. A [step](Self::step) has to follow.
    pub fn look_for(&mut self, text: &str, wish: &mut Wish) {
        let text = text.trim();
        let is_enough = text.len() >= SHORTEST && Words::new(text).is_some();
        let wanted = is_enough.then(|| text.to_owned());
        if self.wanted == wanted {
            return;
        }
        if wanted.is_none() {
            (self.shown, self.next) = (None, None);
        }
        self.is_open = wanted.is_some();
        self.wanted = wanted;
        self.since = None;
        for part in [Part::Titles, Part::Prompts, Part::Answers] {
            wish.full.remove(part.key());
        }
    }

    /// Finds out what has to happen now. One that isn't there isn't asked, and nobody waits for it.
    pub fn step<'a>(&mut self, hosts: impl Iterator<Item = &'a Host>, now: Instant) -> Step {
        let Some(wanted) = self.wanted.clone() else {
            return Step::default();
        };
        let hosts = hosts.filter(|host| host.is_there(now));
        let hosts: Vec<_> = hosts.map(|host| &host.id).collect();
        self.show_next(now);
        if !self.is_outdated() {
            // They've gone back to what's there already.
            self.next = None;
        } else if self.next.is_none() {
            self.next = Answer::new(&wanted);
        }
        let mut questions = Vec::new();
        let mut due = Vec::new();
        // If the user has typed more since then, that one gets no other questions.
        let answer = self.next.as_ref().or(self.shown.as_ref());
        if let Some(answer) = answer.filter(|answer| answer.text == wanted) {
            for host in &hosts {
                match answer.replies.get(host).map(|reply| reply.again) {
                    _ if self.asked.contains_key(host) => {}
                    Some(None) => {}
                    Some(Some(again)) if again > now => due.push(again),
                    _ => questions.push(((*host).clone(), wanted.clone())),
                }
            }
        }
        self.asked.extend(questions.iter().cloned());
        // If nobody is there, nobody is going to say anything.
        self.show_next(now);
        let replies = self.shown.as_ref().map(|shown| &shown.replies);
        let is_over = |host: &HostId| {
            let reply = replies.and_then(|replies| replies.get(host));
            !self.asked.contains_key(host) && reply.is_some_and(|reply| reply.again.is_none())
        };
        self.is_open = self.is_outdated() || !hosts.into_iter().all(is_over);
        if self.is_open {
            let slow = *self.since.get_or_insert(now) + PATIENCE;
            due.extend((slow > now).then_some(slow));
        } else {
            self.since = None;
        }
        let next = self.next.as_ref().and_then(|next| next.since);
        due.extend(next.map(|since| since + GRACE));
        let is_slow = self.is_slow(now);
        let has_news = take(&mut self.has_news) || is_slow != self.was_slow;
        self.was_slow = is_slow;
        Step {
            questions,
            has_news,
            due: due.into_iter().min(),
        }
    }

    /// Shows the next answer, unless more of it is about to come.
    fn show_next(&mut self, now: Instant) {
        let Some(next) = &self.next else { return };
        let is_awaited = self.asked.values().any(|text| *text == next.text);
        let is_enough = match next.since {
            Some(since) => !is_awaited || since + GRACE <= now,
            None => self.asked.is_empty(),
        };
        if is_enough && let Some(mut next) = self.next.take() {
            // Each host has the best ones first. From now on, they stay where they are.
            next.talks.sort_by_key(|(_, place)| Reverse(place.rank));
            self.shown = Some(next);
            self.has_news = true;
        }
    }

    /// Takes what a host has said about this text. Another [step](Self::step) has to follow.
    pub fn take(
        &mut self,
        host: &HostId,
        text: &str,
        found: Result<FoundText, Failure>,
        now: Instant,
    ) {
        // The user may have removed this device in the meantime.
        if self.asked.remove(host).is_none() {
            return;
        }
        if let Some(next) = self.next.as_mut().filter(|next| next.text == text) {
            next.take(host, found, now);
        } else if let Some(shown) = self.shown.as_mut().filter(|shown| shown.text == text) {
            shown.take(host, found, now);
            self.has_news = true;
        }
    }

    /// Nothing that somebody has said on this host stays here.
    pub fn forget(&mut self, host: &HostId) {
        self.asked.remove(host);
        for answer in [&mut self.shown, &mut self.next].into_iter().flatten() {
            answer.talks.retain(|(key, _)| key.host != *host);
            answer.replies.remove(host);
        }
    }

    /// Whether the rows are still about the text before this one.
    pub fn is_outdated(&self) -> bool {
        let shown = self.shown.as_ref().map(|answer| &answer.text);
        self.wanted.is_some() && self.wanted.as_ref() != shown
    }

    /// Whether all hosts that are there have said all that they know about it.
    pub fn is_known(&self) -> bool {
        !self.is_open
    }

    /// What the conversations were searched for.
    pub fn words(&self) -> Option<&Words> {
        self.shown.as_ref().map(|answer| &answer.words)
    }

    /// The same as the user has typed it.
    pub fn text(&self) -> Option<&str> {
        self.shown.as_ref().map(|answer| &*answer.text)
    }

    /// Whether the user has been waiting for a while.
    pub fn is_slow(&self, now: Instant) -> bool {
        self.since.is_some_and(|since| since + PATIENCE <= now)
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
        let shown = self.shown.as_ref();
        let talks = shown.iter().flat_map(|answer| &answer.talks);
        let titles: HashSet<_> = rows.iter().filter_map(Row::target).cloned().collect();
        let is_worth_it = |(key, place): &&(SessionKey, Arc<Place>)| {
            // It may just have been deleted.
            let entry = find(key).filter(|entry| wish.fits(entry));
            entry.is_some_and(|entry| !titles.contains(key) || !place.is_title_of(entry))
        };
        let talks: Vec<_> = talks.filter(is_worth_it).collect();
        if !self.is_known() || !talks.is_empty() {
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
        let replies = shown.iter().flat_map(|answer| answer.replies.values());
        let rest: usize = replies.map(|reply| reply.more).sum();
        // If the user only wants to see some sessions, nobody knows how many of these are like that.
        if rest > 0 && wish.only.is_none() {
            let rest = format!("{rest} more. Another word makes it fewer.");
            rows.push(Row::Note(rest));
        }
    }

    /// What the user should know about the hosts as long as they haven't said everything.
    pub fn gaps<'a>(&self, hosts: impl Iterator<Item = &'a Host>, now: Instant) -> Vec<String> {
        if self.wanted.is_none() {
            return Vec::new();
        }
        let hosts: Vec<_> = hosts.collect();
        let shown = self.shown.as_ref().filter(|_| !self.is_outdated());
        let (mut slow, mut away, mut gaps) = (Vec::new(), Vec::new(), Vec::new());
        for host in &hosts {
            let name = host.place().unwrap_or("this computer");
            // If it's the only one, nobody has to read which one it is.
            let on = match hosts.len() {
                1 => String::new(),
                _ => format!(" on {name}"),
            };
            match shown.and_then(|answer| answer.replies.get(&host.id)) {
                // What it has said is still right if it goes away after that.
                Some(Reply {
                    left: 0,
                    again: None,
                    problem: None,
                    ..
                }) => {}
                _ if !host.is_there(now) => away.push(name),
                Some(Reply {
                    problem: Some(problem),
                    ..
                }) => gaps.push(format!("What was said{on} is missing. {problem}")),
                Some(Reply {
                    left: left @ 1.., ..
                }) => {
                    let left = count(*left, "conversation", "conversations");
                    gaps.push(format!("Still reading {left}{on}…"));
                }
                _ => slow.push(name),
            }
        }
        if !slow.is_empty() && self.is_slow(now) {
            gaps.push(match hosts.len() {
                1 => "Still looking…".into(),
                _ => format!("Still looking on {}…", together(&slow)),
            });
        }
        if !away.is_empty() {
            let them = if away.len() == 1 { "it" } else { "them" };
            gaps.push(format!(
                "What was said on {} is missing, because there's no connection to {them}.",
                together(&away)
            ));
        }
        gaps
    }
}

/// `a`, `a and b`, or `a, b and c`.
fn together(names: &[&str]) -> String {
    match names {
        [first @ .., last] if !first.is_empty() => format!("{} and {last}", first.join(", ")),
        names => names.concat(),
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

/// What to ask a host.
pub fn params(text: &str, most: u32) -> FindText {
    FindText {
        channel: HOST.into(),
        text: text.to_owned(),
        most,
        // It's the best one. Whoever wants to see the others finds them in the conversation.
        places: 1,
    }
}

/// `None` if nobody has said anything.
fn read(host: &HostId, found: FoundSession) -> Option<(SessionKey, Arc<Place>)> {
    let key = SessionKey::new(host, &found.session);
    let rank = found.rank();
    let place = found.places.into_iter().next()?;
    let place = Place {
        is_from_sub_agent: place.chat != key.chat(),
        chat: place.chat,
        turn: place.turn,
        part: place.part,
        at: place.at.parse().unwrap_or(Timestamp::UNIX_EPOCH),
        by: place.by,
        text: place.text,
        rank,
    };
    Some((key, Arc::new(place)))
}

#[cfg(test)]
mod tests {
    use ahp_types::{messages::JsonRpcError, state::SessionSummary};
    use sepulkit_link::devices::Rights;
    use serde_json::json;

    use super::*;
    use crate::{
        host::Device,
        link::{Connection, Link, Update},
        sessions::{Member, Only, State},
    };

    /// The list of somebody who looks for something on these computers.
    struct Search {
        mentions: Mentions,
        wish: Wish,
        hosts: Vec<Host>,
        now: Instant,
    }

    /// `here` is this computer, and everything else is another one.
    fn id(name: &str) -> HostId {
        serde_json::from_value(json!(name)).unwrap()
    }

    /// Two questions or more.
    fn both(text: &str) -> [(HostId, String); 2] {
        ["here", "server"].map(|name| (id(name), text.to_owned()))
    }

    fn summary(number: usize) -> SessionSummary {
        let at = format!("2026-06-10T12:00:{:02}Z", 59 - number);
        serde_json::from_value(json!({
            "resource": format!("ahp-session:/{number}"),
            "title": format!("Title {number}"),
            "status": if number == 3 { 8 } else { 33 },
            "provider": "sepulkit",
            "createdAt": at,
            "modifiedAt": at,
        }))
        .unwrap()
    }

    /// There's a connection to it.
    fn host(name: &str) -> Host {
        let device = Device {
            name: name.into(),
            rights: Rights::ViewOnly,
            seen: None,
            is_paired: true,
            address: None,
        };
        let mut host = match id(name) {
            here if here.is_here() => Host::new(here, Link::to_nowhere()),
            there => Host::there(there, Link::to_nowhere(), device),
        };
        host.take(Update::Connection(Connection::Connected {
            restarted: false,
        }));
        host.take(Update::Sessions((0..20).map(summary).collect()));
        host
    }

    /// The user has said it in the first ones, and agents have in the others. The lower its number, the later
    /// that was.
    fn found(own: &[usize], others: &[usize], more: u32, left: u32) -> FoundText {
        let session = |number: &usize, by: &str| {
            json!({
                "session": format!("ahp-session:/{number}"),
                "places": [{
                    "chat": format!("ahp-chat:/{number}"),
                    "turn": "t",
                    "at": format!("2026-06-09T12:{:02}:00Z", 59 - number.min(&59)),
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

    impl Search {
        fn on(hosts: &[&str]) -> Self {
            Self {
                mentions: Mentions::default(),
                wish: Wish::default(),
                hosts: hosts.iter().copied().map(host).collect(),
                now: Instant::now(),
            }
        }

        /// The user has typed this. Returns who is asked what.
        fn look_for(&mut self, text: &str) -> Vec<(HostId, String)> {
            self.mentions.look_for(text, &mut self.wish);
            self.step().questions
        }

        fn step(&mut self) -> Step {
            self.mentions.step(self.hosts.iter(), self.now)
        }

        fn after(&mut self, millis: u64) -> Step {
            self.now += Duration::from_millis(millis);
            self.step()
        }

        fn take(&mut self, host: &str, text: &str, found: FoundText) -> Step {
            self.mentions.take(&id(host), text, Ok(found), self.now);
            self.step()
        }

        fn fail(&mut self, host: &str, text: &str, failure: Failure) -> Step {
            self.mentions.take(&id(host), text, Err(failure), self.now);
            self.step()
        }

        fn connect(&mut self, host: &str, is_there: bool) {
            let connection = match is_there {
                true => Connection::Connected { restarted: false },
                false => Connection::NoHost("It's off.".into()),
            };
            let host = self.hosts.iter_mut().find(|it| it.id == id(host));
            host.unwrap().take(Update::Connection(connection));
        }

        /// `you:` and `agents:` are above these parts, and `+2` stands for two more rows. Sessions on other
        /// computers have their first letter in front of their number.
        fn rows(&self, titles: usize) -> String {
            let key = |number| SessionKey::new(&HostId::here(), &format!("ahp-session:/{number}"));
            let titles = (0..titles).map(key).map(Member::new);
            let mut rows = titles.map(Row::Session).collect();
            self.mentions.add_to(&mut rows, &self.wish, |key| {
                let host = self.hosts.iter().find(|host| host.id == key.host)?;
                host.sessions.get(&key.session)
            });
            let rows = rows.into_iter().filter_map(|row| match row {
                Row::Session(Member { key, .. }) | Row::Place(key, _) => {
                    let host = self.hosts.iter().find(|host| host.id == key.host);
                    let place = host.and_then(Host::place).unwrap_or_default();
                    Some(format!("{}{}", &place[..place.len().min(1)], key.id()))
                }
                Row::More { count, .. } => Some(format!("+{count}")),
                Row::Said("In your prompts") => Some("you:".into()),
                Row::Said(_) => Some("agents:".into()),
                Row::Talk(..) => None,
                Row::Note(text) => Some(format!("({text})")),
                row => panic!("{row:?}"),
            });
            rows.collect::<Vec<_>>().join(" ")
        }

        fn gaps(&self) -> String {
            self.mentions.gaps(self.hosts.iter(), self.now).join(" ")
        }
    }

    #[test]
    fn each_part_leaves_room_for_the_next_one() {
        let mut search = Search::on(&["here"]);
        search.look_for("pearl");
        assert_eq!(search.rows(2), "0 1");
        // The last one isn't in the list any more.
        search.take("here", "pearl", found(&[1, 5], &[7, 99], 0, 0));
        assert_eq!(search.rows(2), "0 1 you: 1 5 agents: 7");
        assert!(search.mentions.is_known());
        assert_eq!(search.rows(6), "0 1 2 3 4 5 you: 1 5 agents: 7");
        assert_eq!(search.rows(9), "0 1 2 3 4 +4 you: 1 5 agents: 7");
        // The title of the first one is its first prompt.
        search.look_for("the pearl");
        let mut answer = found(&[1, 2], &[], 0, 0);
        answer.sessions[0].places[0].text = "TITLE 1, as it was written".into();
        search.take("here", "the pearl", answer);
        assert_eq!(search.rows(2), "0 1 you: 2");
        assert_eq!(search.rows(1), "0 you: 1 2");

        search.look_for("black pearl");
        let all: Vec<_> = (0..7).collect();
        search.take("here", "black pearl", found(&all, &[8, 9], 30, 0));
        let rest = "agents: 8 9 (30 more. Another word makes it fewer.)";
        assert_eq!(search.rows(0), format!("you: 0 1 2 3 4 +2 {rest}"));
        search.wish.full.insert(Part::Prompts.key().into());
        assert_eq!(search.rows(0), format!("you: 0 1 2 3 4 5 6 {rest}"));
        // Whoever only wants to see some sessions gets no others here either.
        search.wish.only = Some(Only::In(State::Works));
        search.wish.full.clear();
        assert_eq!(search.rows(0), "you: 3");
        search.wish.only = None;
        search.wish.full.insert(Part::Prompts.key().into());

        // With other words, it starts again.
        search.look_for("the black pearl");
        assert!(search.wish.full.is_empty());
        // Nobody has said it, so there's nothing to leave room for.
        search.take("here", "the black pearl", found(&[], &[], 0, 0));
        assert_eq!(search.rows(9), "0 1 2 3 4 5 6 7 8");
        // A letter alone says nothing.
        assert_eq!(search.look_for("p"), []);
        assert!(search.mentions.is_known());
        assert_eq!(search.rows(9), "0 1 2 3 4 5 6 7 8");
    }

    #[test]
    fn the_last_rows_stay_until_there_are_others() {
        let mut search = Search::on(&["here"]);
        assert_eq!(search.look_for("pea"), [(id("here"), "pea".into())]);
        // One question at a time is enough.
        assert_eq!(search.look_for("pear"), []);
        let step = search.take("here", "pea", found(&[1], &[2], 0, 0));
        assert_eq!(search.rows(0), "you: 1 agents: 2");
        assert_eq!(step.questions, [(id("here"), "pear".into())]);
        assert!(step.has_news && search.mentions.is_outdated());
        let step = search.take("here", "pear", found(&[], &[2], 0, 0));
        assert_eq!(search.rows(0), "agents: 2");
        assert!(step.has_news && !search.mentions.is_outdated());
        // A space changes nothing.
        assert_eq!(search.look_for("pear "), []);
        assert!(search.mentions.is_known());
        search.look_for("pearls");
        // The host can't say it.
        search.fail("here", "pearls", Failure::Strange("?".into()));
        assert_eq!(search.rows(1), "0");
        assert!(search.mentions.is_known());
        // The user has emptied the field in the meantime.
        search.look_for("a pearl");
        search.look_for("");
        search.take("here", "a pearl", found(&[2], &[], 0, 0));
        assert_eq!(search.rows(1), "0");
        // They know this one already.
        search.look_for("two pearls");
        search.take("here", "two pearls", found(&[2], &[], 0, 0));
        search.look_for("two pearls?");
        search.look_for("two pearls");
        assert!(!search.mentions.is_outdated());
        let step = search.take("here", "two pearls?", found(&[], &[], 0, 0));
        assert_eq!((step.questions, &*search.rows(0)), (Vec::new(), "you: 2"));
    }

    #[test]
    fn no_row_moves_while_a_host_is_still_reading() {
        let mut search = Search::on(&["here"]);
        search.look_for("pearl");
        let step = search.take("here", "pearl", found(&[], &[], 0, 300));
        assert_eq!(search.gaps(), "Still reading 300 conversations…");
        // It has just answered, so it gets some time.
        assert_eq!(step.questions, []);
        assert!(!search.mentions.is_known());
        let step = search.after(500);
        assert_eq!(step.questions, [(id("here"), "pearl".into())]);
        search.take("here", "pearl", found(&[4], &[6], 0, 1));
        assert_eq!(search.rows(0), "you: 4 agents: 6");
        assert_eq!(search.gaps(), "Still reading 1 conversation…");
        search.after(500);
        let step = search.take("here", "pearl", found(&[3, 4], &[5, 6], 0, 0));
        assert_eq!(search.rows(0), "you: 4 3 agents: 6 5");
        assert!(search.mentions.is_known() && step.due.is_none());
        assert_eq!(search.gaps(), "");
    }

    #[test]
    fn a_slow_host_doesnt_hold_up_the_others() {
        let mut search = Search::on(&["here", "server"]);
        assert_eq!(search.look_for("pearl"), both("pearl"));
        // Mostly, all of them answer at nearly the same time. So the rows only change once.
        let step = search.take("here", "pearl", found(&[1, 5], &[2], 3, 0));
        assert!(!step.has_news && search.rows(0).is_empty());
        search.now += Duration::from_millis(20);
        let step = search.take("server", "pearl", found(&[3], &[0, 4], 4, 0));
        assert!(step.has_news && step.due.is_none());
        let expected = "you: 1 s3 5 agents: s0 2 s4 (7 more. Another word makes it fewer.)";
        assert_eq!(search.rows(0), expected);

        assert_eq!(search.look_for("pearls"), both("pearls"));
        let step = search.take("here", "pearls", found(&[1], &[2], 0, 0));
        assert_eq!(search.rows(0), expected);
        assert_eq!(step.due, Some(search.now + GRACE));
        assert!(search.after(100).has_news);
        assert_eq!(search.rows(0), "you: 1 agents: 2");
        // Nobody reads something that's only there for a moment.
        assert_eq!(search.gaps(), "");
        assert!(!search.after(200).has_news && search.after(100).has_news);
        assert_eq!(search.gaps(), "Still looking on server…");

        // The user goes on, and it still hasn't answered. Then the others don't wait for it at all.
        let questions = search.look_for("two pearls");
        assert_eq!(questions, [(id("here"), "two pearls".into())]);
        let step = search.take("here", "two pearls", found(&[3], &[2], 0, 0));
        assert!(step.has_news && !search.mentions.is_known());
        assert_eq!(search.rows(0), "you: 3 agents: 2");
        let step = search.take("server", "pearls", found(&[8], &[], 0, 0));
        assert_eq!(step.questions, [(id("server"), "two pearls".into())]);
        assert!(!step.has_news);
        // They come last, because somebody may be about to click on one of the others.
        search.take("server", "two pearls", found(&[1], &[0], 0, 0));
        assert_eq!(search.rows(0), "you: 3 s1 agents: 2 s0");
        assert!(search.mentions.is_known());
        assert_eq!(search.gaps(), "");

        // One that can't be reached says so at once, but that's no answer.
        search.look_for("no pearls");
        search.fail("server", "no pearls", Failure::Away);
        assert!(!search.after(200).has_news);
        assert_eq!(search.rows(0), "you: 3 s1 agents: 2 s0");
        let step = search.take("here", "no pearls", found(&[4], &[], 0, 0));
        assert!(step.has_news && search.rows(0) == "you: 4");
    }

    #[test]
    fn the_user_hears_whose_words_are_missing() {
        let mut search = Search::on(&["here", "server", "laptop"]);
        search.connect("server", false);
        search.connect("laptop", false);
        assert_eq!(search.gaps(), "");
        let questions = search.look_for("pearl");
        assert_eq!(questions, [(id("here"), "pearl".into())]);
        search.take("here", "pearl", found(&[1], &[], 0, 0));
        assert!(search.mentions.is_known());
        let away =
            "What was said on server and laptop is missing, because there's no connection to them.";
        assert_eq!(search.gaps(), away);

        // As soon as there's a connection, it's asked as well, and if that breaks, once more.
        search.connect("server", true);
        let question = [(id("server"), "pearl".into())];
        assert_eq!(search.step().questions, question);
        let step = search.fail("server", "pearl", Failure::Lost);
        assert!(step.questions.is_empty() && step.due.is_some());
        search.connect("server", false);
        // While it isn't there, nobody waits for it.
        assert_eq!(search.step().due, None);
        assert!(search.mentions.is_known());
        search.connect("server", true);
        assert_eq!(search.after(500).questions, question);
        search.take("server", "pearl", found(&[], &[], 0, 2));
        let away = "What was said on laptop is missing, because there's no connection to it.";
        let reading = "Still reading 2 conversations on server…";
        assert_eq!(search.gaps(), format!("{reading} {away}"));
        search.after(500);
        // What's in the list isn't missing, even if nobody can ask for more.
        search.take("server", "pearl", found(&[2], &[], 0, 0));
        search.connect("server", false);
        assert_eq!(
            (search.rows(0), search.gaps()),
            ("you: 1 s2".into(), away.into())
        );

        search.connect("server", true);
        assert_eq!(search.look_for("old pearl"), both("old pearl"));
        search.take("here", "old pearl", found(&[1], &[], 0, 0));
        let refused = JsonRpcError {
            code: METHOD_NOT_FOUND,
            message: "x".into(),
            data: None,
        };
        search.fail("server", "old pearl", Failure::Refused(refused));
        let old = "What was said on server is missing. That needs a newer Sepulkit.";
        assert_eq!(search.gaps(), format!("{old} {away}"));
        assert!(search.mentions.is_known() && search.after(5_000).questions.is_empty());

        search.mentions.forget(&id("here"));
        assert_eq!(search.rows(0), "");

        // If nobody is there, there's nothing to wait for.
        search.hosts.remove(0);
        search.connect("server", false);
        assert!(search.look_for("pearls").is_empty());
        assert!(search.mentions.is_known() && search.rows(0).is_empty());

        // The user removes one while its answer is on its way.
        search.connect("server", true);
        assert_eq!(search.step().questions, [(id("server"), "pearls".into())]);
        let server = search.hosts.remove(0);
        search.mentions.forget(&server.id);
        search.take("server", "pearls", found(&[1], &[], 0, 0));
        search.hosts.push(server);
        assert_eq!(search.rows(0), "");
    }
}
