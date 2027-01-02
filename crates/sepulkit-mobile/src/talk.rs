//! One conversation: the desktop app's transcript, for a view that's on the other side.
//!
//! It never does anything itself. What it needs from the host comes out of [`Talk::take_wants`], and
//! what's different on the screen out of [`Talk::take_rows`].

use std::{
    collections::HashMap,
    mem::{replace, take},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use ahp_types::{commands::ResourceReadResult, common::Uri, state::ChatState};
use sepulkit_desktop::{folder::Folder, key::SessionKey};
use sepulkit_link::changes::Undid;
use sepulkit_text::find::Words;
use sepulkit_transcript::{
    contents::Read,
    document::{self, Content, Document, Key, Mention, Models, Older, Position},
    drawings::{Order, Painters},
    gallery::Source,
    guard::{self, Guard, Visible},
    parts::{Picture, Sheet},
    select, undo,
    want::Want,
};

use crate::{
    message::{self, Answer, Change, Opened, Place, Ready, Scope, Seen},
    pace::Pace,
    parts, pictures, rows,
};

/// How often the rows can change on the screen. More often would only cost the battery something.
const ROWS_PAUSE: Duration = Duration::from_millis(50);

/// The same for everything around them.
const ABOUT_PAUSE: Duration = Duration::from_millis(100);

/// If an update takes long, they come less often: this many times as long. So there's always time for
/// everything else.
const SHARE: u32 = 4;

/// When a reply broke off, everything that's still true comes again, part by part. This is how long
/// that may take before it's shown.
const RESTART: Duration = Duration::from_millis(60);

/// How long the rows stay as they are while the turn that the user reads is loaded once more.
const LONGEST_LOAD: Duration = Duration::from_secs(10);

/// Older turns are loaded when this many rows are left above the view.
const ROWS_LEFT: usize = 12;

/// No phone shows more rows than this at the same time.
const ON_SCREEN: usize = 40;

/// Somebody who taps twice wants something once. Within this time after the host has answered, they can't know that the
/// button is the way back now, or what it has asked.
const TWICE: Duration = Duration::from_millis(500);

/// What the user has seen of a question counts for this long after its buttons were ready. It has to
/// be enough for a fingerprint.
const TICKET: Duration = Duration::from_secs(120);

/// The numbers under which Kotlin knows the rows.
#[derive(Default)]
pub(crate) struct Names {
    numbers: HashMap<Key, u32>,
    keys: Vec<Key>,
}

impl Names {
    pub fn number(&mut self, key: Key) -> u32 {
        *self.numbers.entry(key).or_insert_with(|| {
            self.keys.push(key);
            (self.keys.len() - 1) as u32
        })
    }

    fn key(&self, number: u32) -> Option<Key> {
        self.keys.get(number as usize).copied()
    }
}

/// Where the user wants to be.
enum Goal {
    /// Where they were the last time.
    Position(Position),
    /// What a search has found.
    Mention(Mention),
}

/// A question that waits for an answer, and what the user has seen of it.
#[derive(Default)]
struct Asked {
    guard: Guard<Key>,
    /// What was on the screen the last time.
    shown: Option<Shown>,
    /// Another one for each version of the question.
    version: u32,
    /// The version that the user has seen all of, and when its buttons began to count.
    ticket: Option<(u32, Instant)>,
    /// What Kotlin knows.
    told: Option<Ready>,
}

#[derive(Clone)]
struct Shown {
    buttons: Option<(f32, f32)>,
    rows: Vec<Visible<Key>>,
    is_watched: bool,
}

/// The host has sent the chat once more, but not the turn that the user reads.
#[derive(Default)]
struct Behind {
    /// What it's asked for, and until when the rows wait for that.
    asked: Option<(String, Instant)>,
}

/// What Kotlin has to show.
#[derive(Debug, Default)]
pub struct Rows {
    /// Nothing was there before.
    pub is_new: bool,
    pub changes: Vec<Change>,
    pub place: Option<Place>,
    pub opened: Option<Opened>,
}

pub struct Talk {
    pub key: SessionKey,
    pub chat: Uri,
    document: Document,
    names: Names,
    /// Whether the host has sent the chat, or it was here from the last time.
    is_there: bool,
    /// Kotlin has all rows, and wants to hear what changes.
    is_shown: bool,
    changes: Vec<Change>,
    /// Where Kotlin should go.
    going: Option<Place>,
    /// What the user has opened last, and whether Kotlin still has to bring that onto the screen. Until they
    /// go somewhere else, they also want to see what's loaded for it later.
    opened: Option<(Key, bool)>,
    /// Where the user should be, as long as that isn't loaded.
    looking_for: Option<Goal>,
    /// Until they come here again without having looked for something, these words are marked in this part.
    marked: Option<(Key, Words)>,
    /// Where the user is. Without a place, that's the end.
    place: Option<Position>,
    /// As long as this is there, the rows are older than what the host has sent.
    behind: Option<Behind>,
    /// The host has sent the chat once more. Somebody may have waited for older turns before that.
    asks_again: bool,
    questions: HashMap<Key, Asked>,
    /// When the host has answered the last time that somebody wanted to take something back.
    undone: Option<Instant>,
    /// Where the images in the rows are, by what Kotlin calls them.
    images: HashMap<String, Source>,
    /// The same for the pictures that extensions have drawn. As long as they're in a row, they're
    /// there.
    pictures: HashMap<String, Weak<Picture>>,
    /// The extensions that draw something here.
    painters: Painters,
    /// For what it counts if the user allows everything here.
    scope: Scope,
    /// The rows that were on the screen the last time.
    seen: Option<(Key, usize)>,
    wants: Vec<Want>,
    /// The chat has changed, but not the rows yet.
    news: Pace,
    since_restart: Option<Instant>,
    /// Something else about it has changed.
    pub about: Pace,
    /// What Kotlin knows about that.
    pub told: Option<message::Talk>,
    pub is_open: bool,
    /// The user has marked it as new, so it stays that until they open it again.
    pub stays_new: bool,
    /// The turn that the user has just stopped.
    pub stopping: Option<String>,
    /// Why there's nothing to see.
    pub trouble: Option<Trouble>,
    /// The host is asked for it.
    pub is_followed: bool,
    /// What the user doesn't want to read again.
    pub hidden: Vec<String>,
    /// They've just chosen this folder for it. Before the next prompt, they're asked whether they trust that.
    pub moved_to: Option<Folder>,
    /// The phone has saved it as it is.
    pub is_kept: bool,
    /// All that's here is from the last time. That's when it was, in milliseconds since 1970.
    pub since: Option<i64>,
    /// What goes on in the background that the user has just stopped.
    pub stopped: Vec<String>,
    /// What the user looks at there.
    pub output: Option<Output>,
}

/// What a command in the background prints.
pub struct Output {
    /// The ID of the command.
    pub of: String,
    /// When the user has opened it. It's another time for each time that they do.
    pub opened: Instant,
    /// In words for the user. `None` until it's here.
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// There's no such session any more.
    Gone,
    /// The host can't show it, for this reason. Maybe it can the next time.
    NotShown(String),
}

impl Talk {
    /// `place` is where the user was the last time, if that wasn't the end.
    pub fn new(key: SessionKey, chat: Uri, place: Option<Position>) -> Self {
        Self {
            key,
            chat,
            document: Document::default(),
            names: Names::default(),
            is_there: false,
            is_shown: false,
            changes: Vec::new(),
            going: None,
            opened: None,
            looking_for: place.clone().map(Goal::Position),
            marked: None,
            place,
            behind: None,
            asks_again: false,
            questions: HashMap::new(),
            undone: None,
            images: HashMap::new(),
            pictures: HashMap::new(),
            painters: Painters::new(),
            scope: Scope::default(),
            seen: None,
            wants: Vec::new(),
            news: Pace::new(ROWS_PAUSE),
            since_restart: None,
            about: Pace::new(ABOUT_PAUSE),
            told: None,
            is_open: false,
            stays_new: false,
            stopping: None,
            trouble: None,
            is_followed: false,
            hidden: Vec::new(),
            moved_to: None,
            is_kept: false,
            since: None,
            stopped: Vec::new(),
            output: None,
        }
    }

    /// Whether there's something to show.
    pub fn is_there(&self) -> bool {
        self.is_there
    }

    /// Whether it's the conversation with the agent, and not another chat of its session.
    pub fn is_main(&self) -> bool {
        self.chat == self.key.chat()
    }

    /// Where the user is, to go back there later. Without a place, that's the end.
    pub fn place(&self) -> Option<&Position> {
        self.place.as_ref()
    }

    /// The host has sent the chat. If this has it already, only what's different counts.
    pub fn arrived(&mut self, document: Option<Document>, chat: &ChatState) {
        self.trouble = None;
        self.since = None;
        if self.is_there {
            self.behind = Some(Behind::default());
            // If older turns were on their way, they may have got lost with the connection.
            let changes = self.document.older(Older::Waiting);
            self.apply(&changes);
            self.asks_again = true;
            return self.changed();
        }
        self.is_there = true;
        self.document = document.unwrap_or_else(|| Document::new(chat));
        // The button for that is beside the prompt.
        self.document.set_shows_stop(false);
        self.document.set_painters(Some(self.painters.clone()));
        self.changes.clear();
        self.is_shown = false;
        self.want_contents();
        self.look_for_place();
        self.changed();
    }

    /// Something has happened in the chat. While the agent writes, that's very often.
    pub fn changed(&mut self) {
        self.is_kept = false;
        self.news.note();
    }

    /// Which extensions draw blocks of code. What tools have for the user is there anyway.
    pub fn set_painters(&mut self, painters: Painters) {
        self.painters.clone_from(&painters);
        if self.is_there {
            let changes = self.document.set_painters(Some(painters));
            self.apply(&changes);
        }
    }

    /// Everything that every row depends on.
    pub fn set_around(
        &mut self,
        device: Option<&str>,
        is_view_only: bool,
        offers_all: bool,
        models: Models,
    ) {
        let changes = self.document.set_device(device);
        self.apply(&changes);
        let changes = self.document.set_view_only(is_view_only);
        self.apply(&changes);
        let changes = self.document.set_offers_all(offers_all);
        self.apply(&changes);
        let changes = self.document.set_models(models);
        self.apply(&changes);
    }

    /// What the button that allows everything says. If somebody has answered with it, they've read this.
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// The button that allows everything says for what. So that's something that the user has to read, too.
    pub fn set_scope(&mut self, scope: Scope) {
        if replace(&mut self.scope, scope) == scope {
            return;
        }
        let questions = self.document.questions().into_iter();
        let buttons = questions.map(|(_, rows)| document::Change {
            old: rows.end - 1..rows.end,
            new: 1,
        });
        self.apply(&buttons.collect::<Vec<_>>());
    }

    /// Kotlin has nothing of it any more, or it never had.
    pub fn show_from_start(&mut self) {
        self.is_shown = false;
        self.marked = None;
        self.changes.clear();
        self.questions.clear();
        if self.is_there {
            self.going = self.place.clone().and_then(|place| self.find(&place));
            self.news.note();
        }
    }

    /// When [`Self::take_rows`] has something.
    pub fn due(&self, now: Instant) -> Option<Instant> {
        if !self.is_there || !self.is_open {
            return None;
        }
        let is_waiting = !self.changes.is_empty() || self.going.is_some();
        let since = self.since_restart.map(|since| since + RESTART);
        since
            .or_else(|| self.news.due(now))
            .or(is_waiting.then_some(now))
            .or_else(|| self.waits_until())
    }

    /// Until when the rows stay as they are, because the turn that the user reads is on its way.
    fn waits_until(&self) -> Option<Instant> {
        Some(self.behind.as_ref()?.asked.as_ref()?.1)
    }

    /// Brings the rows up to date, and returns what Kotlin has to know about it. `chat` is what the
    /// host has now.
    pub fn take_rows(&mut self, chat: Option<&ChatState>, now: Instant) -> Option<Rows> {
        if !self.is_there || !self.is_open {
            return None;
        }
        let is_over = self
            .since_restart
            .is_some_and(|since| now >= since + RESTART);
        let is_late = self.waits_until().is_some_and(|until| now >= until);
        // Also without a chat, or this would be due forever.
        let is_due = self.news.take(now) || is_over || is_late;
        if chat.is_none() {
            (self.since_restart, self.behind) = (None, None);
        }
        if let Some(chat) = chat.filter(|_| is_due) {
            if !is_late && self.waits_for_older(chat, now) {
                self.since_restart = None;
            } else if !is_over && self.document.is_starting_again(chat) {
                self.since_restart = Some(now);
            } else {
                self.look(chat);
            }
        }
        let is_new = !self.is_shown;
        if is_new {
            self.is_shown = true;
            let count = self.document.rows().len();
            self.changes = vec![self.replace(0, 0, count)];
        }
        if is_new && self.going.is_none() && matches!(self.looking_for, Some(Goal::Mention(_))) {
            // As far as anybody knows, it's above everything that's there. Until then, the user sees that older
            // turns are on their way.
            self.going = self.document.rows().first().map(|row| Place {
                row: self.names.number(row.key),
                share: 0.0,
                is_found: false,
            });
        }
        let place = self.going.take();
        let changes = take(&mut self.changes);
        let has_news = is_new || !changes.is_empty() || place.is_some();
        has_news.then(|| Rows {
            is_new,
            changes,
            place,
            opened: self.take_opened(),
        })
    }

    fn take_opened(&mut self) -> Option<Opened> {
        let (key, is_news) = self.opened.as_mut()?;
        if !take(is_news) {
            return None;
        }
        let (row, last) = (*key, self.document.end_of_open(*key)?);
        let [row, last] = [row, last].map(|key| self.names.number(key));
        Some(Opened { row, last })
    }

    /// After a long break, the host sends only the newest turns. If the user is in an older one, that's
    /// asked for once more before the rows change. Otherwise, it would disappear under their eyes.
    fn waits_for_older(&mut self, chat: &ChatState, now: Instant) -> bool {
        let Some(behind) = &mut self.behind else {
            return false;
        };
        let is_there = self.place.as_ref().is_none_or(|place| place.is_in(chat));
        let Some(cursor) = chat.turns_next_cursor.as_ref().filter(|_| !is_there) else {
            self.behind = None;
            return false;
        };
        let is_asked = behind.asked.as_ref().is_some_and(|(it, _)| it == cursor);
        if !is_asked {
            behind.asked = Some((cursor.clone(), now + LONGEST_LOAD));
            let cursor = cursor.clone();
            self.wants.push(Want::LoadOlder { cursor });
        }
        true
    }

    /// Brings the rows up to date, however soon that is after the last time.
    pub fn look(&mut self, chat: &ChatState) {
        self.behind = None;
        self.since_restart = None;
        let start = Instant::now();
        let changes = self.document.update(chat);
        self.apply(&changes);
        self.news.set_pause(ROWS_PAUSE.max(start.elapsed() * SHARE));
        if take(&mut self.asks_again) && self.looking_for.is_none() {
            let first = self.seen.and_then(|(key, _)| self.document.find(key));
            if first.is_some_and(|row| row < ROWS_LEFT) {
                self.load_older();
            }
        }
    }

    /// The rows from `at` on that take the place of so many others.
    fn replace(&mut self, at: usize, remove: usize, count: usize) -> Change {
        let (host, marked) = (&self.key.host, self.marked.as_ref());
        let rows = self.document.rows()[at..at + count].iter();
        let rows = rows.map(|row| {
            for image in row.content.images().into_iter().flat_map(|(_, all)| all) {
                let id = pictures::id(host, &image.source);
                self.images.insert(id, image.source.clone());
            }
            if let Content::View(view) = &*row.content {
                let pictures = parts::pictures(view).into_iter();
                let pictures = pictures.map(|(id, picture)| (id, Arc::downgrade(&picture)));
                self.pictures.extend(pictures);
            }
            let mut made = rows::row(row, self.names.number(row.key), host);
            if let rows::Content::Choice { offers_all, .. } = &mut made.content {
                *offers_all = offers_all.map(|_| self.scope);
            }
            if let Some((_, words)) = marked.filter(|(key, _)| row.key.is_in_part_of(key)) {
                rows::mark(&mut made.content, words);
            }
            made
        });
        Change {
            at,
            remove,
            rows: rows.collect(),
        }
    }

    /// Where an image is that Kotlin wants to show.
    pub fn image(&self, id: &str) -> Option<&Source> {
        self.images.get(id)
    }

    /// The same for a picture that an extension has drawn.
    pub fn picture(&self, id: &str) -> Option<Arc<Picture>> {
        self.pictures.get(id)?.upgrade()
    }

    /// Something has changed in the document.
    fn apply(&mut self, changes: &[document::Change]) {
        if changes.is_empty() {
            return;
        }
        // Whoever has seen a question hasn't seen what's different in it now.
        let questions = self.document.questions();
        self.questions
            .retain(|key, _| questions.iter().any(|(question, _)| question == key));
        for (question, range) in questions {
            let Some(asked) = self.questions.get_mut(&question) else {
                continue;
            };
            for change in changes {
                let new = change.old.start..change.old.start + change.new;
                let is_in = new.start < range.end && range.start < new.end;
                // Rows can also be gone from it.
                let was_in = !change.old.is_empty()
                    && change.old.start < range.end
                    && range.start <= change.old.start;
                if is_in || was_in {
                    let new = new.start.max(range.start)..new.end.min(range.end).max(range.start);
                    let rows = self.document.rows()[new].iter();
                    asked.guard.change(rows.map(|row| row.key));
                    asked.version += 1;
                    asked.shown = None;
                }
            }
        }
        if self.is_shown {
            for change in changes {
                let change = self.replace(change.old.start, change.old.len(), change.new);
                self.changes.push(change);
            }
        }
        self.want_contents();
        self.look_for_place();
        self.want_drawings();
    }

    fn want_contents(&mut self) {
        let reads = self.document.take_wanted().into_iter();
        self.wants.extend(reads.map(Want::Read));
    }

    /// Asks for what extensions draw where the user is. Until somebody has said where that is, it's
    /// the end.
    fn want_drawings(&mut self) {
        let end = self.document.rows().len();
        let seen = self.seen.and_then(|(first, count)| {
            let first = self.document.find(first)?;
            Some(first..first + count)
        });
        let seen = seen.filter(|_| self.place.is_some());
        let seen = seen.unwrap_or(end.saturating_sub(ON_SCREEN)..end);
        self.wants
            .extend(self.document.see(seen).into_iter().map(Want::Draw));
    }

    /// What an extension has drawn, or why it hasn't.
    pub fn drawn(&mut self, order: &Order, sheet: Result<Sheet, String>) {
        let changes = self.document.drawn(order, sheet);
        self.apply(&changes);
    }

    /// What it needs from the host.
    pub fn take_wants(&mut self) -> Vec<Want> {
        take(&mut self.wants)
    }

    // Where the user is.

    fn find(&mut self, place: &Position) -> Option<Place> {
        let (row, share) = self.document.find_position(place)?;
        let key = self.document.rows().get(row)?.key;
        let row = self.names.number(key);
        Some(Place {
            row,
            share,
            is_found: false,
        })
    }

    /// The same for what a search has found. Opens what it's in, and marks the words.
    fn find_mention(&mut self, mention: &Mention) -> Option<Place> {
        let found = self.document.find_mention(mention)?;
        let mut opened = Vec::new();
        while let Some(changes) = self.document.uncover_mention(&found, &mut opened) {
            self.apply(&changes);
        }
        let (row, share) = self.document.place_of_mention(&found)?;
        let (hit, _) = found;
        self.marked = Some((hit.key, mention.words.clone()));
        self.make_again(hit.key);
        Some(Place {
            row: self.names.number(row),
            share,
            is_found: true,
        })
    }

    /// The rows in the same part as this one have to look different.
    fn make_again(&mut self, key: Key) {
        if !self.is_shown {
            return;
        }
        let rows = self.document.rows();
        let is_in = |row: &document::Row| row.key.is_in_part_of(&key);
        if let Some(first) = rows.iter().position(is_in) {
            let count = rows[first..].iter().take_while(|row| is_in(row)).count();
            let change = self.replace(first, count, count);
            self.changes.push(change);
        }
    }

    /// The user wants to see this. If its turn isn't loaded, older ones are until it's there.
    pub fn go_to(&mut self, mention: Mention) {
        self.place = Some(Position::start_of(&mention.turn));
        self.looking_for = Some(Goal::Mention(mention));
        self.going = None;
        if self.is_there {
            self.look_for_place();
            self.news.note();
        }
    }

    /// Goes to where the user should be, as soon as that's loaded.
    fn look_for_place(&mut self) {
        let Some(goal) = self.looking_for.take() else {
            return;
        };
        let place = match &goal {
            Goal::Position(position) => self.find(position),
            Goal::Mention(mention) => self.find_mention(mention),
        };
        if let Some(place) = place {
            self.going = Some(place);
        } else if self.document.older_cursor().is_some() {
            self.looking_for = Some(goal);
            self.load_older();
        } else {
            // The chat doesn't have this turn any more, so it's the end.
            self.place = None;
        }
    }

    /// What's on the screen, from the first row to the last. Returns whether the user is somewhere
    /// else than before.
    pub fn see(
        &mut self,
        (first, last): (u32, u32),
        share: f32,
        is_end: bool,
        is_moved: bool,
    ) -> bool {
        if is_moved {
            (self.looking_for, self.opened) = (None, None);
        }
        let find = |row| {
            let key = self.names.key(row)?;
            Some((key, self.document.find(key)?))
        };
        let last = find(last);
        let first = find(first).filter(|_| self.looking_for.is_none());
        let Some((key, row)) = first else {
            return false;
        };
        let count = last.map_or(0, |(_, last)| (last + 1).saturating_sub(row));
        self.seen = Some((key, count.max(1)));
        if row < ROWS_LEFT && self.behind.is_none() {
            self.load_older();
        }
        let place = match is_end {
            true => None,
            false => self.document.position(row, share),
        };
        let has_moved = self.place != place;
        self.place = place;
        if has_moved && self.behind.is_some() {
            // Maybe this turn is there already.
            self.changed();
        }
        self.want_drawings();
        has_moved
    }

    /// Asks for the turns before the first one, unless that's under way.
    pub fn load_older(&mut self) {
        let Some(cursor) = self.document.wants_older() else {
            return;
        };
        let cursor = cursor.to_owned();
        let changes = self.document.older(Older::Loading);
        self.wants.push(Want::LoadOlder { cursor });
        self.apply(&changes);
    }

    // What the user does.

    /// Opens or closes what a row stands for.
    pub fn toggle(&mut self, row: u32) {
        let key = self.names.key(row);
        if let Some(key) = key.filter(|key| self.document.find(*key).is_some()) {
            let changes = self.document.toggle(key);
            self.opened = Some((key, true));
            self.apply(&changes);
        }
    }

    /// Loads once more what a row is about.
    pub fn try_again(&mut self, row: u32) {
        let Some(key) = self.names.key(row) else {
            return;
        };
        let Some(index) = self.document.find(key) else {
            return;
        };
        if let Content::Older(_) = &*self.document.rows()[index].content {
            let changes = self.document.older(Older::Waiting);
            self.apply(&changes);
            return self.load_older();
        }
        let changes = self.document.try_again(key);
        self.apply(&changes);
    }

    /// See [`message::Order::Undo`].
    pub fn undo(&mut self, row: u32, answer: Option<bool>, now: Instant) {
        let Some(key) = self.names.key(row) else {
            return;
        };
        let changes = match answer {
            Some(false) => self.document.leave(key),
            _ if self.undone.is_some_and(|at| now < at + TWICE) => return,
            _ => {
                let (order, changes) = self.document.undo(key, answer == Some(true));
                self.wants.extend(order.map(Want::Undo));
                changes
            }
        };
        self.apply(&changes);
    }

    /// What has come of it.
    pub fn undone(&mut self, order: &undo::Order, answer: Result<Undid, String>, now: Instant) {
        self.undone = Some(now);
        let changes = self.document.undone(order, answer);
        self.apply(&changes);
    }

    /// What somebody wants to have from this row, see [`message::Order::Copy`]. `None` if that's nothing.
    pub fn copy(&self, row: u32) -> Option<String> {
        let index = self.document.find(self.names.key(row)?)?;
        let text = match &*self.document.rows()[index].content {
            Content::Footer(_) => select::whole_answer(&self.document, index),
            _ => select::whole_box(&self.document, index),
        };
        Some(text).filter(|text| !text.is_empty())
    }

    /// Takes what the host has answered.
    pub fn loaded(&mut self, read: &Read, result: Result<ResourceReadResult, String>) {
        let changes = self.document.loaded(read, result);
        if let Some((opened, is_news)) = &mut self.opened {
            *is_news |= self.document.is_in_open(*opened, &changes);
        }
        self.apply(&changes);
    }

    /// Something that the user wanted didn't work. If it worked, the chat says so by itself.
    pub fn failed(&mut self, want: &Want, problem: String) {
        let changes = match want {
            Want::LoadOlder { cursor } => {
                let asked = self.behind.as_ref().and_then(|it| it.asked.as_ref());
                if asked.is_some_and(|(asked, _)| asked == cursor) {
                    // Then it's better to show what's there.
                    self.behind = None;
                    return self.changed();
                }
                if self.document.older_cursor() != Some(cursor) {
                    return;
                }
                self.document.older(Older::Failed(problem))
            }
            Want::Read(read) => return self.loaded(read, Err(problem)),
            Want::Draw(order) => return self.drawn(order, Err(problem)),
            want => match want.wish() {
                Some((id, wish)) => self.document.sent(id, wish, Some(problem)),
                None => return,
            },
        };
        if let Want::Stop { .. } = want {
            // The user can try it once more.
            self.stopping = None;
            self.about.note();
        }
        self.apply(&changes);
    }

    /// Shows that this is on its way to the host.
    fn decide(&mut self, want: Want) {
        if let Some((id, wish)) = want.wish() {
            let changes = self.document.sent(id, wish, None);
            self.apply(&changes);
        }
        self.wants.push(want);
    }

    /// Stops the agent if it's working. Call [`Self::look`] before this, because it may just have
    /// started.
    pub fn stop(&mut self) {
        let last = self.document.rows().last().map(|row| row.content.clone());
        if let Some(Content::Working(working)) = last.as_deref()
            && !working.is_stopping
            && !working.is_view_only
        {
            let turn = working.turn.clone();
            self.stopping = Some(turn.clone());
            self.about.note();
            self.decide(Want::Stop { turn });
        }
    }

    pub fn resume(&mut self, turn: String) {
        self.decide(Want::Resume { turn });
    }

    // Questions.

    /// What the user can see of a question at the moment.
    pub fn watch(
        &mut self,
        question: u32,
        buttons: Option<(f32, f32)>,
        rows: &[Seen],
        is_watched: bool,
        now: Instant,
    ) {
        let Some(key) = self.names.key(question) else {
            return;
        };
        if !self.document.questions().iter().any(|(it, _)| *it == key) {
            return;
        }
        let rows = rows.iter().filter_map(|seen| {
            Some(Visible {
                row: self.names.key(seen.row)?,
                height: seen.height,
                space: seen.space,
                part: seen.start..seen.end,
            })
        });
        let shown = Shown {
            buttons,
            rows: rows.collect(),
            is_watched,
        };
        let asked = self.questions.entry(key).or_default();
        asked.guard.look_back(|_| false);
        if !is_watched {
            asked.guard.look_away();
        }
        asked.guard.look(
            shown.buttons,
            shown.rows.iter().cloned(),
            shown.is_watched,
            now,
        );
        asked.shown = Some(shown);
    }

    /// Whether the buttons of the questions count now. Returns what Kotlin doesn't know yet, and when
    /// to ask again.
    pub fn look_at_questions(&mut self, now: Instant) -> (Vec<(u32, Ready)>, Option<Instant>) {
        let mut news = Vec::new();
        let mut next: Option<Instant> = None;
        for (key, range) in self.document.questions() {
            let Some(asked) = self.questions.get_mut(&key) else {
                continue;
            };
            let Some(shown) = asked.shown.clone() else {
                continue;
            };
            let keys: Vec<Key> = self.document.rows()[range]
                .iter()
                .map(|row| row.key)
                .collect();
            let mut ready = asked.guard.ready(keys.iter().copied(), now);
            if ready == guard::Ready::Soon(Duration::ZERO) {
                // Nothing has changed since the last picture, so it's as if this were the next one.
                asked.guard.look_back(|_| false);
                let rows = shown.rows.iter().cloned();
                asked.guard.look(shown.buttons, rows, shown.is_watched, now);
                ready = asked.guard.ready(keys, now);
            }
            let ready = match ready {
                guard::Ready::Unseen => Ready::Unseen,
                guard::Ready::Soon(rest) => {
                    if shown.buttons.is_some() && shown.is_watched {
                        let then = now + rest;
                        next = Some(next.map_or(then, |next| next.min(then)));
                    }
                    Ready::Soon
                }
                guard::Ready::Now => {
                    asked.ticket = Some((asked.version, now));
                    Ready::Now {
                        ticket: asked.version,
                    }
                }
            };
            if asked.told != Some(ready) {
                asked.told = Some(ready);
                news.push((self.names.number(key), ready));
            }
        }
        (news, next)
    }

    /// The user has answered a question. Returns whether that counts: they have to have seen all of
    /// what it says now. Call [`Self::look`] before this.
    pub fn answer(&mut self, question: u32, ticket: u32, answer: Answer, now: Instant) -> bool {
        let Some(key) = self.names.key(question) else {
            return false;
        };
        let is_seen = self.questions.get(&key).is_some_and(|asked| {
            let is_known = asked.ticket.is_some_and(|(version, since)| {
                version == ticket && now.saturating_duration_since(since) < TICKET
            });
            is_known && asked.version == ticket
        });
        let index = self.document.find(key).filter(|_| is_seen);
        let content = index.map(|index| self.document.rows()[index].content.clone());
        let Some(Content::Choice(choice)) = content.as_deref() else {
            return false;
        };
        if !choice.is_open() {
            return false;
        }
        let (turn, call) = (choice.turn.clone(), choice.call.clone());
        self.decide(match answer {
            Answer::Allow => Want::Approve { turn, call },
            Answer::AllowAll => Want::ApproveAll { turn, call },
            Answer::Deny => Want::Deny { turn, call },
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use std::ops::RangeInclusive;

    use ahp_types::commands::ContentEncoding;
    use sepulkit_desktop::key::HostId;
    use serde_json::{Value, json};

    use super::*;

    /// Longer than any pause between two updates.
    const STEP: Duration = Duration::from_secs(1);

    /// What a host sends. If turns are missing, it says where they are.
    fn chat(turns: RangeInclusive<u32>) -> ChatState {
        let first = *turns.start();
        let turns = turns.map(|number| {
            let answer = format!("Answer {number}.");
            json!({
                "id": number.to_string(), "state": "complete",
                "message": { "text": "Go on", "origin": { "kind": "user" } },
                "responseParts": [{ "kind": "markdown", "id": "a", "content": answer }],
            })
        });
        let turns: Vec<_> = turns.collect();
        serde_json::from_value(json!({
            "resource": "ahp-chat:/a", "title": "Chat", "status": 1,
            "modifiedAt": "2026-06-10T12:00:00Z", "turns": turns,
            "turnsNextCursor": (first > 1).then(|| format!("before {first}")),
        }))
        .unwrap()
    }

    /// The user reads the third of 20 answers when the connection breaks. Then the host sends the
    /// last ones and a new one, and nothing has changed on the screen yet.
    fn after_a_break(start: Instant) -> (Talk, ChatState, Want) {
        let key = SessionKey::new(&HostId::here(), "ahp-session:/a");
        let mut talk = Talk::new(key, "ahp-chat:/a".into(), None);
        talk.is_open = true;
        let all = chat(1..=20);
        talk.arrived(None, &all);
        assert!(talk.take_rows(Some(&all), start).unwrap().is_new);
        let is_third = |row: &document::Row| {
            row.content
                .text()
                .is_some_and(|it| it.text() == "Answer 3.")
        };
        let row = talk.document.rows().iter().find(|row| is_third(row));
        let row = talk.names.number(row.unwrap().key);
        assert!(talk.see((row, row), 0.5, false, true));

        let fresh = chat(11..=21);
        talk.arrived(None, &fresh);
        assert!(talk.take_rows(Some(&fresh), start + STEP).is_none());
        let wants = talk.take_wants();
        let cursor = "before 11".to_owned();
        assert_eq!(wants, [Want::LoadOlder { cursor }]);
        (talk, fresh, wants[0].clone())
    }

    #[test]
    fn what_somebody_reads_stays_there_after_a_long_break() {
        let start = Instant::now();
        let (mut talk, _, _) = after_a_break(start);
        // It's still not in there.
        let more = chat(6..=21);
        talk.changed();
        assert!(talk.take_rows(Some(&more), start + STEP * 2).is_none());
        let cursor = "before 6".to_owned();
        assert_eq!(talk.take_wants(), [Want::LoadOlder { cursor }]);
        let all = chat(1..=21);
        talk.changed();
        let rows = talk.take_rows(Some(&all), start + STEP * 3).unwrap();
        assert!(rows.changes.iter().all(|change| change.remove == 0));
        assert!(rows.place.is_none());
        assert!(talk.take_wants().is_empty());
    }

    /// It's in a turn that the host hasn't sent at first. What's in the others isn't what they mean.
    #[test]
    fn whoever_has_found_something_gets_there_and_sees_it() {
        let start = Instant::now();
        let key = SessionKey::new(&HostId::here(), "ahp-session:/a");
        let mut talk = Talk::new(key, "ahp-chat:/a".into(), None);
        talk.is_open = true;
        talk.show_from_start();
        talk.go_to(Mention {
            turn: "3".into(),
            part: Some("a".into()),
            words: Words::new("answer").unwrap(),
        });
        let end = chat(11..=20);
        talk.arrived(None, &end);
        let rows = talk.take_rows(Some(&end), start).unwrap();
        let place = rows.place.unwrap();
        assert_eq!(
            (place.row, place.is_found),
            (rows.changes[0].rows[0].id, false)
        );
        let cursor = "before 11".to_owned();
        assert_eq!(talk.take_wants(), [Want::LoadOlder { cursor }]);
        // Where they are meanwhile isn't where they want to be.
        assert!(!talk.see((place.row, place.row), 0.0, false, false));

        let all = chat(1..=20);
        let marked = |rows: &Rows| -> Vec<(u32, String, Vec<u32>)> {
            let rows = rows.changes.iter().flat_map(|change| &change.rows);
            let texts = rows.filter_map(|row| match &row.content {
                rows::Content::Text { text, .. } | rows::Content::Prompt { text, .. } => {
                    Some((row.id, text.text.clone(), text.styles.clone()))
                }
                _ => None,
            });
            texts.filter(|(.., styles)| !styles.is_empty()).collect()
        };
        talk.changed();
        let rows = talk.take_rows(Some(&all), start + STEP).unwrap();
        let place = rows.place.unwrap();
        assert!(place.is_found && talk.take_wants().is_empty());
        let mark = vec![0, 6, rows::looks::FOUND];
        assert_eq!(marked(&rows), [(place.row, "Answer 3.".into(), mark)]);
        assert!(talk.see((place.row, place.row), 0.5, false, false));

        // Once they come back for something else, it's like any other text. But they're still in this place.
        talk.show_from_start();
        let rows = talk.take_rows(Some(&all), start + STEP * 2).unwrap();
        assert_eq!(marked(&rows), []);
        let again = rows.place.unwrap();
        assert_eq!((again.row, again.is_found), (place.row, false));
        // It can also be in a conversation that's still here.
        talk.show_from_start();
        talk.go_to(Mention {
            turn: "20".into(),
            part: None,
            words: Words::new("go on").unwrap(),
        });
        let rows = talk.take_rows(Some(&all), start + STEP * 3).unwrap();
        let [(row, text, _)] = &marked(&rows)[..] else {
            panic!("{rows:?}");
        };
        assert_eq!((&**text, *row), ("Go on", rows.place.unwrap().row));
    }

    /// Somebody deletes it at the computer, right after something has happened in it.
    #[test]
    fn nothing_is_due_in_a_chat_that_is_gone() {
        let start = Instant::now();
        let (mut talk, _, _) = after_a_break(start);
        talk.changed();
        assert!(talk.take_rows(None, start + STEP * 2).is_none());
        let next = talk.due(start + STEP * 2);
        assert!(next.is_none_or(|next| next > start + STEP * 2), "{next:?}");
    }

    /// Somebody has read that it's only for this session. That's no yes to every night from now on.
    #[test]
    fn a_yes_to_everything_counts_for_what_the_button_says() {
        let at = "2026-06-10T12:00:00Z";
        let call = json!({
            "status": "pending-confirmation", "toolCallId": "1", "toolName": "shell",
            "displayName": "shell", "invocationMessage": "Run x", "confirmationTitle": "Why",
            "toolInput": json!({ "command": "x" }).to_string(),
        });
        let chat: ChatState = serde_json::from_value(json!({
            "resource": "ahp-chat:/a", "title": "Chat", "status": 1, "modifiedAt": at, "turns": [],
            "activeTurn": {
                "id": "t", "startedAt": at,
                "message": { "text": "Go", "origin": { "kind": "user" } },
                "responseParts": [{ "kind": "toolCall", "toolCall": call }],
            },
        }))
        .unwrap();
        let key = SessionKey::new(&HostId::here(), "ahp-session:/a");
        let mut talk = Talk::new(key, "ahp-chat:/a".into(), None);
        talk.is_open = true;
        talk.arrived(None, &chat);
        talk.set_around(None, false, true, Models::new());
        let start = Instant::now();
        let says = |rows: &[rows::Row]| {
            rows.iter().find_map(|row| match row.content {
                rows::Content::Choice { offers_all, .. } => offers_all,
                _ => None,
            })
        };
        let rows = talk.take_rows(Some(&chat), start).unwrap().changes;
        let rows = rows.into_iter().flat_map(|change| change.rows);
        let rows: Vec<_> = rows.filter(|row| row.is_asked).collect();
        assert_eq!(says(&rows), Some(Scope::Session));
        let button = rows.last().unwrap().id;
        let seen: Vec<_> = rows
            .iter()
            .map(|row| Seen {
                row: row.id,
                height: 40.0,
                space: 0.0,
                start: 0.0,
                end: 40.0,
            })
            .collect();
        let read = |talk: &mut Talk, now: Instant| {
            talk.watch(button, Some((0.0, 0.0)), &seen, true, now);
            match talk.look_at_questions(now + STEP).0[..] {
                [(_, Ready::Now { ticket })] => ticket,
                ref ready => panic!("{ready:?}"),
            }
        };
        let ticket = read(&mut talk, start);

        let now = start + STEP;
        talk.set_scope(Scope::AllRuns);
        assert!(!talk.answer(button, ticket, Answer::AllowAll, now));
        let changes = talk.take_rows(Some(&chat), now).unwrap().changes;
        let [change] = &changes[..] else {
            panic!("{changes:?}");
        };
        assert_eq!(says(&change.rows), Some(Scope::AllRuns));
        let ticket = read(&mut talk, now);
        assert!(talk.answer(button, ticket, Answer::AllowAll, now + STEP));
        let wants = talk.take_wants();
        assert!(
            matches!(wants[..], [Want::ApproveAll { .. }]),
            "{} of them",
            wants.len()
        );
    }

    /// A turn that has changed something, and the number of the row that says so.
    fn with_changes(start: Instant) -> (Talk, ChatState, u32) {
        let mut chat = chat(1..=1);
        let note = json!({
            "kind": "systemNotification", "content": "2 files changed",
            "_meta": { "sepulkit": { "kind": "changes", "title": "2 files changed", "list": "x:/1" } },
        });
        let parts = &mut chat.turns[0].response_parts;
        parts.push(serde_json::from_value(note).unwrap());
        let key = SessionKey::new(&HostId::here(), "ahp-session:/a");
        let mut talk = Talk::new(key, "ahp-chat:/a".into(), None);
        talk.is_open = true;
        talk.arrived(None, &chat);
        let rows = talk.take_rows(Some(&chat), start).unwrap();
        assert_eq!(rows.opened, None);
        let rows = &rows.changes[0].rows;
        let line = rows
            .iter()
            .find(|row| matches!(row.content, rows::Content::Line { .. }));
        let line = line.unwrap().id;
        (talk, chat, line)
    }

    fn list(files: &Value) -> ResourceReadResult {
        ResourceReadResult {
            data: json!({ "files": files }).to_string(),
            encoding: ContentEncoding::Utf8,
            content_type: None,
            size: None,
        }
    }

    /// As soon as the host has done it, the button is the way back.
    #[test]
    fn the_second_tap_of_two_does_not_put_it_back() {
        let start = Instant::now();
        let (mut talk, _, line) = with_changes(start);
        talk.toggle(line);
        let wants = talk.take_wants();
        let [Want::Read(read)] = &wants[..] else {
            panic!("nobody wants the list");
        };
        let files = json!([{ "name": "a.png", "canUndo": true }]);
        talk.loaded(read, Ok(list(&files)));
        let last = |talk: &mut Talk| {
            let mut last = talk.document.rows().iter().rev();
            let last =
                last.find(|row| matches!(&*row.content, Content::Line(_) | Content::Detail(_)));
            talk.names.number(last.unwrap().key)
        };
        let file = last(&mut talk);
        talk.toggle(file);
        let button = last(&mut talk);
        assert_ne!(button, file);

        talk.undo(button, None, start);
        let wants = talk.take_wants();
        let [Want::Undo(order)] = &wants[..] else {
            panic!("nobody wants to take it back");
        };
        let done = Undid::Done {
            text: "Took back everything.".into(),
            list: None,
        };
        talk.undone(order, Ok(done), start + STEP);
        talk.undo(button, None, start + STEP + TWICE / 2);
        assert!(talk.take_wants().is_empty());
        talk.undo(button, None, start + STEP + TWICE);
        assert!(matches!(talk.take_wants()[..], [Want::Undo(_)]));
    }

    /// What has come of a turn is usually the last line on the screen, and its list is loaded later.
    #[test]
    fn what_somebody_has_opened_should_be_on_the_screen() {
        let start = Instant::now();
        let (mut talk, chat, line) = with_changes(start);
        let opened = |talk: &mut Talk| {
            let rows = talk.take_rows(Some(&chat), start).unwrap();
            rows.opened.map(|opened| {
                assert_eq!(opened.row, line);
                let key = talk.names.key(opened.last).unwrap();
                let index = talk.document.find(key).unwrap();
                talk.document.rows()[index]
                    .content
                    .text()
                    .unwrap()
                    .text()
                    .to_owned()
            })
        };
        talk.toggle(line);
        assert_eq!(opened(&mut talk).as_deref(), Some("Loading…"));
        let [Want::Read(read)] = &talk.take_wants()[..] else {
            panic!("nobody wants the list");
        };
        let files = json!([{ "name": "a.rs" }, { "name": "b.rs" }]);
        talk.loaded(read, Ok(list(&files)));
        assert_eq!(opened(&mut talk).as_deref(), Some("b.rs"));

        // Nobody wants to be brought back from where they've gone, or by something else that arrives.
        talk.toggle(line);
        assert_eq!(opened(&mut talk), None);
        talk.toggle(line);
        assert_eq!(opened(&mut talk).as_deref(), Some("b.rs"));
        let other = Read::whole("x:/2", None);
        talk.loaded(&other, Ok(list(&files)));
        assert!(!talk.opened.unwrap().1);
        talk.toggle(line);
        talk.toggle(line);
        assert!(talk.see((line, line), 0.0, false, true));
        assert_eq!(opened(&mut talk), None);
    }

    /// Everything else would be worse: then nothing new would ever come.
    #[test]
    fn nobody_waits_forever_for_what_they_have_read() {
        let start = Instant::now();
        let has_changed = |talk: &mut Talk, chat: &ChatState, now: Instant| {
            let rows = talk.take_rows(Some(chat), now);
            rows.is_some_and(|rows| rows.changes.iter().any(|change| change.remove > 0))
        };
        // The host can't send it.
        let (mut talk, fresh, want) = after_a_break(start);
        talk.failed(&want, "No.".into());
        assert!(has_changed(&mut talk, &fresh, start + STEP * 2));

        // It doesn't answer.
        let (mut talk, fresh, _) = after_a_break(start);
        let late = start + STEP + LONGEST_LOAD;
        assert_eq!(talk.due(start + STEP), Some(late));
        assert!(has_changed(&mut talk, &fresh, late));
        assert_eq!(talk.due(late), None);

        // The user has gone to the end.
        let (mut talk, fresh, _) = after_a_break(start);
        let last = talk.document.rows().last().unwrap().key;
        let last = talk.names.number(last);
        assert!(talk.see((last, last), 0.0, true, true));
        assert!(has_changed(&mut talk, &fresh, start + STEP * 2));
    }
}
