//! One conversation: the desktop app's transcript, for a view that's on the other side.
//!
//! It never does anything itself. What it needs from the host comes out of [`Talk::take_wants`], and
//! what's different on the screen out of [`Talk::take_rows`].

use std::{
    collections::HashMap,
    mem::take,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use ahp_types::{commands::ResourceReadResult, common::Uri, state::ChatState};
use sepulkit_desktop::key::SessionKey;
use sepulkit_transcript::{
    contents::Read,
    document::{self, Content, Document, Key, Models, Older, Position},
    drawings::{Order, Painters},
    gallery::Source,
    guard::{self, Guard, Visible},
    parts::{Picture, Sheet},
    want::Want,
};

use crate::{
    message::{self, Change, Place, Ready, Seen},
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

/// Older turns are loaded when this many rows are left above the view.
const ROWS_LEFT: usize = 12;

/// No phone shows more rows than this at the same time.
const ON_SCREEN: usize = 40;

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

/// What Kotlin has to show.
#[derive(Debug, Default)]
pub struct Rows {
    /// Nothing was there before.
    pub is_new: bool,
    pub changes: Vec<Change>,
    pub place: Option<Place>,
}

pub struct Talk {
    pub key: SessionKey,
    pub chat: Uri,
    document: Document,
    names: Names,
    /// Whether the host has sent the chat.
    is_there: bool,
    /// Kotlin has all rows, and wants to hear what changes.
    is_shown: bool,
    changes: Vec<Change>,
    /// Where Kotlin should go.
    going: Option<Place>,
    /// Where the user was the last time, as long as that isn't loaded.
    looking_for: Option<Position>,
    /// Where the user is. Without a place, that's the end.
    place: Option<Position>,
    questions: HashMap<Key, Asked>,
    /// Where the images in the rows are, by what Kotlin calls them.
    images: HashMap<String, Source>,
    /// The same for the pictures that extensions have drawn. As long as they're in a row, they're
    /// there.
    pictures: HashMap<String, Weak<Picture>>,
    /// The extensions that draw something here.
    painters: Painters,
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
            looking_for: place.clone(),
            place,
            questions: HashMap::new(),
            images: HashMap::new(),
            pictures: HashMap::new(),
            painters: Painters::new(),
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
        }
    }

    /// Whether the host has sent the chat.
    pub fn is_there(&self) -> bool {
        self.is_there
    }

    /// Where the user is, to go back there later. Without a place, that's the end.
    pub fn place(&self) -> Option<&Position> {
        self.place.as_ref()
    }

    /// The host has sent the chat. If this has it already, only what's different counts.
    pub fn arrived(&mut self, document: Option<Document>, chat: &ChatState) {
        self.trouble = None;
        if self.is_there {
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
    pub fn set_around(&mut self, device: Option<&str>, is_view_only: bool, models: Models) {
        let changes = self.document.set_device(device);
        self.apply(&changes);
        let changes = self.document.set_view_only(is_view_only);
        self.apply(&changes);
        let changes = self.document.set_models(models);
        self.apply(&changes);
    }

    /// Kotlin has nothing of it any more, or it never had.
    pub fn show_from_start(&mut self) {
        self.is_shown = false;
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
        if let Some(chat) = chat
            && (is_over || self.news.take(now))
        {
            if !is_over && self.document.is_starting_again(chat) {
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
        let place = self.going.take();
        let changes = take(&mut self.changes);
        let has_news = is_new || !changes.is_empty() || place.is_some();
        has_news.then_some(Rows {
            is_new,
            changes,
            place,
        })
    }

    /// Brings the rows up to date, however soon that is after the last time.
    pub fn look(&mut self, chat: &ChatState) {
        self.since_restart = None;
        let start = Instant::now();
        let changes = self.document.update(chat);
        self.apply(&changes);
        self.news.set_pause(ROWS_PAUSE.max(start.elapsed() * SHARE));
    }

    /// The rows from `at` on that take the place of so many others.
    fn replace(&mut self, at: usize, remove: usize, count: usize) -> Change {
        let host = &self.key.host;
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
            rows::row(row, self.names.number(row.key), host)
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
        Some(Place { row, share })
    }

    /// Goes to where the user was the last time, as soon as that's loaded.
    fn look_for_place(&mut self) {
        let Some(position) = self.looking_for.take() else {
            return;
        };
        if let Some(place) = self.find(&position) {
            self.going = Some(place);
        } else if self.document.older_cursor().is_some() {
            self.looking_for = Some(position);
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
            self.looking_for = None;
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
        if row < ROWS_LEFT {
            self.load_older();
        }
        let place = match is_end {
            true => None,
            false => self.document.position(row, share),
        };
        let has_moved = self.place != place;
        self.place = place;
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

    /// Takes what the host has answered.
    pub fn loaded(&mut self, read: &Read, result: Result<ResourceReadResult, String>) {
        let changes = self.document.loaded(read, result);
        self.apply(&changes);
    }

    /// Something that the user wanted didn't work. If it worked, the chat says so by itself.
    pub fn failed(&mut self, want: &Want, problem: String) {
        let changes = match want {
            Want::LoadOlder { cursor } => {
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
    pub fn answer(&mut self, question: u32, ticket: u32, allow: bool, now: Instant) -> bool {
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
        self.decide(match allow {
            true => Want::Approve { turn, call },
            false => Want::Deny { turn, call },
        });
        true
    }
}
