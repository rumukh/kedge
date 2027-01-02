//! The list of sessions, on the left.

use std::{
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

use ahp_types::common::Uri;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, DismissEvent, Div, Entity, EventEmitter,
    FocusHandle, Focusable, FontWeight, HighlightStyle, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, ParentElement as _, Pixels, Point, Render, Role, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledText, Subscription, Task,
    UniformListScrollHandle, Window, anchored,
    base::TestSupportExt as _,
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        input::{Input, InputEvent, InputState},
        menu::{PopupMenu, PopupMenuItem},
        scroll::Scrollbar,
    },
    deferred, div,
    prelude::FluentBuilder as _,
    px, uniform_list,
};
use jiff::Zoned;
use sepulkit_link::extension::SaidBy;
use sepulkit_text::{find::excerpt, safe};
use sepulkit_transcript::{document::Mention, words::count};

mod several;

use super::{
    commands::{self, tip},
    hosts::{Changed, Hosts},
    icon::Icon,
    look::{Look as _, explain},
};
use crate::{
    automations,
    folder::Workplace,
    host::{Host, News, PATIENCE},
    key::{HostId, SessionKey},
    link::Connection,
    mentions::{MOST, Mentions, Place},
    sessions::{
        Background, Below, By, Counts, Entry, Lost, Member, Only, Row, Runs, State, Wish, arrange,
    },
    several::{self as together, Fate, LEFT_OVER, Mark},
    words,
};

/// A row, as a multiple of the font's size.
const ROW: f32 = 2.15;

/// The line of text in it.
const LINE: f32 = 1.6;

/// The sign in front of it.
const SIGN: f32 = 1.15;

/// How much of a title is in a tooltip, in characters.
const LONGEST_TITLE: usize = 80;

/// Where a row begins.
const LEFT: f32 = 0.55;

/// How much further to the right one begins that's below so many others: the runs of an automation, or what an agent has
/// started. At first, its sign is below the name of the one above. With more levels, there wouldn't be enough room for
/// the names.
pub fn indent(level: usize) -> f32 {
    let (first, others) = (level.min(2), level.clamp(2, 8) - 2);
    1.65 * first as f32 + 0.8 * others as f32
}

/// For so long after the mouse has moved, the rows stay where they are.
const STILL: Duration = Duration::from_millis(1_200);

/// The same for what somebody has said. It has no sign.
const INDENT_OF_TEXT: f32 = 2.2;

/// Two lines of it are as high as a row.
const SMALL_LINE: f32 = 1.05;

/// About how wide a letter is, as a multiple of its size.
const LETTER: f32 = 0.52;

/// What follows the name in a row needs about this much.
const AFTER_A_NAME: f32 = 5.5;

/// With less room than this, nobody would understand what has come of a run.
const ENOUGH_OF_A_RESULT: f32 = 4.0;

#[derive(Clone)]
pub enum Wanted {
    Open(SessionKey),
    /// The user has found something in this chat of a session.
    OpenAt(SessionKey, Uri, Mention),
    /// A new session on this host, maybe in this folder.
    Start(HostId, Option<Workplace>),
    /// The user is done with the search.
    Leave,
    Rename(SessionKey),
    /// All of these are on the same host, and so are those of the next one.
    Archive(Vec<SessionKey>, bool),
    MarkRead(Vec<SessionKey>, bool),
    /// After a question, because it's gone for good, or because others are below it.
    Ask(Fate, Vec<SessionKey>),
    /// The user wants to see the list in another way, which should survive the end of the app.
    Look,
}

/// A prompt in a session that doesn't exist yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Unsent {
    pub key: SessionKey,
    pub title: SharedString,
    pub project: SharedString,
}

struct Menu {
    subject: Subject,
    view: Entity<PopupMenu>,
    at: Point<Pixels>,
    _closed: Subscription,
}

/// What a menu is about.
#[derive(Clone, Debug, PartialEq)]
enum Subject {
    Session(SessionKey),
    /// All runs in the row with this key.
    Runs(String),
    /// The same for what's left over from deleted sessions.
    Lost(String),
}

/// What an entry of a menu does.
#[derive(Clone)]
enum Choice {
    Want(Wanted),
    /// Opens the runs in the row with this key, or closes them.
    ToggleRuns(String),
    /// Archives these, unless something goes on there again by then.
    PutAway(Vec<SessionKey>),
    /// Begins to select several, with this row.
    Select(Mark),
}

pub struct List {
    hosts: Entity<Hosts>,
    pub wish: Wish,
    rows: Vec<Row>,
    unsent: Vec<Unsent>,
    counts: Counts,
    /// How many automations there are, and how many of them have stopped by themselves.
    automations: (usize, usize),
    /// The rows don't show everything yet that has happened.
    is_old: bool,
    /// When the mouse has last moved above them. They stay where they are for a moment then, or somebody could click
    /// on another one than they mean.
    touched: Option<Instant>,
    /// The sessions that have rows or are hidden below one because the user wants to see them, and not because of others.
    wanted: Vec<SessionKey>,
    /// Looks again once that's over.
    still: Option<Task<()>>,
    selecting: Option<several::Selecting>,
    /// What the window shows.
    current: Option<SessionKey>,
    /// The row of the current one has to be visible.
    must_reveal: bool,
    /// The row that Enter opens while the user searches.
    chosen: usize,
    /// What was said about that.
    mentions: Mentions,
    /// The next step of it, if nothing else happens until then.
    next_step: Option<Task<()>>,
    /// The user has pressed Enter before there was anything to open.
    is_eager: bool,
    /// The row below the mouse, if it's about a conversation. Two rows belong together there.
    hovered: Option<usize>,
    menu: Option<Menu>,
    search: Entity<InputState>,
    scroll: UniformListScrollHandle,
    /// Ages get older.
    _clock: Task<()>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<Wanted> for List {}

impl Focusable for List {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
}

impl List {
    pub fn new(hosts: Entity<Hosts>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Find a session or what was said"));
        let subscriptions = [
            cx.subscribe_in(&hosts, window, Self::hear),
            cx.subscribe_in(
                &search,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.searched(window, cx),
                    InputEvent::PressEnter { .. } => this.open_chosen(window, cx),
                    _ => {}
                },
            ),
        ];
        let clock = cx.spawn(async move |this, cx| {
            loop {
                let minute = Duration::from_secs(60);
                cx.background_executor().timer(minute).await;
                let is_there = this.update(cx, |this: &mut Self, cx| {
                    // At midnight, today becomes yesterday.
                    this.is_old = true;
                    cx.notify();
                });
                if is_there.is_err() {
                    return;
                }
            }
        });
        Self::look_again_later(cx);
        Self {
            automations: automations::count(hosts.read(cx).iter()),
            hosts,
            wish: Wish {
                joins_runs: true,
                ..Wish::default()
            },
            rows: Vec::new(),
            unsent: Vec::new(),
            counts: Counts::default(),
            is_old: true,
            touched: None,
            wanted: Vec::new(),
            still: None,
            selecting: None,
            current: None,
            must_reveal: false,
            chosen: 0,
            mentions: Mentions::default(),
            next_step: None,
            is_eager: false,
            hovered: None,
            menu: None,
            search,
            scroll: UniformListScrollHandle::new(),
            _clock: clock,
            _subscriptions: subscriptions,
        }
    }

    /// Something is different in a host.
    fn hear(
        &mut self,
        hosts: &Entity<Hosts>,
        changed: &Changed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let News::List | News::Device | News::Connection = changed.news {
            self.is_old = true;
            cx.notify();
        }
        if let News::Automations | News::Device = changed.news {
            self.automations = automations::count(hosts.read(cx).iter());
            cx.notify();
        }
        if let News::Connection = changed.news {
            Self::look_again_later(cx);
        }
        if let News::Device | News::Connection = changed.news {
            let is_known = hosts.read(cx).iter().any(|host| host.id == changed.host);
            if !is_known {
                self.mentions.forget(&changed.host);
            }
            // If there's somebody to ask who wasn't there before, that doesn't wait for another word.
            self.ask(window, cx);
        }
    }

    /// Whether a device is there depends on how long nobody has heard from it.
    fn look_again_later(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                this.is_old = true;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn set_current(&mut self, current: Option<SessionKey>, cx: &mut Context<Self>) {
        if self.current != current {
            self.current = current;
            self.must_reveal = true;
            cx.notify();
        }
    }

    pub fn set_unsent(&mut self, unsent: Vec<Unsent>, cx: &mut Context<Self>) {
        if self.unsent != unsent {
            self.unsent = unsent;
            cx.notify();
        }
    }

    /// Whether it's the row of the session that the window shows.
    fn is_current(&self, row: &Row) -> bool {
        let current = self.current.as_ref();
        current.is_some_and(|current| row.is_of(current))
    }

    fn reveal_current(&mut self) {
        let index = self.rows.iter().position(|row| self.is_current(row));
        if let Some(index) = index {
            let index = index + self.unsent.len();
            self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
            self.must_reveal = false;
        }
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |search, cx| {
            search.focus(window, cx);
            search.select_all(window, cx);
        });
    }

    fn is_searching(&self) -> bool {
        !self.wish.search.trim().is_empty()
    }

    fn searched(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.look_for(self.search.read(cx).value().to_string());
        self.ask(window, cx);
        self.chosen = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn look_for(&mut self, text: String) {
        (self.touched, self.selecting) = (None, None);
        self.mentions.look_for(&text, &mut self.wish);
        self.wish.search = text;
        self.is_eager = false;
        self.is_old = true;
    }

    /// Asks all hosts what was said about that, unless they have said so already.
    fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        let step = self.mentions.step(self.hosts.read(cx).iter(), now);
        for (host, text) in step.questions {
            let link = self.hosts.read(cx).get(&host).link.clone();
            let task = cx.spawn_in(window, async move |this, cx| {
                let asked = text.clone();
                let found = cx.background_spawn(async move { link.find_text(&asked, MOST).await });
                let found = found.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if let Err(problem) = &found {
                        tracing::info!("can't look through the conversations: {problem}");
                    }
                    this.mentions.take(&host, &text, found, Instant::now());
                    this.ask(window, cx);
                });
            });
            task.detach();
        }
        if step.has_news {
            self.is_old = true;
            cx.notify();
        }
        self.next_step = step.due.map(|due| {
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(due - now).await;
                let _ = this.update_in(cx, |this, window, cx| this.ask(window, cx));
            })
        });
        if self.is_eager {
            self.open_chosen(window, cx);
        }
    }

    /// Shows all sessions again.
    pub fn end_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.look_for(String::new());
        self.wish.only = None;
        cx.notify();
    }

    fn open_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.arrange(cx);
        let chosen = self.chosen_row().map(|row| &self.rows[row]);
        // What was found for the text before this one isn't what they mean.
        let is_outdated = self.mentions.is_outdated();
        let chosen = chosen.filter(|row| !is_outdated || !matches!(row, Row::Place(..)));
        // It counts as soon as there's something to open.
        self.is_eager = chosen.is_none() && !self.mentions.is_known();
        match chosen {
            // Maybe it's the wrong one, and then the next one is only two keys away.
            Some(Row::Place(key, place)) => self.open_place(key, place, cx),
            // Whoever searches for a title and presses Enter has found it.
            Some(row) => {
                if let Some(key) = row.target().cloned() {
                    self.end_search(window, cx);
                    cx.emit(Wanted::Open(key));
                }
            }
            None => {}
        }
    }

    fn open_place(&self, key: &SessionKey, place: &Place, cx: &mut Context<Self>) {
        let Some(words) = self.mentions.words() else {
            return;
        };
        let mention = Mention {
            turn: place.turn.clone(),
            part: place.part.clone(),
            words: words.clone(),
        };
        cx.emit(Wanted::OpenAt(key.clone(), place.chat.clone(), mention));
    }

    /// The row that Enter opens.
    fn chosen_row(&self) -> Option<usize> {
        let rows = self.rows.iter().enumerate();
        let mut targets = rows.filter_map(|(index, row)| row.target().map(|_| index));
        targets.clone().nth(self.chosen).or(targets.next_back())
    }

    /// Moves what Enter opens.
    fn choose(&mut self, is_next: bool, cx: &mut Context<Self>) {
        self.arrange(cx);
        let count = self.sessions().count();
        self.chosen = match is_next {
            true => (self.chosen + 1).min(count.saturating_sub(1)),
            false => self.chosen.saturating_sub(1),
        };
        if let Some(row) = self.chosen_row() {
            // Above what somebody has said, there's the title of the session.
            let has_title = matches!(self.rows[row], Row::Place(..));
            let row = self.unsent.len() + row - usize::from(has_title && !is_next);
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    /// How many rows there are.
    pub fn count(&self) -> usize {
        self.unsent.len() + self.rows.len()
    }

    /// Where the keys lead in the list, from top to bottom.
    fn sessions(&self) -> impl DoubleEndedIterator<Item = &SessionKey> {
        self.rows.iter().filter_map(Row::target)
    }

    /// The session below or above the current one.
    pub fn neighbour(&mut self, is_next: bool, cx: &App) -> Option<SessionKey> {
        self.arrange(cx);
        // What was said is about the same sessions once more.
        let is_session = |row: &&Row| row.target().is_some() && !matches!(row, Row::Place(..));
        let mut rows = self.rows.iter().filter(is_session);
        let here = rows.clone().position(|row| self.is_current(row));
        let there = match (here, is_next) {
            (None, _) => 0,
            (Some(here), true) => here + 1,
            (Some(here), false) => here.checked_sub(1)?,
        };
        rows.nth(there)?.target().cloned()
    }

    /// The next session that needs the user: first those that wait for an answer.
    pub fn next_urgent(&mut self, cx: &App) -> Option<SessionKey> {
        let hosts = self.hosts.read(cx);
        let rank = |entry: &Entry| match entry.state {
            State::Asks => Some(0),
            State::Failed if !entry.is_read => Some(1),
            State::New => Some(2),
            _ => None,
        };
        let is_other = |entry: &&Entry| Some(&entry.key) != self.current.as_ref();
        let listed = hosts.current_entries().filter(|entry| entry.is_listed());
        let urgent = listed.filter(is_other);
        let urgent = urgent.filter_map(|entry| Some((rank(entry)?, entry)));
        // Whoever has waited longest comes first.
        let first = urgent.min_by_key(|(rank, entry)| (*rank, entry.changed));
        first.map(|(_, entry)| entry.key.clone())
    }

    /// Whether the rows stay where they are for now. What they say about each session is always up to date.
    fn is_held(&self, cx: &App) -> bool {
        let is_touched = self.touched.is_some_and(|at| at.elapsed() < STILL);
        if !is_touched && !self.is_selecting() {
            return false;
        }
        // What doesn't belong here any more goes at once. Most of all, that's what the user has just archived.
        let hosts = self.hosts.read(cx);
        let belongs = |key| hosts.entry(key).is_some_and(|it| self.wish.shows(it));
        let is_there = |key| hosts.entry(key).is_some();
        let mut all = self.rows.iter().flat_map(Row::sessions);
        !self.rows.is_empty() && self.wanted.iter().all(belongs) && all.all(is_there)
    }

    /// The user wants to see something else, and that doesn't wait.
    fn show_at_once(&mut self, cx: &mut Context<Self>) {
        let selecting = self.selecting.take();
        (self.is_old, self.touched) = (true, None);
        self.arrange(cx);
        self.selecting = selecting;
        cx.notify();
    }

    fn arrange(&mut self, cx: &App) {
        if !self.is_old || self.is_held(cx) {
            return;
        }
        self.is_old = false;
        let (hosts, now) = (self.hosts.read(cx), Zoned::now());
        self.rows = arrange(hosts.entries(), &self.wish, &now);
        let find = |key: &SessionKey| hosts.entry(key);
        self.mentions.add_to(&mut self.rows, &self.wish, find);
        let gaps = self.mentions.gaps(hosts.iter(), Instant::now());
        self.rows.extend(gaps.into_iter().map(Row::Note));
        let shown = self.rows.iter().flat_map(Row::sessions);
        let shown = shown.filter(|key| find(key).is_some_and(|it| self.wish.shows(it)));
        self.wanted = shown.cloned().collect();
        self.counts = Counts::of(hosts.current_entries(), &self.wish, &now);
    }

    fn toggle(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.wish.closed.remove(key) {
            self.wish.closed.insert(key.to_owned());
        }
        cx.emit(Wanted::Look);
        self.show_at_once(cx);
    }

    fn show_all_of(&mut self, key: &str, cx: &mut Context<Self>) {
        self.wish.full.insert(key.to_owned());
        self.show_at_once(cx);
    }

    fn toggle_runs(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.wish.open_runs.remove(key) {
            self.wish.open_runs.insert(key.to_owned());
        }
        self.show_at_once(cx);
    }

    fn toggle_below(&mut self, key: &SessionKey, cx: &mut Context<Self>) {
        if !self.wish.open.remove(key) {
            self.wish.open.insert(key.clone());
        }
        cx.emit(Wanted::Look);
        self.show_at_once(cx);
    }

    fn show_only(&mut self, only: Only, cx: &mut Context<Self>) {
        self.wish.only = match self.wish.only == Some(only) {
            true => None,
            false => Some(only),
        };
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.show_at_once(cx);
    }

    pub fn group_by(&mut self, by: By, cx: &mut Context<Self>) {
        self.wish.by = by;
        cx.emit(Wanted::Look);
        self.show_at_once(cx);
    }

    pub fn show_archived(&mut self, shows: bool, cx: &mut Context<Self>) {
        self.wish.shows_archived = shows;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        // What can happen to them is something else there.
        self.end_selecting(cx);
        self.show_at_once(cx);
    }
}

fn opens_menu(
    subject: Subject,
    cx: &Context<List>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |_, event: &MouseDownEvent, window, cx| {
        cx.stop_propagation();
        let (subject, at) = (subject.clone(), event.position);
        // Then the click is over, and nothing else takes the focus.
        cx.defer_in(window, move |this, window, cx| {
            this.open_menu(subject, at, window, cx);
        });
    })
}

/// What the button in a row of runs does. The first entry of the menu does the same.
fn toggles_runs(is_open: bool) -> &'static str {
    match is_open {
        true => "Hide the others",
        false => "Show all runs",
    }
}

/// Those of several runs that are like this, and of what's below them.
fn those(runs: &Runs, host: &Host, are_like: impl Fn(&Entry) -> bool) -> Vec<SessionKey> {
    let keys = runs.all.iter().chain(&runs.below);
    let entries = keys.filter_map(|key| host.sessions.get(&key.session));
    let entries = entries.filter(|entry| are_like(entry));
    entries.map(|entry| entry.key.clone()).collect()
}

/// The menu of a row.
impl List {
    fn menu_items(&self, subject: &Subject, cx: &App) -> Vec<(&'static str, Choice)> {
        match subject {
            Subject::Session(key) => {
                let items = self.session_items(key, cx).into_iter();
                let items = items.map(|(label, it)| (label, Choice::Want(it)));
                let mut items: Vec<_> = items.collect();
                // Nothing can be done with one that isn't there.
                if items.len() > 2 {
                    let select = Choice::Select(Mark::Session(key.clone()));
                    items.insert(items.len() - 1, ("Select", select));
                }
                items
            }
            Subject::Runs(key) => self.runs_items(key, cx),
            Subject::Lost(key) => self.lost_items(key, cx),
        }
    }

    /// What can be done with everything that's left over from deleted sessions.
    fn lost_items(&self, key: &str, cx: &App) -> Vec<(&'static str, Choice)> {
        let mut rows = self.rows.iter();
        let lost = rows.find_map(|row| match row {
            Row::Lost(lost) if lost.key == key => Some(lost),
            _ => None,
        });
        let Some(lost) = lost else {
            return Vec::new();
        };
        let toggle = Choice::ToggleRuns(key.to_owned());
        let show = if lost.is_open {
            "Hide them"
        } else {
            "Show them"
        };
        let mut items = vec![(show, toggle)];
        let first = lost.all.first();
        let host = first.map(|first| self.hosts.read(cx).get(&first.host));
        if host.is_none_or(|host| host.refusal(Instant::now()).is_some()) {
            return items;
        }
        let (archive, fate) = match self.wish.shows_archived {
            true => ("Take all back from the archive…", Fate::TakeBack),
            false => ("Archive all…", Fate::Archive),
        };
        let ask = |fate| Choice::Want(Wanted::Ask(fate, lost.all.clone()));
        let news = self.news_of(&lost.all, cx);
        if !news.is_empty() {
            let read = Choice::Want(Wanted::MarkRead(news, true));
            items.push(("Mark all as read", read));
        }
        let select = Choice::Select(Mark::Shared(key.to_owned()));
        items.extend([
            (archive, ask(fate)),
            ("Select", select),
            ("Delete all…", ask(Fate::Delete)),
        ]);
        items
    }

    fn news_of(&self, keys: &[SessionKey], cx: &App) -> Vec<SessionKey> {
        let hosts = self.hosts.read(cx);
        let is_news = |key: &&SessionKey| hosts.entry(key).is_some_and(Entry::is_news);
        keys.iter().filter(is_news).cloned().collect()
    }

    /// What can be done with several runs at once.
    fn runs_items(&self, key: &str, cx: &App) -> Vec<(&'static str, Choice)> {
        let mut rows = self.rows.iter();
        let runs = rows.find_map(|row| match row {
            Row::Runs(runs) if runs.key == key => Some(runs),
            _ => None,
        });
        let Some(runs) = runs else {
            return Vec::new();
        };
        let toggle = Choice::ToggleRuns(key.to_owned());
        let mut items = vec![(toggles_runs(runs.is_open), toggle)];
        let host = self.hosts.read(cx).get(&runs.first.host);
        if host.refusal(Instant::now()).is_some() {
            return items;
        }
        let news = those(runs, host, Entry::is_news);
        if !news.is_empty() {
            let read = Choice::Want(Wanted::MarkRead(news, true));
            items.push(("Mark all as read", read));
        }
        let archived = those(runs, host, |entry| entry.is_archived);
        let done = those(runs, host, |entry| automations::is_at_rest(host, entry));
        if self.wish.shows_archived && !archived.is_empty() {
            let take_back = Choice::Want(Wanted::Archive(archived, false));
            items.push(("Take all back from the archive", take_back));
        } else if !done.is_empty() {
            items.push(("Archive all", Choice::PutAway(done)));
        }
        let all = runs.all.iter().chain(&runs.below).cloned().collect();
        let delete = Choice::Want(Wanted::Ask(Fate::Delete, all));
        let select = Choice::Select(Mark::Shared(key.to_owned()));
        items.extend([("Select", select), ("Delete all…", delete)]);
        items
    }

    fn choose_item(&mut self, choice: &Choice, window: &mut Window, cx: &mut Context<Self>) {
        match choice {
            Choice::Want(wanted) => cx.emit(wanted.clone()),
            Choice::ToggleRuns(key) => self.toggle_runs(key, cx),
            Choice::PutAway(keys) => {
                let hosts = self.hosts.read(cx);
                let is_done = |key: &&SessionKey| {
                    let is_at_rest = |entry| automations::is_at_rest(hosts.get(&key.host), entry);
                    hosts.entry(key).is_some_and(is_at_rest)
                };
                let done = keys.iter().filter(is_done).cloned().collect();
                cx.emit(Wanted::Archive(done, true));
            }
            Choice::Select(mark) => {
                let mut rows = self.rows.iter();
                let row = rows.position(|row| Mark::of(row).as_ref() == Some(mark));
                if let Some(row) = row {
                    self.select(row, false, window, cx);
                }
            }
        }
    }

    /// What can be done with a session without opening it.
    fn session_items(&self, key: &SessionKey, cx: &App) -> Vec<(&'static str, Wanted)> {
        let open = ("Open", Wanted::Open(key.clone()));
        let delete = Wanted::Ask(Fate::Delete, vec![key.clone()]);
        let delete = ("Delete…", delete);
        let host = self.hosts.read(cx).get(&key.host);
        if host.refusal(Instant::now()).is_some() {
            return vec![open];
        }
        let Some(entry) = host.sessions.get(&key.session) else {
            return vec![delete];
        };
        let fate = match entry.is_archived {
            true => Fate::TakeBack,
            false => Fate::Archive,
        };
        let is_family = together::has_below(host, &key.session, fate);
        let archive = match (entry.is_archived, is_family) {
            (true, false) => "Take back from the archive",
            (true, true) => "Take back from the archive…",
            (false, false) => "Archive",
            (false, true) => "Archive…",
        };
        let archives = match is_family {
            true => Wanted::Ask(fate, vec![key.clone()]),
            false => Wanted::Archive(vec![key.clone()], !entry.is_archived),
        };
        let mut rows = self.rows.iter();
        let hidden = rows.find_map(|row| match row {
            Row::Session(member) | Row::Run(member) if member.key == *key => Some(member.hidden()),
            _ => None,
        });
        // A closed row stands for everything below it.
        let mut news = self.news_of(hidden.unwrap_or_default(), cx);
        let (mark, marks) = match (news.is_empty(), entry.is_read) {
            (true, true) => ("Mark as new", Wanted::MarkRead(vec![key.clone()], false)),
            (true, false) => ("Mark as read", Wanted::MarkRead(vec![key.clone()], true)),
            (false, is_read) => {
                news.extend((!is_read).then(|| key.clone()));
                ("Mark all as read", Wanted::MarkRead(news, true))
            }
        };
        let mut items = vec![
            open,
            ("Rename", Wanted::Rename(key.clone())),
            (mark, marks),
            (archive, archives),
        ];
        // It's only in the list because of them.
        let is_above = entry.is_archived && !self.wish.shows_archived;
        if is_above && together::has_below(host, &key.session, Fate::Archive) {
            let archive = Wanted::Ask(Fate::Archive, vec![key.clone()]);
            items.push(("Archive what's below it", archive));
        }
        items.push(delete);
        items
    }

    /// Rows move whenever an agent starts or is done, and the kit's own menu would go away then.
    /// This one belongs to the list and stays.
    fn open_menu(
        &mut self,
        subject: Subject,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.menu_items(&subject, cx);
        let (this, focus) = (cx.weak_entity(), window.focused(cx));
        let view = PopupMenu::build(window, cx, move |menu, _, _| {
            // When the menu closes, this has the focus again.
            let menu = match focus {
                Some(focus) => menu.action_context(focus),
                None => menu,
            };
            items.into_iter().fold(menu, |menu, (label, choice)| {
                let this = this.clone();
                let menu = match choice {
                    Choice::Want(Wanted::Ask(Fate::Delete, _)) if !menu.is_empty() => {
                        menu.separator()
                    }
                    _ => menu,
                };
                menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.choose_item(&choice, window, cx));
                }))
            })
        });
        view.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe(&view, |this, _, _: &DismissEvent, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some(Menu {
            subject,
            view,
            at,
            _closed: closed,
        });
        cx.notify();
    }

    fn menu(&self, window: &Window) -> Option<impl IntoElement> {
        let menu = self.menu.as_ref()?;
        let size = window.viewport_size();
        // What's behind the menu doesn't scroll.
        let cover = div().w(size.width).h(size.height);
        let cover = cover.on_scroll(|_, _, cx| cx.stop_propagation());
        let view = anchored()
            .position(menu.at)
            .snap_to_window_with_margin(px(8.0))
            .child(menu.view.clone());
        let cover = anchored()
            .position(Point::default())
            .child(cover.child(view));
        Some(deferred(cover).with_priority(1))
    }
}

/// How it looks.
impl List {
    fn row(
        &self,
        index: usize,
        now: &Zoned,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(unsent) = self.unsent.get(index) {
            return self.unsent_row(index, unsent, cx).into_any_element();
        }
        let hosts = self.hosts.read(cx);
        let row = &self.rows[index - self.unsent.len()];
        match row {
            Row::Head { .. } => div().children(self.head(index, cx)).into_any_element(),
            Row::Lost(lost) => {
                let ring = self.ring(index, window, cx);
                self.lost(index, lost, ring, cx).into_any_element()
            }
            Row::Session(Member { key, .. })
            | Row::Run(Member { key, .. })
            | Row::Runs(Runs { first: key, .. })
            | Row::Talk(key, _) => match hosts.entry(key).cloned() {
                Some(entry) => {
                    let ring = self.ring(index, window, cx);
                    let row = self.session(index, row, &entry, now, ring, cx);
                    row.into_any_element()
                }
                None => div().into_any_element(),
            },
            Row::Place(key, place) => {
                let (key, place) = (key.clone(), place.clone());
                self.said(index, key, place, cx).into_any_element()
            }
            Row::Said(head) => self.note(index, (*head).to_owned(), true, cx),
            Row::Note(text) => self.note(index, text.clone(), false, cx),
            Row::More { key, count } => {
                let (key, text) = (key.clone(), format!("{count} more"));
                self.line(cx)
                    .id(("more", index))
                    .text_color(cx.quiet())
                    .child(div().w(cx.space(1.15)).flex_none())
                    .child(text)
                    .hover(|row| row.bg(cx.theme().list_hover))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_all_of(&key, cx)))
                    .into_any_element()
            }
        }
    }

    /// What all rows have in common.
    fn line(&self, cx: &App) -> Div {
        div()
            .h(cx.space(ROW))
            .w_full()
            .px(cx.space(LEFT))
            .flex()
            .items_center()
            .gap(cx.space(0.5))
            .rounded(cx.theme().radius)
            .text_size(cx.small())
    }

    /// Where a row on this level begins. While the user selects, the boxes have a column of their own.
    fn left(&self, level: usize) -> f32 {
        let boxes = if self.is_selecting() { indent(1) } else { 0.0 };
        LEFT + boxes + indent(level)
    }

    /// Lines that lead from a row to the ones that it's below.
    fn lines_up(&self, level: usize, cx: &App) -> Vec<Div> {
        let color = cx.theme().border;
        let lines = (0..level).map(|level| {
            let middle = self.left(level) + SIGN / 2.0;
            let line = div().absolute().top_0().bottom_0().w(px(1.0));
            line.left(cx.space(middle)).bg(color)
        });
        lines.collect()
    }

    /// A row that only says something. If it isn't above others, it can have two lines.
    fn note(&self, index: usize, text: String, is_head: bool, cx: &App) -> AnyElement {
        let says = text.clone();
        let words = div().min_w_0();
        let words = match is_head {
            true => words.truncate().font_weight(FontWeight::SEMIBOLD),
            false => words.line_clamp(2).line_height(cx.space(SMALL_LINE)),
        };
        self.line(cx)
            .id(("note", index))
            .test_support()
            .role(Role::Label)
            .aria_label(says)
            .when(is_head, |line| line.pt(cx.space(0.3)))
            .text_size(cx.smaller())
            .text_color(cx.quiet())
            .child(words.child(text))
            .into_any_element()
    }

    fn head(&self, index: usize, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let row = &self.rows[index - self.unsent.len()];
        let Row::Head {
            key,
            name,
            is_open,
            place: new,
            host,
            ..
        } = row
        else {
            return None;
        };
        let is_open = *is_open;
        let theme = cx.theme();
        let quiet = cx.quiet();
        let arrow = if is_open { Icon::Down } else { Icon::Right };
        let toggled = key.clone();
        let place = host.as_ref().and_then(|host| {
            let host = self.hosts.read(cx).get(host);
            Some(place(host.place()?, cx).font_weight(FontWeight::NORMAL))
        });
        let hosts = self.hosts.read(cx);
        let new = new.clone().filter(|(host, place)| {
            let host = hosts.get(host);
            host.can_change() && (*place != Workplace::Chat || host.has_chats() != Some(false))
        });
        let new = new.map(|(host, place)| {
            let on = hosts.get(&host).on();
            let tooltip = match place {
                Workplace::Chat if host.is_here() => tip("New chat", &commands::NewChat),
                Workplace::Chat => format!("New chat{on}").into(),
                Workplace::Folder(_) => format!("New session in {name}{on}").into(),
            };
            Button::new(("new-in", index))
                .icon(Icon::New.in_button())
                .xsmall()
                .ghost()
                .tab_stop(false)
                .tooltip(tooltip)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(Wanted::Start(host.clone(), Some(place.clone())));
                }))
        });
        let head = self
            .line(cx)
            .id(("head", index))
            .test_support()
            .group("head")
            .text_size(cx.smaller())
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(quiet)
            .pt(cx.space(0.3))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(cx.space(0.2))
                    .child(div().truncate().child(name.clone()))
                    .children(place.map(|place| place.ml(cx.space(0.4))))
                    .child(
                        div()
                            .invisible()
                            .when(!is_open, |arrow| arrow.visible())
                            .group_hover("head", |arrow| arrow.visible())
                            .child(arrow.show(cx.space(0.9), quiet)),
                    ),
            )
            .child(
                div()
                    .invisible()
                    .group_hover("head", |new| new.visible())
                    .children(new),
            )
            .hover(|row| row.text_color(theme.sidebar_foreground))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(&toggled, cx)));
        Some(head)
    }

    /// A session, or several runs of an automation. For those, `entry` is the one that the row stands for.
    fn session(
        &self,
        index: usize,
        row: &Row,
        entry: &Entry,
        now: &Zoned,
        ring: Option<Div>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (id, subject, background) = match row {
            Row::Runs(runs) => ("runs", Subject::Runs(runs.key.clone()), runs.background),
            row => {
                let id = match row {
                    Row::Talk(..) => "talk",
                    _ => "session",
                };
                let subject = Subject::Session(entry.key.clone());
                (id, subject, entry.background)
            }
        };
        let said = match row {
            Row::Talk(_, place) => Some(place.clone()),
            _ => None,
        };
        let is_current = self.is_current(row);
        let is_chosen = self.is_chosen(index);
        let has_menu = self.menu.as_ref().is_some_and(|it| it.subject == subject);
        let host = self.hosts.read(cx).get(&entry.key.host);
        // If not, it's only what was so when somebody heard from the device for the last time.
        let is_there = host.is_there(Instant::now());
        let place = host.place().map(|name| place(name, cx));
        let is_quiet = entry.is_archived || entry.state == State::Damaged || !is_there;
        let texts = self.texts(index, row, entry, now, cx);
        let clock = match row {
            Row::Runs(runs) => Some(Self::runs_button(index, runs, is_there, cx)),
            Row::Session(_) | Row::Talk(..) => entry.automation.as_ref().map(|_| clock(index, cx)),
            // The row above has one.
            _ => None,
        };
        let (level, below) = match row {
            Row::Session(member) | Row::Run(member) => (member.level, member.below.as_ref()),
            _ => (0, None),
        };
        let from_agent = (level == 0).then(|| self.mark_of_agent(index, entry, cx));
        let below = below.map(|below| self.below_button(index, &entry.key, below, is_there, cx));
        let select = self.select_box(row, index, cx);
        // Nobody expects one here. But a search finds it, and it's above what's below it.
        let is_odd = entry.is_archived && !self.wish.shows_archived && !entry.is_busy();
        let archived = is_odd.then(|| in_archive(index, cx));
        // What somebody has said has an age of its own.
        let changed = said.as_ref().map_or(entry.changed, |place| place.at);
        let (note, color) = warning(entry, is_there, cx)
            .unwrap_or_else(|| (words::age(changed, now).into(), cx.quiet()));
        let theme = cx.theme();
        let key = entry.key.clone();
        self.line(cx)
            .id((id, index))
            .test_support()
            .relative()
            .pl(cx.space(self.left(level)))
            .children(self.lines_up(level, cx))
            .children(select)
            .children(ring)
            .when(said.is_some(), |row| {
                row.rounded_b_none().on_hover(self.hovers(index, cx))
            })
            .text_color(theme.sidebar_foreground)
            .when(is_quiet, |row| row.text_color(cx.quiet()))
            .when(entry.is_news() && is_there, |row| {
                row.font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.sidebar_accent_foreground)
            })
            .map(|row| match is_current || is_chosen {
                true => row.bg(theme.sidebar_accent),
                false if has_menu || self.is_hovered(index) => row.bg(theme.list_hover),
                false => row.hover(|row| row.bg(theme.list_hover)),
            })
            .child(mark(entry, cx).when(!is_there, |mark| mark.opacity(0.4)))
            .child(texts)
            .children(place.map(|place| {
                place
                    .max_w(cx.space(6.5))
                    .text_size(cx.smaller())
                    .font_weight(FontWeight::NORMAL)
            }))
            .children(in_background(background, cx).filter(|_| is_there))
            .children(archived)
            .children(clock)
            .children(from_agent.flatten())
            .children(below)
            .child(
                div()
                    .flex_none()
                    .text_size(cx.smaller())
                    .font_weight(FontWeight::NORMAL)
                    .text_color(color)
                    .child(note),
            )
            .on_click(cx.listener(move |this, click: &ClickEvent, window, cx| {
                if this.has_selected(index, click, window, cx) {
                    return;
                }
                // After the first click of two, a row of runs already stands for the next one.
                if click.click_count() != 1 {
                    return;
                }
                match &said {
                    Some(place) => this.click_place(index + 1, &key, place, cx),
                    None => cx.emit(Wanted::Open(key.clone())),
                }
            }))
            .on_mouse_down(MouseButton::Right, opens_menu(subject, cx))
    }

    /// What somebody has said, in two small lines. The session above it and this are one thing to click on.
    fn said(
        &self,
        index: usize,
        key: SessionKey,
        place: Arc<Place>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let is_own = place.by == SaidBy::User;
        let label = match (place.by, place.is_from_sub_agent) {
            (SaidBy::User, _) => "You: ",
            (_, true) => "Sub-agent: ",
            (SaidBy::Other, _) => "Prompt: ",
            (SaidBy::Agent, _) => "",
        };
        let (color, color_of_label) = match is_own {
            true => (theme.sidebar_foreground, theme.primary),
            false => (cx.quiet(), cx.quiet()),
        };
        let words = self.mentions.words();
        let shown = words.map(|words| excerpt(&place.text, words, self.room(label, cx)));
        let shown = shown.unwrap_or_default();
        let text = format!("{label}{}", shown.text);
        let strong = |color| HighlightStyle {
            color: Some(color),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..HighlightStyle::default()
        };
        let hits = shown.hits.iter();
        let hits = hits.map(|hit| label.len() + hit.start..label.len() + hit.end);
        let hits = hits.map(|hit| (hit, strong(theme.sidebar_accent_foreground)));
        let label = (!label.is_empty()).then(|| (0..label.len(), strong(color_of_label)));
        let says = text.clone();
        let text = StyledText::new(text).with_highlights(label.into_iter().chain(hits));
        let subject = Subject::Session(key.clone());
        let is_current = self.current.as_ref() == Some(&key) || self.is_chosen(index);
        let has_menu = self.menu.as_ref().is_some_and(|it| it.subject == subject);
        self.line(cx)
            .id(("place", index))
            .test_support()
            .role(Role::Label)
            .aria_label(says)
            .rounded_t_none()
            .items_start()
            .pl(cx.space(INDENT_OF_TEXT))
            .text_size(cx.smaller())
            .line_height(cx.space(SMALL_LINE))
            .text_color(color)
            .on_hover(self.hovers(index, cx))
            .map(|row| match is_current {
                true => row.bg(theme.sidebar_accent),
                false if has_menu || self.is_hovered(index) => row.bg(theme.list_hover),
                false => row.hover(|row| row.bg(theme.list_hover)),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    // There's some room between this and the title, and none below it.
                    .relative()
                    .top(-cx.space(0.2))
                    .line_clamp(2)
                    .child(text),
            )
            .on_click(cx.listener(move |this, click: &ClickEvent, window, cx| {
                // The row above is the one with its session.
                if !this.has_selected(index - 1, click, window, cx) && click.click_count() == 1 {
                    this.click_place(index, &key, &place, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, opens_menu(subject, cx))
    }

    /// About how many letters of what somebody has said fit into their two lines.
    fn room(&self, label: &str, cx: &App) -> usize {
        const LEAST: usize = 40;
        // A word that doesn't fit into the first line leaves some of it empty.
        const LOST: usize = 6;
        let list = self.scroll.0.borrow().base_handle.bounds().size.width;
        let line = list - cx.space(INDENT_OF_TEXT + 1.8);
        let letters = 2.0 * f32::from(line) / (f32::from(cx.smaller()) * LETTER);
        let letters = letters.max(0.0) as usize;
        letters.saturating_sub(label.len() + LOST).max(LEAST)
    }

    fn click_place(
        &mut self,
        index: usize,
        key: &SessionKey,
        place: &Place,
        cx: &mut Context<Self>,
    ) {
        let before = &self.rows[..index - self.unsent.len()];
        // The keys go on from there, and the user sees which one it was.
        self.chosen = before.iter().filter(|row| row.target().is_some()).count();
        self.open_place(key, place, cx);
        cx.notify();
    }

    /// Whether Enter opens this row. What somebody has said and its session are one thing.
    fn is_chosen(&self, index: usize) -> bool {
        let row = index - self.unsent.len();
        let row = match self.rows[row] {
            Row::Talk(..) => row + 1,
            _ => row,
        };
        self.is_searching() && self.chosen_row() == Some(row)
    }

    /// The same for the mouse. It's only about the other one of two rows, because GPUI knows about this one.
    fn is_hovered(&self, index: usize) -> bool {
        let other = match self.rows[index - self.unsent.len()] {
            Row::Talk(..) => index + 1,
            Row::Place(..) => index - 1,
            _ => return false,
        };
        self.hovered == Some(other)
    }

    fn hovers(
        &self,
        index: usize,
        cx: &Context<Self>,
    ) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
        cx.listener(move |this, is_over: &bool, _, cx| {
            if *is_over {
                this.hovered = Some(index);
            } else if this.hovered == Some(index) {
                this.hovered = None;
            }
            cx.notify();
        })
    }

    /// The name in a row, and what has come of the run, if it's about one.
    fn words(
        &self,
        row: &Row,
        entry: &Entry,
        now: &Zoned,
        cx: &App,
    ) -> (Option<String>, Option<String>) {
        let host = self.hosts.read(cx).get(&entry.key.host);
        let title = entry.title.clone();
        match row {
            Row::Session(Member {
                shared: Some(shared),
                ..
            }) => {
                let rest = title.strip_prefix(&**shared);
                let short = rest.map(|rest| format!("… {rest}"));
                (
                    Some(short.unwrap_or(title)),
                    automations::result(host, entry),
                )
            }
            Row::Runs(runs) => {
                let result = automations::last_result(host, runs);
                (Some(automations::name(host, entry)), result)
            }
            Row::Run(_) => {
                // The row above has the name, unless somebody has given this one another.
                let name = automations::name(host, entry);
                let result = automations::result_or_time(host, entry, now);
                (Some(title).filter(|title| *title != name), Some(result))
            }
            _ => (Some(title), automations::result(host, entry)),
        }
    }

    fn texts(&self, index: usize, row: &Row, entry: &Entry, now: &Zoned, cx: &App) -> Div {
        let (name, result) = self.words(row, entry, now, cx);
        let has_name = name.is_some();
        let result = result.map(|result| {
            div()
                .id(("result", index))
                .test_support()
                .role(Role::Label)
                .aria_label(result.clone())
                .flex_1()
                .min_w(cx.space(ENOUGH_OF_A_RESULT))
                .truncate()
                .font_weight(FontWeight::NORMAL)
                .when(has_name, |result| result.text_color(cx.quiet()))
                .child(result)
        });
        let line = cx.space(LINE);
        let name = name.map(|name| {
            let level = match row {
                Row::Session(member) | Row::Run(member) => member.level,
                _ => 0,
            };
            let is_cut = name != entry.title || !self.has_room_for(&name, level, cx);
            let whole = match row {
                Row::Runs(_) => name.clone(),
                _ => entry.title.clone(),
            };
            div()
                .id(("name", index))
                .test_support()
                .role(Role::Label)
                .aria_label(whole)
                .max_w_full()
                .truncate()
                .when(is_cut && !matches!(row, Row::Runs(_)), |it| {
                    it.tooltip(explain(entry.title.clone()))
                })
                .child(name)
        });
        // If there isn't enough room for the result, it goes into a second line, which nobody sees.
        let texts = div()
            .min_w_0()
            .h(line)
            .overflow_hidden()
            .flex()
            .flex_wrap()
            .gap_x(cx.space(0.5))
            .when(result.is_some(), |texts| texts.flex_1())
            .children(name)
            .children(result);
        // Then no other row says it.
        let is_alone = self.is_searching() || self.wish.only.is_some() || self.wish.by == By::Time;
        let is_alone = is_alone && !matches!(row, Row::Run(_));
        let project = is_alone.then(|| {
            div()
                .flex_none()
                .max_w(cx.space(7.0))
                .truncate()
                .font_weight(FontWeight::NORMAL)
                .text_color(cx.quiet())
                .child(entry.about().to_owned())
        });
        div()
            .flex_1()
            .min_w_0()
            .line_height(line)
            .flex()
            .gap(cx.space(0.5))
            .child(texts)
            .children(project)
    }

    /// Whether all of this name can be seen, more or less.
    fn has_room_for(&self, name: &str, level: usize, cx: &App) -> bool {
        // Chinese characters and others like them are as wide as two letters.
        let wide = name.chars().filter(|char| *char >= '\u{2e80}').count();
        let letters = (name.chars().count() + wide) as f32;
        let list = self.scroll.0.borrow().base_handle.bounds().size.width;
        let room = list - cx.space(self.left(level) + SIGN + AFTER_A_NAME);
        letters * LETTER * f32::from(cx.small()) < f32::from(room)
    }

    /// The clock of several runs. It shows all of them.
    fn runs_button(
        index: usize,
        runs: &Runs,
        is_there: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let toggles = toggles_runs(runs.is_open);
        let tip: SharedString = match runs.new {
            0 => toggles.into(),
            new => format!("{toggles}, {new} new").into(),
        };
        let number = (runs.new > 0).then(|| {
            let color = match is_there {
                true => color(State::New, cx),
                false => cx.quiet(),
            };
            div()
                .text_size(cx.smaller())
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(runs.new.to_string())
        });
        let (key, margin) = (runs.key.clone(), cx.space(0.3));
        // Without a label, a screen reader says the same as the tooltip.
        let button = Button::new(("toggle-runs", index))
            .xsmall()
            .ghost()
            .tab_stop(false)
            .h(cx.space(LINE))
            .px(margin)
            .mx(-margin)
            .tooltip(tip)
            .aria_expanded(runs.is_open)
            .child(Icon::Clock.show(cx.space(0.85), cx.quiet()))
            .children(number)
            .on_click(cx.listener(move |this, click: &ClickEvent, _, cx| {
                cx.stop_propagation();
                // After the first click of two, it does the opposite.
                if click.click_count() == 1 {
                    this.toggle_runs(&key, cx);
                }
            }));
        button.into_any_element()
    }

    /// What's below a session. As long as that has no rows, it also says what the user needs to know of it.
    fn below_button(
        &self,
        index: usize,
        key: &SessionKey,
        below: &Below,
        is_there: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let number = below.all.len();
        let sessions = count(number, "session", "sessions");
        let tip = match below.is_open {
            true => format!("Hide the {sessions} below it"),
            false => self.about_hidden(format!("{sessions} below it"), &below.all, cx),
        };
        let hidden = if below.is_open { &[][..] } else { &below.all };
        let need = self.need_of(hidden, cx).filter(|_| is_there);
        let key = key.clone();
        opener(index, number, need, below.is_open, tip, cx)
            .on_click(cx.listener(move |this, click: &ClickEvent, _, cx| {
                cx.stop_propagation();
                // After the first click of two, it does the opposite.
                if click.click_count() == 1 {
                    this.toggle_below(&key, cx);
                }
            }))
            .into_any_element()
    }

    /// The state of the one among these that the user needs most, if they need one.
    fn need_of(&self, keys: &[SessionKey], cx: &App) -> Option<State> {
        let hosts = self.hosts.read(cx);
        let entries = keys.iter().filter_map(|key| hosts.entry(key));
        let entries = entries.filter(|entry| entry.needs_attention());
        entries.min_by_key(|entry| entry.rank())?.need()
    }

    /// Adds how many of them need the user or do something.
    fn about_hidden(&self, text: String, keys: &[SessionKey], cx: &App) -> String {
        let hosts = self.hosts.read(cx);
        let needs = keys.iter().filter_map(|key| hosts.entry(key)?.need());
        let needs: Vec<State> = needs.collect();
        let all = [
            (State::Asks, "needs you", "need you"),
            (State::Failed, "has failed", "have failed"),
            (State::New, "is new", "are new"),
            (State::Works, "is working", "are working"),
        ];
        let words = all.into_iter().filter_map(|(state, one, many)| {
            let number = needs.iter().filter(|need| **need == state).count();
            (number > 0).then(|| count(number, one, many))
        });
        let words: Vec<String> = words.collect();
        match words.is_empty() {
            true => text,
            false => format!("{text}: {}", words.join(", ")),
        }
    }

    /// Marks what an agent has started if nothing above it says so.
    fn mark_of_agent(&self, index: usize, entry: &Entry, cx: &App) -> Option<AnyElement> {
        let starter = entry.starter.as_ref()?;
        let title = match starter.title.trim() {
            "" => "another session".to_owned(),
            title => format!("“{}”", safe::short(title, LONGEST_TITLE)),
        };
        let hosts = self.hosts.read(cx);
        let above = starter.session.as_ref().map(|uri| {
            let key = SessionKey::new(&entry.key.host, uri);
            hosts.entry(&key).is_some()
        });
        let place = match above {
            Some(true) => "",
            Some(false) => ", which was deleted",
            None => ", on another device",
        };
        let text = SharedString::from(format!("Started by the agent of {title}{place}"));
        let mark = div()
            .id(("from-agent", index))
            .test_support()
            .flex_none()
            .role(Role::Image)
            .aria_label(text.clone())
            .tooltip(explain(text))
            .child(Icon::Below.show(cx.space(0.9), cx.quiet()));
        Some(mark.into_any_element())
    }

    /// The row for what agents have started whose sessions are gone.
    fn lost(
        &self,
        index: usize,
        lost: &Lost,
        ring: Option<Div>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let number = lost.all.len();
        let hidden = if lost.is_open { &[][..] } else { &lost.all };
        let need = self.need_of(hidden, cx);
        let sessions = count(number, "session", "sessions");
        let whose = lost
            .starter
            .as_ref()
            .map_or("a session".to_owned(), |title| {
                format!("“{}”", safe::short(title, LONGEST_TITLE))
            });
        let tip =
            format!("{sessions} that were started by the agent of {whose}, which was deleted");
        let tip = self.about_hidden(tip, hidden, cx);
        let (key, again) = (lost.key.clone(), lost.key.clone());
        let row = &self.rows[index - self.unsent.len()];
        let is_current = self.is_current(row);
        let subject = Subject::Lost(lost.key.clone());
        let button = opener(index, number, need, lost.is_open, tip, cx);
        let button = button.on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.toggle_runs(&again, cx);
        }));
        let select = self.select_box(row, index, cx);
        let theme = cx.theme();
        self.line(cx)
            .id(("lost", index))
            .test_support()
            .relative()
            .pl(cx.space(self.left(0)))
            .children(select)
            .children(ring)
            .text_color(cx.quiet())
            .map(|row| match is_current {
                true => row.bg(theme.sidebar_accent),
                false => row.hover(|row| row.bg(theme.list_hover)),
            })
            .child(boxed(Icon::Below.show(cx.space(0.95), cx.quiet()), cx))
            .child(
                div()
                    .id(("name", index))
                    .test_support()
                    .role(Role::Label)
                    .aria_label(LEFT_OVER)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(LEFT_OVER),
            )
            .child(button)
            .on_click(cx.listener(move |this, click: &ClickEvent, window, cx| {
                if !this.has_selected(index, click, window, cx) {
                    this.toggle_runs(&key, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, opens_menu(subject, cx))
    }

    fn unsent_row(
        &self,
        index: usize,
        unsent: &Unsent,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let is_current = self.current.as_ref() == Some(&unsent.key);
        let host = self.hosts.read(cx).get(&unsent.key.host);
        let place = host.place().map(|name| place(name, cx));
        let key = unsent.key.clone();
        self.line(cx)
            .id(("unsent", index))
            .test_support()
            .text_color(theme.sidebar_foreground)
            .map(|row| match is_current {
                true => row.bg(theme.sidebar_accent),
                false => row.hover(|row| row.bg(theme.list_hover)),
            })
            .child(boxed(Icon::Pencil.show(cx.space(0.95), cx.quiet()), cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(unsent.title.clone()),
            )
            .children(place.map(|place| place.max_w(cx.space(6.5)).text_size(cx.smaller())))
            .child(
                div()
                    .flex_none()
                    .max_w(cx.space(7.0))
                    .truncate()
                    .text_size(cx.smaller())
                    .text_color(cx.quiet())
                    .child(unsent.project.clone()),
            )
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Wanted::Open(key.clone()))))
            .on_mouse_down(
                MouseButton::Right,
                opens_menu(Subject::Session(unsent.key.clone()), cx),
            )
    }

    /// Says how many sessions need the user or do something. A click shows only those.
    fn summary(&self, cx: &mut Context<Self>) -> Option<Div> {
        let counts = &self.counts;
        let all = [
            (Only::In(State::Asks), counts.asks, "need you", "needs you"),
            (Only::In(State::Failed), counts.failed, "failed", "failed"),
            (Only::In(State::New), counts.new, "new", "new"),
            (Only::In(State::Works), counts.works, "working", "working"),
            (
                Only::WithBackground,
                counts.background,
                "in the background",
                "in the background",
            ),
        ];
        let shown = all
            .into_iter()
            .enumerate()
            .filter(|(_, (only, count, ..))| *count > 0 || self.wish.only == Some(*only));
        let chips: Vec<_> = shown
            .map(|(index, (only, count, many, one))| {
                let theme = cx.theme();
                let is_on = self.wish.only == Some(only);
                let text = if count == 1 { one } else { many };
                let sign = match only {
                    Only::In(state) => sign(state, cx.space(0.5), color(state, cx)),
                    Only::WithBackground => {
                        let icon = Icon::Start.show(cx.space(0.9), cx.quiet());
                        icon.into_any_element()
                    }
                };
                div()
                    .id(("only", index))
                    .test_support()
                    .h(cx.space(1.6))
                    .px(cx.space(0.3))
                    .flex()
                    .items_center()
                    .gap(cx.space(0.25))
                    .rounded(theme.radius)
                    .text_size(cx.smaller())
                    .text_color(theme.sidebar_foreground)
                    .when(is_on, |chip| chip.bg(theme.sidebar_accent))
                    .hover(|chip| chip.bg(theme.sidebar_accent))
                    .child(sign)
                    .child(format!("{count} {text}"))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_only(only, cx)))
            })
            .collect();
        (!chips.is_empty()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .px(cx.space(0.8))
                .pb(cx.space(0.4))
                .children(chips)
        })
    }

    /// Which devices aren't there.
    fn missing(&self, cx: &App) -> Vec<impl IntoElement + use<>> {
        let (instant, now) = (Instant::now(), Zoned::now());
        let hosts = self.hosts.read(cx).iter();
        let missing = hosts.filter(|host| !host.is_there(instant));
        let lines = missing.filter_map(|host| missing_line(host, &now));
        let lines = lines.enumerate().map(|(index, line)| {
            div()
                .id(("missing", index))
                .on_click(commands::run(commands::ShowDevices))
                .hover(|line| line.text_color(cx.theme().sidebar_foreground))
                .flex_none()
                .px(cx.space(1.1))
                .py(cx.space(0.4))
                .flex()
                .items_center()
                .gap(cx.space(0.4))
                .text_size(cx.smaller())
                .text_color(cx.quiet())
                .child(Icon::Device.show(cx.space(0.95), cx.quiet()))
                .child(div().min_w_0().truncate().child(line))
        });
        lines.collect()
    }

    /// The way to the prompts that start by themselves, as soon as there are some.
    fn automations(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let (count, stopped) = self.automations;
        let text = match count {
            0 => return None,
            1 => "1 automation".to_owned(),
            count => format!("{count} automations"),
        };
        let stopped = match stopped {
            0 => None,
            1 => Some("1 has stopped".to_owned()),
            stopped => Some(format!("{stopped} have stopped")),
        };
        let theme = cx.theme();
        let line = div()
            .id("automations")
            .test_support()
            .flex_none()
            .px(cx.space(1.1))
            .py(cx.space(0.5))
            .flex()
            .items_center()
            .gap(cx.space(0.4))
            .text_size(cx.smaller())
            .text_color(cx.quiet())
            .hover(|line| line.text_color(theme.sidebar_foreground))
            .on_click(commands::run(commands::ShowAutomations))
            .child(Icon::Clock.show(cx.space(0.95), cx.quiet()))
            .child(div().flex_1().min_w_0().truncate().child(text))
            .children(stopped.map(|text| div().flex_none().text_color(theme.danger).child(text)));
        Some(line)
    }

    fn empty(&self, cx: &App) -> Option<Div> {
        let mut rows = self.rows.iter();
        let has_sessions = rows.any(|row| !matches!(row, Row::Note(_)));
        // Mostly, that's over in a moment. If not, the list says what it waits for.
        let is_coming = !self.mentions.is_known();
        if has_sessions || is_coming || !self.unsent.is_empty() {
            return None;
        }
        let is_known = self.hosts.read(cx).here().sessions.is_complete;
        let text = if self.is_searching() {
            "Nothing found."
        } else if self.wish.only.is_some() {
            "Nothing at the moment."
        } else if self.wish.shows_archived {
            "There are no archived sessions."
        } else if is_known {
            "Your sessions will be here."
        } else {
            return None;
        };
        Some(
            div()
                .px(cx.space(1.1))
                .py(cx.space(0.6))
                .text_size(cx.small())
                .text_color(cx.quiet())
                .child(text),
        )
    }
}

/// `None` for this computer.
fn missing_line(host: &Host, now: &Zoned) -> Option<String> {
    let device = host.device.as_ref()?;
    let name = &device.name;
    if !matches!(host.connection, Connection::NoHost(_)) {
        return Some(format!("Connecting to {name}…"));
    }
    if host.is_locked_out() {
        return Some(format!("{name} doesn't let you in"));
    }
    let seen = device.seen.map(|seen| words::since(seen, now));
    Some(match seen {
        Some(seen) => format!("{name} isn't there, last seen {seen}"),
        None => format!("{name} isn't there"),
    })
}

/// What the user calls another device. It's wherever something could happen there.
pub fn place(name: &str, cx: &App) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(cx.space(0.25))
        .text_color(cx.quiet())
        .child(Icon::Device.show(cx.space(0.95), cx.quiet()))
        .child(div().min_w_0().truncate().child(name.to_owned()))
}

/// The colour of a state, everywhere in the window.
pub fn color(state: State, cx: &App) -> Hsla {
    let theme = cx.theme();
    match state {
        State::Asks => theme.warning,
        State::Failed | State::Damaged => theme.danger,
        State::Works | State::New => theme.primary,
        State::Quiet => theme.muted_foreground,
    }
}

/// The button that shows what's below a row, or hides it again. `need` is a sign for what's hidden.
fn opener(
    index: usize,
    number: usize,
    need: Option<State>,
    is_open: bool,
    tip: String,
    cx: &App,
) -> Button {
    let margin = cx.space(0.3);
    let arrow = if is_open { Icon::Down } else { Icon::Right };
    let need = need.map(|state| sign(state, cx.space(0.45), color(state, cx)));
    // Without a label, a screen reader says the same as the tooltip.
    Button::new(("toggle-below", index))
        .xsmall()
        .ghost()
        .tab_stop(false)
        .h(cx.space(LINE))
        .px(margin)
        .mx(-margin)
        .tooltip(tip)
        .aria_expanded(is_open)
        .children(need)
        .child(
            div()
                .text_size(cx.smaller())
                .font_weight(FontWeight::NORMAL)
                .text_color(cx.quiet())
                .child(number.to_string()),
        )
        .child(arrow.show(cx.space(0.8), cx.quiet()))
}

/// So that all signs in a column are in the middle of it.
pub fn boxed(mark: impl IntoElement, cx: &App) -> Div {
    div()
        .size(cx.space(SIGN))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(mark)
}

/// A small sign for a state. Each has a shape of its own, not only a colour.
pub fn sign(state: State, size: Pixels, color: Hsla) -> AnyElement {
    let dot = div().flex_none().size(size).rounded_full();
    match state {
        State::Asks => dot.size(size * 1.3).bg(color).into_any_element(),
        State::Works => dot
            .size(size * 1.3)
            .border_2()
            .border_color(color)
            .into_any_element(),
        State::New => dot.bg(color).into_any_element(),
        State::Failed => Icon::Warning.show(size * 2.0, color).into_any_element(),
        State::Damaged => Icon::Close.show(size * 1.8, color).into_any_element(),
        State::Quiet => dot.into_any_element(),
    }
}

/// Something is running next to the agent of a session, or has ended without a reason.
fn in_background(background: Background, cx: &App) -> Option<impl IntoElement> {
    match background {
        Background::Nothing => None,
        Background::Runs => Some(Icon::Start.show(cx.space(0.85), cx.quiet())),
        Background::HasEnded => Some(Icon::Warning.show(cx.space(0.95), color(State::Asks, cx))),
    }
}

/// Marks what an automation has made.
fn clock(index: usize, cx: &App) -> AnyElement {
    div()
        .id(("automatic", index))
        .test_support()
        .flex_none()
        .role(Role::Image)
        .aria_label("From an automation")
        .child(Icon::Clock.show(cx.space(0.85), cx.quiet()))
        .into_any_element()
}

/// Marks one that the user has archived, among others that they haven't.
fn in_archive(index: usize, cx: &App) -> AnyElement {
    div()
        .id(("in-archive", index))
        .test_support()
        .flex_none()
        .role(Role::Image)
        .aria_label("In the archive")
        .tooltip(explain("In the archive"))
        .child(Icon::Archive.show(cx.space(0.85), cx.quiet()))
        .into_any_element()
}

/// What the user should know about a session, and its colour.
fn warning(entry: &Entry, is_there: bool, cx: &App) -> Option<(SharedString, Hsla)> {
    let theme = cx.theme();
    match entry.state {
        _ if !is_there => None,
        State::Asks => Some(("needs you".into(), theme.warning)),
        State::Failed if !entry.is_read => Some(("failed".into(), theme.danger)),
        State::Damaged => Some(("damaged".into(), theme.danger)),
        _ => None,
    }
}

/// The sign in front of a title.
fn mark(entry: &Entry, cx: &App) -> Div {
    let color = color(entry.state, cx);
    let color = match entry.state == State::Failed && entry.is_read {
        true => color.opacity(0.6),
        false => color,
    };
    boxed(sign(entry.state, cx.space(0.55), color), cx)
}

impl Render for List {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.arrange(cx);
        if self.is_old && !self.is_selecting() && self.still.is_none() {
            self.still = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(STILL).await;
                let _ = this.update(cx, |this, cx| {
                    this.still = None;
                    cx.notify();
                });
            }));
        }
        if self.must_reveal {
            self.reveal_current();
        }
        let rows = uniform_list(
            "sessions",
            self.count(),
            cx.processor(|this, range: Range<usize>, window, cx| {
                let now = Zoned::now();
                let margin = cx.space(0.55);
                let rows = range.map(|index| {
                    let row = this.row(index, &now, window, cx);
                    div().w_full().px(margin).child(row)
                });
                rows.collect()
            }),
        );
        let search = Input::new(&self.search)
            .small()
            .cleanable(true)
            .prefix(Icon::Search.show(cx.space(1.0), cx.quiet()));
        div()
            .size_full()
            .flex()
            .flex_col()
            .key_context(commands::LIST)
            .on_action(cx.listener(|this, _: &commands::Previous, _, cx| this.choose(false, cx)))
            .on_action(cx.listener(|this, _: &commands::Next, _, cx| this.choose(true, cx)))
            .on_action(cx.listener(|this, _: &commands::Leave, window, cx| {
                this.end_search(window, cx);
                cx.emit(Wanted::Leave);
            }))
            .child(
                div()
                    .px(cx.space(0.8))
                    .pb(cx.space(0.6))
                    .flex()
                    .items_center()
                    .gap(cx.space(0.4))
                    .child(div().flex_1().min_w_0().child(search))
                    .child(
                        Button::new("new")
                            .icon(Icon::New.in_button())
                            .small()
                            .outline()
                            .tab_stop(false)
                            .tooltip(tip("New session", &commands::NewSession))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(Wanted::Start(HostId::here(), None));
                            })),
                    ),
            )
            .children(self.summary(cx))
            .child(
                self.with_keys(div(), cx)
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .on_mouse_move(cx.listener(|this, _, _, _| this.touched = Some(Instant::now())))
                    .children(self.empty(cx))
                    .child(rows.size_full().track_scroll(&self.scroll))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .left_auto()
                            .w(px(12.0))
                            .child(Scrollbar::vertical(&self.scroll)),
                    ),
            )
            .children(self.bar(cx))
            .children(self.missing(cx))
            .children(self.automations(cx))
            .children(self.menu(window))
    }
}

#[cfg(test)]
mod tests {
    use sepulkit_link::devices::Rights;

    use super::*;
    use crate::{
        host::Device,
        link::{Link, Update},
    };

    #[test]
    fn a_device_that_is_away_says_since_when() {
        let now: Zoned = "2026-06-10T15:00:00+00:00[UTC]".parse().unwrap();
        let device = Device {
            name: "server".into(),
            rights: Rights::Full,
            seen: Some("2026-06-10T14:05:00Z".parse().unwrap()),
            is_paired: true,
            address: None,
        };
        let mut host = Host::there(HostId::nobody(), Link::to_nowhere(), device);
        assert_eq!(missing_line(&host, &now).unwrap(), "Connecting to server…");
        host.take(Update::Connection(Connection::NoHost("It's off.".into())));
        assert_eq!(
            missing_line(&host, &now).unwrap(),
            "server isn't there, last seen 14:05"
        );
        let here = Host::new(HostId::here(), Link::to_nowhere());
        assert_eq!(missing_line(&here, &now), None);
    }
}
