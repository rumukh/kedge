//! Looking for a text in all of the chat, also in turns that aren't loaded yet.
//!
//! What's on the screen is marked at once. Everything else takes the longer, the longer the chat is, so
//! it's work for other threads, see [`Index`].

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    ops::Range,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use ahp_types::commands::ResourceReadResult;
use gpui_kit::*;
use sepulkit_link::memory;

use super::Transcript;
use crate::{
    contents::Read,
    document::{Content, Key, Position, Row},
    find::{Found, Hit, Index, Query, Search},
    select::{Place, Selected, Selection, Unit, length, texts},
    want::Want,
};

/// How often it looks at a chat in which something happens.
const PACE: Duration = Duration::from_millis(250);

/// How long it reads before it shows what it has found so far.
const ROUND: Duration = Duration::from_millis(100);

/// How many turns it copies for that. For thousands of them, the window would have to wait.
const MOST_TURNS: usize = 200;

/// If there's no answer within this time, the user gets to know that it's still looking.
const PATIENCE: Duration = Duration::from_millis(200);

/// How many large contents it reads at the same time. The host has other work to do, too.
const AT_ONCE: usize = 6;

/// How much it reads of them, in bytes, and how much from another device.
const MOST_CONTENTS: usize = 48 << 20;
const MOST_FROM_FAR: usize = 8 << 20;

/// How many places are marked in a row. It's only more if somebody looks for a single letter.
const MOST_MARKS: usize = 200;

/// Nobody looks for a text with more bytes than this.
const LONGEST_SELECTED: usize = 200;

/// Something can be above the first and the last lines of the view, such as the field for the search.
const COVERED: f32 = 3.0;

/// How a search is going.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// The number of the hit that the user is at, from 1 on. It's 0 as long as they aren't where they
    /// want to be.
    pub number: usize,
    pub count: usize,
    /// There are even more of them.
    pub is_cut: bool,
    /// Not everything has been read yet.
    pub is_looking: bool,
    /// Some of what's in calls won't be read, because there's too much of it, or because it couldn't be
    /// loaded.
    pub is_partial: bool,
    /// Why older turns couldn't be loaded.
    pub problem: Option<String>,
}

/// [`Transcript::found`] says something else now.
pub struct Progressed;

impl EventEmitter<Progressed> for Transcript {}

pub(super) struct Finding {
    search: Search,
    /// Another thread has it while there's a job.
    index: Option<Index>,
    job: Option<Task<()>>,
    /// Nobody needs the result of the job any more.
    is_over: Arc<AtomicBool>,
    /// Something has happened since the last job was started.
    is_stale: bool,
    later: Option<Task<()>>,
    /// Everything was read once from this place on: the cursor for the turns before that.
    is_read: bool,
    cursor: Option<String>,
    /// Large contents that could have something, those that are on their way, and those that have
    /// arrived.
    wanted: VecDeque<Read>,
    asked: HashSet<Read>,
    arrived: Vec<(Read, ResourceReadResult)>,
    /// How many bytes that was.
    size: usize,
    /// Some of them won't be read.
    is_partial: bool,
    shown: Progress,
    impatience: Option<Task<()>>,
    /// Where the user was before.
    start: Option<Position>,
    /// [`Transcript::moves`] when it has gone to a hit the last time, or when the user has typed
    /// something. If that's different, the user has gone somewhere else.
    moves: usize,
    /// The view has moved.
    has_moved: bool,
    /// There's a hit now, but the view hasn't gone there.
    is_waiting: bool,
    /// The view has gone to the current hit, but its row isn't there yet.
    is_late: bool,
    /// What's only open because of the current hit.
    opened: Vec<Key>,
    /// Nobody knows yet whether the current hit is really visible.
    is_unsure: bool,
    marks: Marks,
}

pub(super) type Ranges = Rc<[Range<usize>]>;

/// What's marked in the rows on the screen.
#[derive(Default)]
pub(super) struct Marks(RefCell<HashMap<Key, (Arc<Content>, Ranges)>>);

impl Marks {
    /// `find` only gets to work if the row is new or different.
    pub fn of(&self, row: &Row, find: impl FnOnce() -> Vec<Range<usize>>) -> Ranges {
        let mut marks = self.0.borrow_mut();
        let known = marks.get(&row.key);
        let known = known.filter(|(content, _)| Arc::ptr_eq(content, &row.content));
        if let Some((_, ranges)) = known {
            return ranges.clone();
        }
        let ranges: Ranges = find().into();
        marks.insert(row.key, (row.content.clone(), ranges.clone()));
        ranges
    }

    /// Only these rows are still on the screen.
    pub fn keep(&self, is_there: impl Fn(Key) -> bool) {
        self.0.borrow_mut().retain(|key, _| is_there(*key));
    }
}

impl Drop for Finding {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::Relaxed);
    }
}

impl Finding {
    fn new() -> Self {
        Self {
            search: Search::default(),
            index: Some(Index::default()),
            job: None,
            is_over: Arc::default(),
            is_stale: false,
            later: None,
            is_read: false,
            cursor: None,
            wanted: VecDeque::new(),
            asked: HashSet::new(),
            arrived: Vec::new(),
            size: 0,
            is_partial: false,
            shown: Progress::default(),
            impatience: None,
            start: None,
            moves: 0,
            has_moved: false,
            is_waiting: false,
            is_late: false,
            opened: Vec::new(),
            is_unsure: false,
            marks: Marks::default(),
        }
    }

    /// What has to be marked in a row, and the current hit if it's in there.
    pub fn marks(&self, row: &Row) -> (Ranges, Option<Range<usize>>) {
        let Some(query) = self.search.query() else {
            return Default::default();
        };
        let find = || query.places(&row.content, MOST_MARKS);
        let ranges = self.marks.of(row, find);
        let current = self.search.current().filter(|hit| hit.key == row.key);
        let current = current.filter(|hit| query.is_at(&row.content, &hit.at));
        (ranges, current.map(|hit| hit.at.clone()))
    }

    #[cfg(test)]
    pub fn is_idle(&self) -> bool {
        self.job.is_none() && self.later.is_none() && self.impatience.is_none()
    }

    /// Only these rows are still on the screen.
    pub fn keep(&self, is_there: impl Fn(Key) -> bool) {
        self.marks.keep(is_there);
    }

    /// For a long chat, freeing it takes a while.
    pub fn take_index(&mut self) -> Option<Index> {
        self.index.take()
    }
}

/// Where a search starts.
#[derive(Clone, Copy)]
enum Start {
    /// With what's visible.
    Here,
    /// With what's selected at this place.
    At((Key, usize)),
    /// With the next hit after that, or with the one before. If nothing is selected, it's what's visible.
    Beyond(Option<(Key, usize)>, bool),
}

impl Transcript {
    /// Looks for a text everywhere in the chat, from what's visible on, and goes to the first hit. Call
    /// this again whenever the user has changed the text. What was found is marked until
    /// [`Self::end_finding`].
    pub fn find(&mut self, text: &str, cx: &mut Context<Self>) {
        self.find_from(Start::Here, text, cx);
    }

    /// Looks for what's selected if that's visible and in one line, or else for what has led the user here, see
    /// [`Self::go_to_mention`]. Returns the text.
    pub fn find_selected(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let (row, place, text) = self.selected_line().or_else(|| self.mentioned_word())?;
        self.scroll.find(row)?;
        self.find_from(Start::At(place), &text, cx);
        Some(text)
    }

    /// Looks for the text of the last search again, and goes on from the hit where the user was: to the
    /// next one, or to the one before.
    pub fn find_again(&mut self, text: &str, is_next: bool, cx: &mut Context<Self>) {
        let place = self.selected_line().filter(|(row, _, selected)| {
            let is_hit = Query::new(selected) == Query::new(text);
            is_hit || self.scroll.find(*row).is_some()
        });
        let place = place.map(|(_, place, _)| place);
        let start = match (place, is_next) {
            (None, true) => Start::Here,
            (place, is_next) => Start::Beyond(place, is_next),
        };
        self.find_from(start, text, cx);
    }

    /// The user begins with another text. That's looked for from what's visible now, and not from where
    /// they were before the last one.
    pub fn find_from_here(&mut self) {
        let place = self.first_place();
        if let Some(finding) = &mut self.finding {
            finding.search.start_at(place);
            finding.has_moved = false;
        }
    }

    /// The first place that's visible.
    fn first_place(&self) -> Option<(Key, usize)> {
        let place = self.shared.texts.nearest(self.bounds.origin)?;
        Some((place.key, place.at))
    }

    fn find_from(&mut self, start: Start, text: &str, cx: &mut Context<Self>) {
        let (position, moves) = (self.position(), self.scroll.moves());
        let first = self.first_place();
        self.mentioned = None;
        let finding = &mut self.finding;
        let finding = finding.get_or_insert_with(|| Box::new(Finding::new()));
        let had_query = finding.search.query().is_some();
        let is_here = matches!(start, Start::Here);
        if !finding.search.set_text(text) {
            if is_here {
                return;
            }
            finding.search.start_again();
        }
        let selected = match start {
            Start::At(place) | Start::Beyond(Some(place), _) => Some(place),
            Start::Here | Start::Beyond(None, _) => None,
        };
        if selected.is_some() {
            // It's marked now. At the end, the hit where the user is then gets selected.
            self.selection = None;
        }
        finding.is_over.store(true, Ordering::Relaxed);
        finding.is_read = false;
        finding.is_waiting = false;
        finding.marks = Marks::default();
        if !had_query || finding.moves != moves || !is_here {
            // It goes on from where the user is now.
            finding.search.start_at(selected.or(first));
            if let Start::Beyond(_, is_next) = start {
                finding.search.leave_start(is_next);
            }
            finding.has_moved = false;
        }
        if !finding.has_moved {
            finding.start = position;
        }
        finding.moves = moves;
        if finding.search.query().is_none() {
            // Wherever the last text has led them, that's where they are now.
            finding.has_moved = false;
            self.tell_progress(cx);
        } else if finding.impatience.is_none() {
            finding.impatience = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PATIENCE).await;
                let _ = this.update(cx, Self::tell_progress);
            }));
        }
        self.look_through(cx);
        self.load_for_search(cx);
        self.selection_changed(cx);
    }

    /// Goes to the next hit, or to the one before.
    pub fn find_next(&mut self, is_next: bool, cx: &mut Context<Self>) {
        let moves = self.scroll.moves();
        let Some(finding) = &mut self.finding else {
            return;
        };
        // Whoever hasn't seen this one yet doesn't want to go on from there.
        let is_waiting = std::mem::take(&mut finding.is_waiting);
        if is_waiting || finding.search.step(is_next) {
            self.go_to_hit(cx);
            self.tell_progress(cx);
            if let Some(finding) = &mut self.finding {
                // They wanted to go there.
                finding.has_moved = false;
            }
        } else {
            // As soon as there's a hit, this leads there.
            finding.moves = moves;
            if finding.search.count().is_some() {
                self.tell_progress(cx);
            }
        }
        self.try_older_again(cx);
    }

    /// What's selected if somebody could look for that: the number of its row, where it starts, and the
    /// text.
    fn selected_line(&self) -> Option<(usize, (Key, usize), String)> {
        let Selected { start, end } = self.selected?;
        let (index, at) = start;
        if index != end.0 {
            return None;
        }
        let row = &self.document.rows()[index];
        let texts = texts(&row.content);
        let (from, text) = texts.iter().rfind(|(from, _)| *from <= at)?;
        let text = text.text().get(at - from..end.1 - from)?;
        let is_short = text.len() <= LONGEST_SELECTED && !text.contains('\n');
        let text = text.trim();
        let is_it = is_short && !text.is_empty();
        is_it.then(|| (index, (row.key, at), text.to_owned()))
    }

    /// How the search is going, if there's one.
    pub fn found(&self) -> Option<&Progress> {
        let finding = self.finding.as_ref()?;
        finding.search.query().map(|_| &finding.shown)
    }

    /// Nothing is marked any more. The user stays at the current hit, and that's selected. If nothing
    /// was found, they're where they were before.
    pub fn end_finding(&mut self, cx: &mut Context<Self>) {
        if self.is_led_astray() {
            self.go_back(cx);
        }
        let Some(mut finding) = self.finding.take() else {
            return;
        };
        self.document.forget_copies();
        if let Some(hit) = finding.search.current()
            && finding.moves == self.scroll.moves()
        {
            self.select_hit(hit);
        }
        memory::free(finding.take_index());
        self.selection_changed(cx);
    }

    fn select_hit(&mut self, hit: &Hit) {
        let Some(row) = self.document.find(hit.key) else {
            return;
        };
        let row = &self.document.rows()[row];
        let (start, end) = (Place::new(row, hit.at.start), Place::new(row, hit.at.end));
        self.selection = Selection::new(&self.document, start, Unit::Character);
        if let Some(selection) = &mut self.selection {
            selection.extend(end);
        }
    }

    /// Whether the hits of another text have led the user to a place where there's nothing for them.
    fn is_led_astray(&self) -> bool {
        self.finding.as_ref().is_some_and(|finding| {
            let is_here = finding.moves == self.scroll.moves();
            is_here && finding.has_moved && finding.search.current().is_none()
        })
    }

    /// Goes back to where the user was before that.
    fn go_back(&mut self, cx: &mut Context<Self>) {
        let Some(finding) = &mut self.finding else {
            return;
        };
        let start = finding.start.clone();
        let mut opened = std::mem::take(&mut finding.opened);
        while let Some(changes) = self.document.cover(&mut opened) {
            self.apply(&changes, cx);
        }
        match start {
            Some(position) => self.go_to(position, cx),
            None => self.go_to_end(cx),
        }
        let moves = self.scroll.moves();
        if let Some(finding) = &mut self.finding {
            finding.has_moved = false;
            finding.moves = moves;
        }
    }

    /// Something has happened in the chat.
    pub(super) fn look_through_soon(&mut self, cx: &mut Context<Self>) {
        let Some(finding) = &mut self.finding else {
            return;
        };
        finding.is_stale = true;
        if finding.job.is_none() && finding.later.is_none() {
            finding.later = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PACE).await;
                let _ = this.update(cx, |this, cx| this.look_through(cx));
            }));
        }
    }

    /// Looks for the text in everything that's loaded, on another thread.
    fn look_through(&mut self, cx: &mut Context<Self>) {
        let Some(finding) = &mut self.finding else {
            return;
        };
        finding.later = None;
        let Some(query) = finding.search.query().cloned() else {
            return;
        };
        let Some(mut index) = finding.index.take() else {
            // It comes again when the job is done.
            finding.is_stale = true;
            return;
        };
        let cursor = self.document.older_cursor();
        if finding.cursor.as_deref() != cursor {
            finding.cursor = cursor.map(str::to_owned);
            finding.is_read = false;
        }
        let arrived = std::mem::take(&mut finding.arrived);
        finding.is_read &= arrived.is_empty();
        let copies = self.document.copies(MOST_TURNS);
        let has_more = copies.has_more;
        let from = finding.search.from();
        finding.is_stale = false;
        finding.is_over = Arc::default();
        let is_over = finding.is_over.clone();
        let job = cx.background_spawn(async move {
            let start = Instant::now();
            let is_over = || is_over.load(Ordering::Relaxed);
            index.take(copies);
            for (read, result) in arrived {
                index.loaded(&read, result);
            }
            let is_done = index.work(|| is_over() || start.elapsed() > ROUND);
            let found = index.find(&query, from, is_over);
            (index, query, found, is_done && !has_more)
        });
        finding.job = Some(cx.spawn(async move |this, cx| {
            let (index, query, found, is_done) = job.await;
            let _ = this.update(cx, |this, cx| {
                this.looked_through(index, &query, found, is_done, cx);
            });
        }));
    }

    /// Asks for the next contents that nobody has read yet.
    fn load_contents(&mut self, cx: &mut Context<Self>) {
        let most = match self.document.is_far() {
            true => MOST_FROM_FAR,
            false => MOST_CONTENTS,
        };
        let Some(finding) = &mut self.finding else {
            return;
        };
        if finding.size >= most && !finding.wanted.is_empty() {
            finding.wanted.clear();
            finding.is_partial = true;
        }
        while finding.asked.len() < AT_ONCE
            && let Some(read) = finding.wanted.pop_front()
        {
            if finding.asked.insert(read.clone()) {
                cx.emit(Want::ReadForSearch(read));
            }
        }
    }

    /// A content has been loaded, see [`Want::ReadForSearch`].
    pub fn read_for_search(
        &mut self,
        read: &Read,
        result: Result<ResourceReadResult, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(finding) = &mut self.finding else {
            return;
        };
        // The user may have closed the search in the meantime, and started another one.
        if !finding.asked.remove(read) {
            return;
        }
        match result {
            Ok(result) => {
                finding.size += result.data.len();
                finding.arrived.push((read.clone(), result));
            }
            Err(_) => finding.is_partial = true,
        }
        self.load_contents(cx);
        self.look_through_soon(cx);
    }

    fn looked_through(
        &mut self,
        mut index: Index,
        query: &Query,
        found: Option<Found>,
        is_done: bool,
        cx: &mut Context<Self>,
    ) {
        let moves = self.scroll.moves();
        let Some(finding) = &mut self.finding else {
            return;
        };
        finding.wanted.extend(index.take_wanted());
        finding.index = Some(index);
        finding.job = None;
        // The user may have typed something else in the meantime, so that nobody has finished this.
        let found = found.filter(|_| finding.search.query() == Some(query));
        let is_same = found.is_some();
        finding.is_read |= is_done && is_same;
        self.load_contents(cx);
        let is_looking = self.is_looking();
        let Some(finding) = &mut self.finding else {
            return;
        };
        let is_led = found.is_some_and(|found| finding.search.take(query, found, is_looking));
        // Whoever has gone somewhere else since then stays there.
        let is_here = finding.moves == moves;
        finding.is_waiting |= is_led && !is_here;
        if is_led && is_here {
            self.go_to_hit(cx);
        }
        if !is_same || !is_done {
            self.look_through(cx);
        } else if self.finding.as_ref().is_some_and(|it| it.is_stale) {
            self.look_through_soon(cx);
        }
        if is_same {
            self.tell_progress(cx);
            let is_over = self.found().is_some_and(|progress| !progress.is_looking);
            if is_over && self.is_led_astray() {
                self.go_back(cx);
            }
        }
    }

    /// Whether there can still be more hits.
    fn is_looking(&self) -> bool {
        let cursor = self.document.older_cursor();
        let is_loading = cursor.is_some() && self.document.older_problem().is_none();
        self.finding.as_ref().is_some_and(|finding| {
            let is_reading = !finding.asked.is_empty() || !finding.arrived.is_empty();
            let is_new = finding.cursor.as_deref() != cursor;
            is_loading || is_reading || is_new || !finding.is_read
        })
    }

    fn tell_progress(&mut self, cx: &mut Context<Self>) {
        let is_looking = self.is_looking();
        let problem = self.document.older_problem().map(str::to_owned);
        let Some(finding) = &mut self.finding else {
            return;
        };
        finding.impatience = None;
        let (number, count, is_cut) = finding.search.count().unwrap_or_default();
        finding.shown = Progress {
            number,
            count,
            is_cut,
            is_looking,
            is_partial: finding.is_partial,
            problem,
        };
        cx.emit(Progressed);
        cx.notify();
    }

    /// As long as somebody looks for something, it wants to know all turns.
    pub(super) fn load_for_search(&mut self, cx: &mut Context<Self>) {
        let finding = self.finding.as_ref();
        if finding.is_some_and(|it| it.search.query().is_some()) && self.wants_older() {
            self.load_older(cx);
        }
    }

    /// It didn't work the last time.
    fn try_older_again(&mut self, cx: &mut Context<Self>) {
        if self.document.older_problem().is_some() {
            self.load_older(cx);
            self.tell_progress(cx);
        }
    }

    /// Shows the current hit, and opens what it's in.
    fn go_to_hit(&mut self, cx: &mut Context<Self>) {
        let Some(finding) = &mut self.finding else {
            return;
        };
        let query = finding.search.query().cloned();
        let (Some(query), Some(hit)) = (query, finding.search.current().cloned()) else {
            return;
        };
        finding.is_late = false;
        let mut opened = std::mem::take(&mut finding.opened);
        let is_it = |content: &Content| query.is_at(content, &hit.at);
        let mut is_visible = self.beyond(&hit) == Some(Pixels::ZERO);
        while let Some(changes) = self.document.uncover(hit.key, &mut opened, is_it) {
            is_visible = false;
            self.apply(&changes, cx);
        }
        let row = self.row_of(&query, &hit);
        let share = row.map(|row| share_above(&row.content, hit.at.start));
        if is_visible {
            self.scroll.stay();
        } else if let Some(share) = share {
            self.scroll.show(hit.key, share);
        } else if let Some(nearest) = self.document.nearest(hit.key) {
            // It's still being loaded, or the agent has just written something else there.
            self.scroll.show(self.document.rows()[nearest].key, 0.0);
        }
        let is_late = share.is_none();
        let moves = self.scroll.moves();
        if let Some(finding) = &mut self.finding {
            finding.is_late = is_late;
            finding.opened = opened;
            finding.has_moved |= !is_visible;
            finding.is_unsure = !is_visible;
            finding.is_waiting = false;
            finding.moves = moves;
        }
        cx.notify();
    }

    /// The row with a hit, if it's there.
    fn row_of(&self, query: &Query, hit: &Hit) -> Option<&Row> {
        let row = &self.document.rows()[self.document.find(hit.key)?];
        query.is_at(&row.content, &hit.at).then_some(row)
    }

    /// Goes to the current hit as soon as what it's in has been loaded.
    pub(super) fn go_on_to_hit(&mut self, cx: &mut Context<Self>) {
        let moves = self.scroll.moves();
        let finding = self.finding.as_ref();
        let Some(finding) = finding.filter(|it| it.is_late && it.moves == moves) else {
            return;
        };
        let hit = finding.search.query().zip(finding.search.current());
        if hit.is_some_and(|(query, hit)| self.row_of(query, hit).is_some()) {
            self.go_to_hit(cx);
        }
    }

    /// How far a hit is below the visible part of the view. It's negative above that. `None` if its row
    /// isn't there.
    fn beyond(&self, hit: &Hit) -> Option<Pixels> {
        let line = self.shared.texts.line_of(hit.key, hit.at.start)?;
        let margin = (self.line() * COVERED).min(self.bounds.size.height * 0.2);
        let (top, bottom) = (self.bounds.top() + margin, self.bounds.bottom() - margin);
        Some(match line.start < top {
            true => line.start - top,
            false => (line.end - bottom).max(Pixels::ZERO),
        })
    }

    /// Before the first picture of a row, its height is only a guess, and so is the place of the hit in
    /// there.
    pub(super) fn check_hit(&mut self, window: &Window, cx: &mut Context<Self>) {
        let moves = self.scroll.moves();
        let (is_unsure, then, hit) = match (&mut self.finding, &mut self.mentioned) {
            (Some(it), _) => (&mut it.is_unsure, it.moves, it.search.current().cloned()),
            (None, Some(it)) => (&mut it.is_unsure, it.moves, Some(it.hit.clone())),
            (None, None) => return,
        };
        if !std::mem::take(is_unsure) || then != moves {
            return;
        }
        let beyond = hit.and_then(|hit| self.beyond(&hit)).unwrap_or_default();
        if beyond != Pixels::ZERO {
            // Nothing may change while it's being drawn.
            cx.defer_in(window, move |this, _, cx| {
                let more = this.bounds.size.height * 0.2;
                let more = if beyond > Pixels::ZERO { more } else { -more };
                this.scroll_by(beyond + more, cx);
                this.scroll.stay();
                let moves = this.scroll.moves();
                if let Some(finding) = &mut this.finding {
                    finding.moves = moves;
                }
            });
        }
    }
}

/// About how much of a row is above a place in its text, from 0 to 1.
pub(super) fn share_above(content: &Content, at: usize) -> f32 {
    let share = |part: usize, all: usize| part as f32 / all.max(1) as f32;
    // Lines of code usually have the same height.
    if let [(_, text)] = &texts(content)[..] {
        let ends = |text: &str| text.bytes().filter(|byte| *byte == b'\n').count();
        let text = text.text();
        let all = ends(text);
        if all > 0 {
            return share(ends(text.get(..at).unwrap_or(text)), all + 1);
        }
    }
    share(at, length(content)).min(1.0)
}
