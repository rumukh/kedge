//! Several sessions at once: which ones the user has selected in the list, and what they should know before something
//! happens to all of them.
//!
//! An agent can start many others, for example one for each test. Nobody wants to delete those one by one, and nobody
//! wants to find out later what went along.

use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};

use ahp_types::common::Uri;
use futures_util::future::join_all;
use jiff::Timestamp;
use sepulkit_transcript::{safe, words::count};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use crate::{
    automations::lost_with,
    host::Host,
    key::{HostId, SessionKey},
    link::Link,
    sessions::{Entry, Row, State},
};

/// How much of a title is in a question, in characters.
const LONGEST_TITLE: usize = 120;

/// What the user has selected.
#[derive(Clone, Debug, Default)]
pub struct Several {
    all: HashSet<SessionKey>,
    /// The row that they were at last. The keys go on from there, and so does a range.
    at: Option<Mark>,
}

/// Which row of the list it is, also after others have come or gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    Session(SessionKey),
    /// One in which somebody has said what the user is looking for. It can have a row for its title, too.
    Talk(SessionKey),
    /// The row of several, by its key.
    Shared(String),
}

/// How much of what a row stands for is selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Share {
    Nothing,
    Some,
    All,
}

impl Mark {
    /// `None` for a row that isn't about a session.
    pub fn of(row: &Row) -> Option<Self> {
        match row {
            Row::Session(member) | Row::Run(member) => Some(Self::Session(member.key.clone())),
            Row::Talk(key, _) => Some(Self::Talk(key.clone())),
            Row::Runs(runs) => Some(Self::Shared(runs.key.clone())),
            Row::Lost(lost) => Some(Self::Shared(lost.key.clone())),
            _ => None,
        }
    }
}

impl Several {
    pub fn share_of(&self, row: &Row) -> Share {
        let is_selected = |key| self.all.contains(key);
        match row.sessions().filter(|key| is_selected(*key)).count() {
            0 => Share::Nothing,
            _ if row.sessions().all(is_selected) => Share::All,
            _ => Share::Some,
        }
    }

    /// Where the user was last.
    pub fn at(&self, rows: &[Row]) -> Option<usize> {
        let at = self.at.as_ref()?;
        rows.iter()
            .position(|row| Mark::of(row).as_ref() == Some(at))
    }

    /// Changes nothing about what's selected.
    pub fn go_to(&mut self, row: &Row) {
        self.at = Mark::of(row).or(self.at.take());
    }

    /// Selects what a row stands for, or nothing of it any more if all of it was selected.
    pub fn toggle(&mut self, row: &Row) {
        let all = row.sessions();
        match self.share_of(row) {
            Share::All => all.for_each(|key| _ = self.all.remove(key)),
            Share::Nothing | Share::Some => self.all.extend(all.cloned()),
        }
        self.go_to(row);
    }

    /// Also selects this row and every one between the last one and this.
    pub fn extend_to(&mut self, rows: &[Row], to: usize) {
        let from = self.at(rows).unwrap_or(to);
        self.select_all(&rows[from.min(to)..=from.max(to)]);
        self.go_to(&rows[to]);
    }

    pub fn select_all(&mut self, rows: &[Row]) {
        let all = rows.iter().flat_map(Row::sessions);
        self.all.extend(all.cloned());
    }

    /// From top to bottom. What has no row any more comes last, for example because its group is closed by now.
    pub fn in_order(&self, rows: &[Row]) -> Vec<SessionKey> {
        let mut rest = self.all.clone();
        let shown = rows.iter().flat_map(Row::sessions);
        let mut all: Vec<_> = shown.filter(|key| rest.remove(*key)).cloned().collect();
        let mut rest: Vec<_> = rest.into_iter().collect();
        rest.sort();
        all.extend(rest);
        all
    }
}

/// What should happen to sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Fate {
    Delete,
    Archive,
    TakeBack,
}

/// What else goes with them: what's in the folders of chats.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Files {
    /// The latest come first. Some may be missing.
    names: Vec<String>,
    count: usize,
    /// Their folders, and the devices that they're on. If the user says yes, these go.
    folders: Vec<(HostId, Uri)>,
    /// A device hasn't said it in time.
    is_unsure: bool,
}

/// How long the user waits for the question at most because of that.
const PATIENCE: Duration = Duration::from_secs(1);

impl Files {
    /// Asks the hosts of these sessions. If there's nobody to ask, the result is already there.
    pub fn find(all: &[Known]) -> Result<Self, impl Future<Output = Self> + Send + use<>> {
        struct Asked {
            link: Link,
            sessions: Vec<Uri>,
            /// The folders that the list knows.
            folders: Vec<Uri>,
        }
        let mut hosts: BTreeMap<HostId, Asked> = BTreeMap::new();
        for (host, entry) in all {
            let asked = hosts.entry(host.id.clone()).or_insert_with(|| Asked {
                link: host.link.clone(),
                sessions: Vec::new(),
                folders: Vec::new(),
            });
            asked.sessions.push(entry.key.session.clone());
            asked.folders.extend(entry.chat_folder.clone());
        }
        hosts.retain(|_, asked| !asked.folders.is_empty());
        if hosts.is_empty() {
            return Ok(Self::default());
        }
        Err(async move {
            let answers = hosts.into_iter().map(|(id, asked)| async move {
                let Asked { link, sessions, .. } = asked;
                let along = async { timeout(PATIENCE, link.goes_along(sessions)).await };
                (id, asked.folders, link.with_tokio(along).await)
            });
            let mut files = Self::default();
            for (id, known, answer) in join_all(answers).await {
                let folders = match answer {
                    Ok(Ok(along)) => {
                        files.names.extend(along.names);
                        files.count += along.count;
                        along.folders
                    }
                    // Then the user hears that all of them go.
                    _ => {
                        files.is_unsure = true;
                        known
                    }
                };
                let folders = folders.into_iter().map(|folder| (id.clone(), folder));
                files.folders.extend(folders);
            }
            files
        })
    }

    /// Their folder, if it's only one.
    pub fn only_folder(&self) -> Option<&Uri> {
        match &self.folders[..] {
            [(_, folder)] => Some(folder),
            _ => None,
        }
    }

    /// The folders on this device.
    pub fn folders_on(&self, host: &HostId) -> Vec<Uri> {
        let folders = self.folders.iter().filter(|(id, _)| id == host);
        folders.map(|(_, folder)| folder.clone()).collect()
    }

    /// Such as `a.txt, b.png and 3 more`. `None` if there's nothing.
    fn words(&self) -> Option<String> {
        /// So that it's still a sentence.
        const MOST: usize = 3;
        let named = self.names.iter().take(MOST);
        let named: Vec<_> = named.map(|name| safe::short(name, LONGEST_NAME)).collect();
        let more = self.count.saturating_sub(named.len());
        Some(match (&named[..], more) {
            ([], 0) => return None,
            ([], more) => count(more, "file", "files"),
            ([one], 0) => one.to_string(),
            ([first @ .., last], 0) => format!("{} and {last}", first.join(", ")),
            (all, more) => format!("{} and {more} more", all.join(", ")),
        })
    }

    /// The same as a sentence, if they aren't all about one chat.
    fn describe(&self, is_single: bool) -> Option<String> {
        let words = self.words();
        Some(match (words, is_single) {
            (None, _) if !self.is_unsure => return None,
            (None, true) => "Its folder goes with it, and everything in there.".to_owned(),
            (None, false) => {
                "The folders of chats go with them, and everything in there.".to_owned()
            }
            (Some(words), true) => format!("What's in its folder goes with it: {words}."),
            (Some(words), false) => {
                let others = match self.is_unsure {
                    true => " So does everything in those on a device that hasn't answered.",
                    false => "",
                };
                format!("What's in the folders of chats goes with them: {words}.{others}")
            }
        })
    }
}

/// How much of the name of a file is in a question, in characters.
const LONGEST_NAME: usize = 40;

/// What the user should know before that, and what they can choose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub title: String,
    pub text: String,
    /// What it's about, unless the title says it already.
    pub all: Vec<About>,
    pub yes: String,
    /// It's about a session and everything below it, and the user can also leave those alone.
    pub can_spare: bool,
    /// Nobody has to ask it, because the user can take all of it back.
    pub is_harmless: bool,
}

/// One of the sessions that it's about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct About {
    pub state: State,
    pub title: String,
    /// How many of the others are above it, if it's about a session and everything below it.
    pub level: usize,
    /// What still goes on there.
    pub note: Option<&'static str>,
}

/// What they choose for that.
pub const ONLY_THIS: &str = "Only this one";

/// What the row is called that stands for all sessions whose own starters are gone.
pub const LEFT_OVER: &str = "Left over from deleted sessions";

/// A session, and the host that it's on.
pub type Known<'a> = (&'a Host, &'a Entry);

/// The sessions with these keys, without those that are gone, and those to which it has already happened. If the user
/// has chosen only one, everything below it comes next.
pub fn meant<'a>(
    fate: Fate,
    keys: &[SessionKey],
    find: impl Fn(&HostId) -> Option<&'a Host>,
) -> Vec<Known<'a>> {
    let known = |key: &SessionKey| {
        let host = find(&key.host)?;
        Some((host, host.sessions.get(&key.session)?))
    };
    let mut all: Vec<Known> = keys.iter().filter_map(known).collect();
    if let ([_], [(host, first)]) = (keys, &all[..]) {
        let (host, session) = (*host, &first.key.session);
        let below = host.sessions.below(session).into_iter();
        all.extend(below.map(|entry| (host, entry)));
    }
    all.retain(|(_, entry)| fate.fits(entry));
    all
}

impl Fate {
    /// Whether it can happen to this one.
    pub fn fits(self, entry: &Entry) -> bool {
        match self {
            Self::Delete => true,
            Self::Archive => !entry.is_archived,
            Self::TakeBack => entry.is_archived,
        }
    }
}

/// Whether the same can happen to others below this session.
pub fn has_below(host: &Host, session: &str, fate: Fate) -> bool {
    let below = host.sessions.below(session);
    below.into_iter().any(|entry| fate.fits(entry))
}

impl Question {
    /// `all` are the sessions that are [meant], and there has to be one. If `chosen` is the first one, the others are
    /// below it. `files` are for [`Fate::Delete`].
    pub fn new(
        fate: Fate,
        all: &[Known],
        chosen: &[SessionKey],
        files: &Files,
        now: Timestamp,
    ) -> Self {
        let (host, first) = all[0];
        let is_family = matches!(chosen, [only] if *only == first.key);
        let is_together = all.iter().all(|(other, _)| other.id == host.id);
        let on = if is_together {
            host.on()
        } else {
            String::new()
        };
        let name = format!("“{}”", safe::short(first.title.trim(), LONGEST_TITLE));
        let what = match all.len() {
            1 => name,
            2 if is_family => format!("{name} and the session below it"),
            number if is_family => format!("{name} and the {} sessions below it", number - 1),
            number => count(number, "session", "sessions"),
        };
        let (verb, from) = match fate {
            Fate::Delete => ("Delete", ""),
            Fate::Archive => ("Archive", ""),
            Fate::TakeBack => ("Take back", " from the archive"),
        };
        let level = |(host, entry): &Known| host.sessions.level(&entry.key.session);
        let top = level(&all[0]);
        let about = |known: &Known| {
            let (host, entry) = known;
            let title = safe::short(entry.title.trim(), LONGEST_TITLE);
            let place = host.place().filter(|_| !is_together);
            About {
                state: entry.state,
                title: place.map_or_else(|| title.to_string(), |it| format!("{title} ({it})")),
                level: match is_family {
                    true => level(known).saturating_sub(top),
                    false => 0,
                },
                note: match entry.state {
                    State::Asks => Some("waits for you"),
                    State::Works => Some("still at work"),
                    _ => entry.has_running.then_some("something still runs"),
                },
            }
        };
        Self {
            title: format!("{verb} {what}{on}{from}?"),
            text: match fate {
                Fate::Delete => before_deleting(all, files, now),
                Fate::Archive => before_archiving(all),
                Fate::TakeBack if all.len() == 1 => "It'll be in the list again.".to_owned(),
                Fate::TakeBack => "They'll be in the list again.".to_owned(),
            },
            all: match all.len() {
                1 => Vec::new(),
                _ => all.iter().map(about).collect(),
            },
            yes: match all.len() {
                1 => verb.to_owned(),
                2 => format!("{verb} both"),
                number => format!("{verb} all {number}"),
            },
            can_spare: is_family && all.len() > 1,
            is_harmless: match fate {
                Fate::Delete => false,
                _ if is_family && all.len() > 1 => false,
                // What runs in the background doesn't come back from the archive.
                Fate::Archive => !all.iter().any(|(_, entry)| entry.has_running),
                Fate::TakeBack => true,
            },
        }
    }
}

/// So many of them are like this.
fn so_many(number: usize, all: usize, one: &str, many: &str) -> String {
    match (number, all) {
        (_, 1) => format!("It's {one}"),
        (1, _) => format!("One of them is {one}"),
        _ => format!("{number} of them are {many}"),
    }
}

fn before_deleting(all: &[Known], files: &Files, now: Timestamp) -> String {
    let number = |is_so: fn(&Entry) -> bool| all.iter().filter(|(_, it)| is_so(it)).count();
    let mut text = Vec::new();
    // What's only there because another program has recorded it isn't gone.
    let copies = number(|entry| entry.import.as_ref().is_some_and(|it| !it.continued));
    let is_mixed = copies > 0 && copies < all.len();
    let has_folders = number(|entry| entry.chat_folder.is_some()) > 0;
    let others = match (all.len(), has_folders) {
        // A chat has nothing else that anybody would worry about.
        _ if number(Entry::is_chat) == all.len() => "",
        (1, false) => " Files that the agent has changed stay as they are.",
        (_, false) => " Files that the agents have changed stay as they are.",
        // It was a chat before.
        (1, true) => " Files in the project stay as they are.",
        (_, true) => " Files in projects stay as they are.",
    };
    let gone = match (all.len() - copies, all.len()) {
        (0, _) => None,
        (_, 1) if all[0].1.import.is_some() => Some(format!(
            "What came from GitHub Copilot stays there. Everything since then will be gone for good.{others}"
        )),
        (_, 1) => Some(format!("The conversation will be gone for good.{others}")),
        (gone, _) => {
            let whose = match gone {
                _ if !is_mixed => "Their conversations".to_owned(),
                1 => "One of their conversations".to_owned(),
                gone => format!("{gone} of their conversations"),
            };
            Some(format!("{whose} will be gone for good.{others}"))
        }
    };
    text.extend(gone);
    text.extend(files.describe(all.len() == 1));
    let copies = match (copies, all.len()) {
        (0, _) => None,
        (_, 1) => Some(("It's", "stays", "it")),
        (1, _) => Some(("The other one is", "stays", "it")),
        _ if is_mixed => Some(("The others are", "stay", "them")),
        _ => Some(("They're", "stay", "them")),
    };
    text.extend(copies.map(|(they_are, stay, them)| {
        format!(
            "{they_are} from GitHub Copilot and {stay} there, but Sepulkit doesn't show {them} any more."
        )
    }));
    let busy = number(|entry| entry.is_busy() || entry.has_running);
    if busy > 0 {
        let like = ("still at work, and stops", "still at work, and stop");
        let busy = so_many(busy, all.len(), like.0, like.1);
        text.push(format!("{busy} for that."));
    }
    // Nobody sees those in the list.
    let archived = number(|entry| entry.is_archived);
    if archived > 0 && archived < all.len() {
        let like = "in the archive.";
        text.push(so_many(archived, all.len(), like, like));
    }
    let sessions = all.iter().map(|(host, it)| (*host, &*it.key.session));
    text.extend(lost_with(&sessions.collect::<Vec<_>>(), now));
    text.join("\n\n")
}

fn before_archiving(all: &[Known]) -> String {
    let number = |is_so: fn(&Entry) -> bool| all.iter().filter(|(_, it)| is_so(it)).count();
    let them = if all.len() == 1 { "it" } else { "them" };
    let mut text = vec![format!(
        "You'll find {them} in the archive, and can take {them} back from there."
    )];
    let busy = number(Entry::is_busy);
    if busy > 0 {
        let like = (
            "still at work, and only disappears",
            "still at work, and only disappear",
        );
        let until = if busy == 1 { "it's" } else { "they're" };
        let busy = so_many(busy, all.len(), like.0, like.1);
        text.push(format!("{busy} from the list once {until} done."));
    }
    // That doesn't come back with them.
    let whose = match (number(|entry| entry.has_running), all.len()) {
        (0, _) => None,
        (_, 1) => Some("its background".to_owned()),
        (1, _) => Some("the background of one of them".to_owned()),
        (running, _) => Some(format!("the background of {running} of them")),
    };
    text.extend(whose.map(|whose| format!("Something still runs in {whose}, and ends with that.")));
    text.join("\n\n")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        host::Device,
        key::HostId,
        link::{Link, Update},
        sessions::{Background, Below, Member, Runs},
    };

    const QUIET: u32 = 1 | 32;
    const WORKS: u32 = 8 | 32;
    const ASKS: u32 = 24 | 32;
    const ARCHIVED: u32 = QUIET | 64;

    fn key(id: &str) -> SessionKey {
        SessionKey::new(&HostId::here(), &format!("ahp-session:/{id}"))
    }

    fn keys(ids: &str) -> Vec<SessionKey> {
        ids.split_whitespace().map(key).collect()
    }

    fn row(id: &str) -> Row {
        Row::Session(Member::new(key(id)))
    }

    fn family(id: &str, below: &str, is_open: bool) -> Row {
        let all = keys(below);
        Row::Session(Member {
            below: Some(Below { all, is_open }),
            ..Member::new(key(id))
        })
    }

    fn selected(several: &Several, rows: &[Row]) -> String {
        let all = several.in_order(rows);
        let ids: Vec<&str> = all.iter().map(SessionKey::id).collect();
        ids.join(" ")
    }

    #[test]
    fn a_closed_row_stands_for_everything_below_it() {
        let closed = [family("a", "b c", false), row("d")];
        let open = [family("a", "b c", true), row("b"), row("c"), row("d")];
        let mut several = Several::default();
        several.toggle(&closed[0]);
        assert_eq!(selected(&several, &closed), "a b c");
        // What the user sees, they decide about one by one.
        several.toggle(&open[0]);
        assert_eq!(selected(&several, &open), "b c");
        several.toggle(&open[2]);
        assert_eq!(several.share_of(&closed[0]), Share::Some);
        several.toggle(&closed[0]);
        assert_eq!(several.share_of(&closed[0]), Share::All);
        several.toggle(&closed[0]);
        assert_eq!(several.share_of(&closed[0]), Share::Nothing);
        several.select_all(&closed);
        assert_eq!(selected(&several, &open), "a b c d");
        // The group of `d` is closed by now, and it's selected all the same.
        assert_eq!(selected(&several, &open[1..3]), "b c a d");
    }

    #[test]
    fn a_range_goes_from_the_last_row_to_this_one() {
        let runs = Runs {
            key: "runs".into(),
            first: key("x"),
            all: keys("x y z"),
            below: keys("below"),
            new: 0,
            background: Background::Nothing,
            is_open: true,
        };
        let more = Row::More {
            key: "p".into(),
            count: 3,
        };
        let run = |id| Row::Run(Member::new(key(id)));
        let rows = [
            row("a"),
            Row::Runs(runs),
            run("x"),
            run("y"),
            run("z"),
            more,
            row("b"),
            row("c"),
        ];
        let mut several = Several::default();
        // The row of all runs begins with the same session, but it isn't meant.
        several.toggle(&rows[2]);
        several.extend_to(&rows, 3);
        assert_eq!(selected(&several, &rows), "x y");
        several.go_to(&rows[7]);
        several.extend_to(&rows, 4);
        assert_eq!(selected(&several, &rows), "x y z b c");
        assert_eq!(several.at(&rows), Some(4));
        several.toggle(&rows[1]);
        assert_eq!(selected(&several, &rows), "x y z below b c");
        // The row that it was about is gone.
        let others = [row("d"), row("e")];
        assert_eq!(several.at(&others), None);
        several.extend_to(&others, 1);
        assert_eq!(selected(&several, &others), "e b below c x y z");
    }

    /// A session called `a` has the title `A`. `own` is what Sepulkit adds to what others know about it.
    fn session(id: &str, status: u32, own: &Value) -> Value {
        json!({
            "resource": format!("ahp-session:/{id}"), "title": id.to_uppercase(), "status": status,
            "provider": "sepulkit", "createdAt": "2027-01-01T08:00:00Z",
            "modifiedAt": "2027-01-01T08:04:00Z", "_meta": { "sepulkit": own },
            "project": { "uri": "file:///project", "displayName": "project" },
        })
    }

    /// What it says before something happens to all sessions of these hosts.
    fn question(fate: Fate, hosts: &[Host], is_family: bool) -> Question {
        question_with(&Files::default(), fate, hosts, is_family)
    }

    fn question_with(files: &Files, fate: Fate, hosts: &[Host], is_family: bool) -> Question {
        let all = hosts.iter().flat_map(|host| {
            let mut all: Vec<&Entry> = host.sessions.iter().collect();
            all.sort_by_key(|entry| entry.key.clone());
            all.into_iter().map(move |entry| (host, entry))
        });
        let all: Vec<Known> = all.collect();
        let chosen: Vec<_> = all.iter().map(|(_, entry)| entry.key.clone()).collect();
        let chosen = if is_family { &chosen[..1] } else { &chosen };
        let now = "2027-01-02T08:00:00Z".parse().unwrap();
        Question::new(fate, &all, chosen, files, now)
    }

    fn with(mut host: Host, sessions: &[Value]) -> Host {
        let sessions = serde_json::from_value(json!(sessions)).unwrap();
        host.take(Update::Sessions(sessions));
        host
    }

    fn here(sessions: &[Value]) -> Host {
        with(Host::new(HostId::here(), Link::to_nowhere()), sessions)
    }

    #[test]
    fn the_user_knows_what_goes_with_a_session() {
        let own = json!({});
        let all = ["a", "b", "c"].map(|id| session(id, QUIET, &own));
        let ask = |number: usize, is_family| {
            let question = question(Fate::Delete, &[here(&all[..number])], is_family);
            let all: Vec<_> = question.all.into_iter().map(|it| it.title).collect();
            (
                question.title,
                question.yes,
                question.can_spare,
                all.join(" "),
            )
        };
        let is = |title: &str, yes: &str, can_spare, all: &str| {
            (title.to_owned(), yes.to_owned(), can_spare, all.to_owned())
        };
        assert_eq!(ask(1, true), is("Delete “A”?", "Delete", false, ""));
        let family = is(
            "Delete “A” and the session below it?",
            "Delete both",
            true,
            "A B",
        );
        assert_eq!(ask(2, true), family);
        let title = "Delete “A” and the 2 sessions below it?";
        assert_eq!(ask(3, true), is(title, "Delete all 3", true, "A B C"));
        let several = is("Delete 3 sessions?", "Delete all 3", false, "A B C");
        assert_eq!(ask(3, false), several);

        let server = Device {
            name: "server".into(),
            ..Device::unknown()
        };
        let there = Host::there(HostId::nobody(), Link::to_nowhere(), server);
        let there = with(there, &all[1..]);
        let on_one = question(Fate::Archive, std::slice::from_ref(&there), false);
        assert_eq!(on_one.title, "Archive 2 sessions on server?");
        // If they're on several devices, each says where it is.
        let on_both = question(Fate::TakeBack, &[here(&all[..1]), there], false);
        assert_eq!(on_both.title, "Take back 3 sessions from the archive?");
        assert!(on_one.is_harmless && on_both.is_harmless);
        assert!(!question(Fate::Archive, &[here(&all)], true).is_harmless);
        let titles: Vec<&str> = on_both.all.iter().map(|it| &*it.title).collect();
        assert_eq!(titles, ["A", "B (server)", "C (server)"]);
    }

    /// Nobody sees that folder, so they have to hear what's in there.
    #[test]
    fn the_user_knows_which_files_go_with_a_chat() {
        let (own, folder) = (json!({}), "file:///chats/1");
        let chat = json!({ "isChat": true, "chatFolder": folder });
        let moved = json!({ "chatFolder": folder });
        let files = |names: &[&str], count| Files {
            names: names.iter().map(|name| (*name).to_owned()).collect(),
            count,
            ..Files::default()
        };
        let say = |files: &Files, all: &[&Value]| {
            let all = all.iter().zip(["a", "b"]);
            let all = all.map(|(own, id)| session(id, QUIET, own));
            let hosts = [here(&all.collect::<Vec<_>>())];
            question_with(files, Fate::Delete, &hosts, false).text
        };
        let gone = "The conversation will be gone for good.";
        assert_eq!(say(&files(&[], 0), &[&chat]), gone);
        let goes = |what: &str| format!("{gone}\n\nWhat's in its folder goes with it: {what}.");
        assert_eq!(say(&files(&["a.txt"], 1), &[&chat]), goes("a.txt"));
        let some = files(&["a.txt", "b", "c", "d"], 9);
        assert_eq!(say(&some, &[&chat]), goes("a.txt, b, c and 6 more"));
        let stay = "Files in the project stay as they are.";
        assert_eq!(
            say(&files(&["a", "b"], 2), &[&moved]),
            goes("a and b").replacen("good.", &format!("good. {stay}"), 1)
        );
        let unsure = Files {
            is_unsure: true,
            ..Files::default()
        };
        let all = "Its folder goes with it, and everything in there.";
        assert_eq!(say(&unsure, &[&chat]), format!("{gone}\n\n{all}"));
        let both = "Their conversations will be gone for good. Files in projects stay as they are.\n\n\
                    What's in the folders of chats goes with them: a.";
        let known = files(&["a"], 1);
        assert_eq!(say(&known, &[&chat, &own]), both);
        // Whoever says yes to that agrees to all of it.
        let half = Files {
            is_unsure: true,
            ..known
        };
        let more = "So does everything in those on a device that hasn't answered.";
        assert_eq!(say(&half, &[&chat, &moved]), format!("{both} {more}"));
    }

    #[test]
    fn the_user_knows_what_is_gone_for_good() {
        let own = json!({});
        let copilot = |continued: bool| json!({ "import": { "from": "copilot", "client": "cli", "continued": continued } });
        let (copy, continued) = (copilot(false), copilot(true));
        let say = |fate, sessions: &[(u32, &Value)]| {
            let all = sessions.iter().zip(["a", "b", "c", "d"]);
            let all = all.map(|((status, own), id)| session(id, *status, own));
            let text = question(fate, &[here(&all.collect::<Vec<_>>())], false).text;
            text.split("\n\n").map(str::to_owned).collect::<Vec<_>>()
        };
        let delete = |sessions: &[(u32, &Value)]| say(Fate::Delete, sessions);
        let gone = "will be gone for good. Files that the agent has changed stay as they are.";
        let all_gone =
            "will be gone for good. Files that the agents have changed stay as they are.";
        assert_eq!(
            delete(&[(WORKS, &own)]),
            [
                &*format!("The conversation {gone}"),
                "It's still at work, and stops for that."
            ]
        );
        assert_eq!(
            delete(&[(ARCHIVED, &copy)]),
            ["It's from GitHub Copilot and stays there, but Sepulkit doesn't show it any more."]
        );
        let came = "What came from GitHub Copilot stays there. Everything since then";
        assert_eq!(delete(&[(QUIET, &continued)]), [format!("{came} {gone}")]);
        assert_eq!(
            delete(&[(QUIET, &copy), (QUIET, &copy)]),
            [
                "They're from GitHub Copilot and stay there, but Sepulkit doesn't show them any more."
            ]
        );
        let all = [(WORKS, &own), (ARCHIVED, &continued), (ARCHIVED, &copy)];
        assert_eq!(
            delete(&all),
            [
                &*format!("2 of their conversations {all_gone}"),
                "The other one is from GitHub Copilot and stays there, but Sepulkit doesn't show it any \
                 more.",
                "One of them is still at work, and stops for that.",
                "2 of them are in the archive.",
            ]
        );
        let server = json!({
            "id": "1", "kind": "server", "command": "serve", "startedAt": "2027-01-01T08:00:00Z",
        });
        let running = json!({ "background": [server] });
        assert_eq!(
            say(
                Fate::Archive,
                &[(WORKS, &own), (QUIET, &running), (QUIET, &own)]
            ),
            [
                "You'll find them in the archive, and can take them back from there.",
                "One of them is still at work, and only disappears from the list once it's done.",
                "Something still runs in the background of one of them, and ends with that.",
            ]
        );
        let all = [
            session("a", WORKS, &running),
            session(
                "b",
                ASKS,
                &json!({ "startedBy": { "session": "ahp-session:/a", "title": "" } }),
            ),
            session(
                "c",
                QUIET,
                &json!({ "startedBy": { "session": "ahp-session:/b", "title": "" } }),
            ),
            session("d", QUIET, &running),
        ];
        let host = [here(&all)];
        assert!(!question(Fate::Archive, &host, false).is_harmless);
        let about = |is_family| {
            let all = question(Fate::Delete, &host, is_family).all.into_iter();
            all.map(|it| (it.level, it.note.unwrap_or_default()))
                .collect::<Vec<_>>()
        };
        let notes = ["still at work", "waits for you", "", "something still runs"];
        let with = |levels: [usize; 4]| levels.into_iter().zip(notes).collect::<Vec<_>>();
        assert_eq!(about(true), with([0, 1, 2, 0]));
        assert_eq!(about(false), with([0; 4]));
    }
}
