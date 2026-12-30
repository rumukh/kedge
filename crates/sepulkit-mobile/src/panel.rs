//! A panel of an extension in a session: what it shows, and what the user does in it.
//!
//! The rules are those of the desktop app. What the user does goes out in this order, and what they
//! have written stays until the extension knows it. It never does anything itself: what the host has
//! to hear comes out of [`Panel::next_event`] and [`Panel::take_rows`].

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

use ahp_types::common::Uri;
use sepulkit_link::{
    client::Failure,
    extensions::{
        self, Changed, Confirmation, Event, PanelEvent, Place, ShowRows, confirmation,
        parts::{Board, Part},
        quoted,
    },
};
use sepulkit_panels::{
    given::Given,
    names::Written,
    outgoing::{Outgoing, Sending},
    reader::Shown,
};
use sepulkit_transcript::{
    document,
    parts::{Node, Picture, Sheet},
    safe,
};
use uuid::Uuid;

use crate::{
    message::{self, Did, PanelKey, Piece},
    pace::Pace,
    parts::{self, Hands},
    rows,
    talk::Names,
};

/// How often it can change on the screen.
const PAUSE: Duration = Duration::from_millis(50);

/// If one of so many rows around the visible ones is missing, the host gets asked for more.
const NEAR: usize = 25;
const AHEAD: usize = 100;

/// Fields keep what the user has written while their row isn't here. Nobody writes in this many.
const MOST_FIELDS: usize = 200;

/// If the extension doesn't keep up, more keys than these are lost.
const MOST_KEYS: usize = 20;

pub struct Panel {
    pub key: PanelKey,
    pub channel: Uri,
    shown: Arc<Shown>,
    sheet: Option<Arc<Sheet>>,
    names: Names,
    fields: HashMap<String, Field>,
    /// What the user has written before the app ended, by the IDs of the fields, until its field is
    /// here. A row in a long list only comes when somebody scrolls there.
    pub texts: BTreeMap<String, String>,
    hands: Hands,
    /// The board that the user has touched last.
    active: Option<String>,
    outgoing: Outgoing,
    /// What takes long, by the numbers from [`Outgoing`].
    slow: HashMap<u64, Event>,
    /// Which rows of the whole panel are on the screen.
    visible: Range<usize>,
    /// The rows of lists that the host knows somebody wants to see.
    wanted: BTreeMap<String, Vec<u32>>,
    /// The host is asked for rows.
    is_asking: bool,
    /// How often it was asked since the user has scrolled.
    asked: u32,
    /// Why the host doesn't say anything about it.
    trouble: Option<String>,
    failed: Option<Failed>,
    /// What needs a yes first, by the numbers from [`Outgoing`]. The user hears of one after the other.
    questions: BTreeMap<u64, (Event, Confirmation)>,
    /// It has been open for a while, and there's still nothing to see.
    pub is_late: bool,
    pub is_open: bool,
    /// The host keeps it up to date.
    pub is_followed: bool,
    /// Whether the host has answered that. Before, it takes no events for it, so they wait.
    pub is_opened: bool,
    pub early: Vec<(u64, PanelEvent)>,
    pub news: Pace,
    /// What Kotlin knows.
    told: Option<message::Panel>,
}

struct Field {
    given: Given,
    text: String,
    /// Another one whenever Kotlin has to show another text than the one that it has.
    version: u32,
    /// The number of the last text from Kotlin.
    seen: u32,
    /// Whoever writes on starts with an empty field.
    is_selected: bool,
}

impl Field {
    fn set(&mut self, text: String) {
        self.text = text;
        self.version += 1;
        self.is_selected = false;
    }
}

/// Why the last thing that the user wanted didn't work.
struct Failed {
    why: String,
    /// They have done more after that, and nothing has come of it.
    had_more: bool,
    /// The field with the text that the extension couldn't take. As long as it's still there, so is
    /// this.
    field: Option<String>,
}

impl Panel {
    pub fn new(key: PanelKey) -> Self {
        let name = &key.session.session;
        let channel = extensions::Panel {
            extension: &key.extension,
            panel: &key.panel,
            session: name.strip_prefix("ahp-session:/").unwrap_or(name),
        };
        Self {
            channel: channel.uri(),
            key,
            shown: Arc::default(),
            sheet: None,
            names: Names::default(),
            fields: HashMap::new(),
            texts: BTreeMap::new(),
            hands: Hands::default(),
            active: None,
            outgoing: Outgoing::default(),
            slow: HashMap::new(),
            visible: 0..0,
            wanted: BTreeMap::new(),
            is_asking: false,
            asked: 0,
            trouble: None,
            failed: None,
            questions: BTreeMap::new(),
            is_late: false,
            is_open: false,
            is_followed: false,
            is_opened: false,
            early: Vec::new(),
            news: Pace::new(PAUSE),
            told: None,
        }
    }

    /// Kotlin has nothing of it any more, or it never had.
    pub fn open(&mut self) {
        self.is_open = true;
        self.told = None;
        self.news.note();
    }

    /// Whether the extension doesn't know everything yet that the user has done here. It can only
    /// take that while the panel is open.
    pub fn is_waiting(&self) -> bool {
        !self.outgoing.is_empty()
    }

    /// Whether something of that hasn't gone out.
    pub fn has_waiting(&self) -> bool {
        self.outgoing.has_waiting()
    }

    fn control(&self, id: &str) -> Option<&Part> {
        Some(self.sheet.as_ref()?.control(id)?.1)
    }

    fn listens(&self, id: &str) -> bool {
        matches!(self.control(id), Some(Part::Input { listens: true, .. }))
    }

    // What the extension says.

    /// The extension wants it to look like this. With `is_start`, the host doesn't know which rows
    /// somebody wants to see.
    pub fn show(&mut self, shown: Arc<Shown>, is_start: bool) {
        if is_start {
            self.wanted.clear();
        }
        self.trouble = None;
        if let Some(sheet) = shown.sheet.clone() {
            if sheet.is_complete() || self.fields.len() > MOST_FIELDS {
                self.fields.retain(|id, _| sheet.control(id).is_some());
            }
            self.sheet = Some(sheet);
            self.make_fields();
        }
        self.shown = shown;
        self.sync();
        self.news.note();
    }

    pub fn set_trouble(&mut self, trouble: Option<String>) {
        self.trouble = trouble;
        self.news.note();
    }

    /// Every field that's here has a text, even if nobody has written in it yet.
    fn make_fields(&mut self) {
        let Some(sheet) = self.sheet.clone() else {
            return;
        };
        let mut back = Vec::new();
        for row in sheet.rows() {
            let document::Content::View(view) = &*row.content else {
                continue;
            };
            for control in &view.controls {
                let Part::Input {
                    id, value, listens, ..
                } = control
                else {
                    continue;
                };
                let old = self.texts.remove(id);
                let field = self.fields.entry(id.clone()).or_insert_with(|| {
                    let text = value.clone().unwrap_or_default();
                    let mut given = Given::default();
                    given.arrive(value.as_deref(), &text, *listens, true);
                    Field {
                        given,
                        text,
                        version: 1,
                        seen: 0,
                        is_selected: false,
                    }
                });
                if let Some(old) = old.filter(|old| *old != field.text) {
                    field.set(old.clone());
                    if *listens {
                        back.push((id.clone(), old));
                    }
                }
            }
        }
        for (id, text) in back {
            let value = Changed::Text(text);
            self.act(Event::Change { id, value }.into());
        }
    }

    /// Shows what the extension wants, wherever it knows what the user has done.
    fn sync(&mut self) {
        let Some(sheet) = &self.sheet else { return };
        for (id, field) in &mut self.fields {
            let Some((_, Part::Input { value, listens, .. })) = sheet.control(id) else {
                continue;
            };
            let is_settled = self.outgoing.is_settled(id);
            let text = field.text.clone();
            let new = field
                .given
                .arrive(value.as_deref(), &text, *listens, is_settled);
            if let Some(text) = new {
                field.set(text);
            }
        }
        let outgoing = &self.outgoing;
        self.hands.chosen.retain(|id, _| !outgoing.is_settled(id));
    }

    // What the user does.

    pub fn did(&mut self, what: Did) {
        match what {
            Did::Tap { id } => {
                if let Some(Part::Button {
                    disabled: false, ..
                }) = self.control(&id)
                {
                    self.act_once(Event::Click { id });
                }
            }
            Did::Check { id, is_checked } => self.choose(id, Changed::Checked(is_checked)),
            Did::Choose { id, value } => self.choose(id, Changed::Text(value)),
            Did::Select { list, key } => self.act_once(Event::Select { id: list, key }),
            Did::Cell {
                board,
                row,
                column,
                is_long,
            } => self.touch_cell(&board, Place(row, column), is_long),
            Did::Key { key } => self.press(key),
            Did::Write { id, text, number } => {
                let listens = self.listens(&id);
                if self.wrote(&id, &text, number) && listens {
                    let value = Changed::Text(text);
                    self.act(Event::Change { id, value }.into());
                }
            }
            Did::Submit { id, text, number } => {
                let listens = self.listens(&id);
                let is_new = self.fields.get(&id).is_some_and(|it| it.text != text);
                if !self.wrote(&id, &text, number) {
                    return;
                }
                if is_new && listens {
                    let (id, value) = (id.clone(), Changed::Text(text.clone()));
                    self.act(Event::Change { id, value }.into());
                }
                self.act(Event::Submit { id, value: text }.into());
            }
            Did::Refresh => self.act_once(Event::Refresh),
            Did::Answer { number, is_yes } => {
                if let Some((event, confirmed)) = self.questions.remove(&number)
                    && is_yes
                {
                    self.act(Sending {
                        event,
                        confirmed: Some(confirmed),
                    });
                }
            }
            Did::HideProblem => self.failed = None,
            Did::See {
                first,
                last,
                is_moved,
            } => {
                self.visible = first..last + 1;
                if is_moved {
                    self.asked = 0;
                }
                return;
            }
        }
        self.news.note();
    }

    /// The user has written this. Returns whether there's still such a field.
    fn wrote(&mut self, id: &str, text: &str, number: u32) -> bool {
        let Some(field) = self.fields.get_mut(id) else {
            return false;
        };
        field.text = text.to_owned();
        (field.seen, field.is_selected) = (number, false);
        true
    }

    /// Whoever taps twice wants it once.
    fn act_once(&mut self, event: Event) {
        if !self.outgoing.has(&event) {
            self.act(event.into());
        }
    }

    /// The user has chosen another value, and sees it at once.
    fn choose(&mut self, id: String, value: Changed) {
        self.hands.chosen.insert(id.clone(), value.clone());
        self.act(Event::Change { id, value }.into());
    }

    fn touch_cell(&mut self, id: &str, cell: Place, is_long: bool) {
        let Some(Part::Board(board)) = self.control(id) else {
            return;
        };
        if board.cell(cell).is_none() {
            return;
        }
        let hears = match is_long {
            true => board.right_clicks,
            false => board.clicks,
        };
        let selects = board.selects;
        if self.leads(id) {
            self.active = Some(id.to_owned());
        }
        self.hands.cursors.insert(id.to_owned(), cell);
        if selects {
            self.choose(id.to_owned(), Changed::Cell(cell));
        }
        if hears {
            self.act_once(Event::Cell {
                id: id.to_owned(),
                cell,
                right: is_long,
            });
        }
    }

    fn board(&self, id: &str) -> Option<&Board> {
        match self.control(id)? {
            Part::Board(board) => Some(board),
            _ => None,
        }
    }

    /// Whether the keys go to this board after somebody has touched it, see [`Board::claim`].
    fn leads(&self, id: &str) -> bool {
        let claim = |id: &str| self.board(id).map_or(0, Board::claim);
        let boards = self.sheet.as_ref().map_or(&[][..], |sheet| sheet.boards());
        boards.iter().all(|it| claim(it) <= claim(id))
    }

    /// The user has pressed a key, and it's about the board that they've touched last, or about the
    /// first one.
    fn press(&mut self, key: String) {
        let boards = self.sheet.as_ref().map_or(&[][..], |sheet| sheet.boards());
        let active = self.active.as_ref().filter(|id| boards.contains(id));
        let id = active.or_else(|| boards.iter().find(|id| self.leads(id)));
        let board = id.and_then(|id| self.board(id));
        let at = board.and_then(|board| Some((board, self.hands.cursor(board)?)));
        let event = match at {
            // It does the same as a tap.
            Some((board, cell)) if board.clicks && matches!(&*key, "Enter" | " ") => Event::Cell {
                id: board.id.clone(),
                cell,
                right: false,
            },
            at if self.shown.keys => Event::Key {
                key,
                typed: None,
                at: at.map(|(board, cell)| (board.id.clone(), cell)),
            },
            _ => return,
        };
        let is_key = |event: &Event| matches!(event, Event::Key { .. });
        match is_key(&event) {
            true if self.outgoing.count(is_key) < MOST_KEYS => self.act(event.into()),
            true => {}
            false => self.act_once(event),
        }
    }

    fn act(&mut self, sending: Sending) {
        self.forget_failure();
        if !matches!(sending.event, Event::Change { .. } | Event::Refresh) {
            self.tell_refused_texts();
        }
        self.outgoing.add(sending);
    }

    /// Unless it's about a text that's still there.
    fn forget_failure(&mut self) {
        let fields = &self.fields;
        self.failed.take_if(|failed| {
            let field = failed.field.as_ref().and_then(|id| fields.get(id));
            !field.is_some_and(|field| field.given.is_refused())
        });
    }

    /// Whatever the user does now is about what they see. So the extension has to know that, although
    /// it couldn't take it before. If it still can't, the user sees that nothing has come of it, and
    /// the next time, it happens all the same.
    fn tell_refused_texts(&mut self) {
        let sheet = self.sheet.as_ref();
        let mut texts = BTreeMap::new();
        for (id, field) in &mut self.fields {
            let is_there = sheet.is_some_and(|sheet| sheet.control(id).is_some());
            if is_there && self.outgoing.is_settled(id) && field.given.tell_again() {
                texts.insert(id.clone(), field.text.clone());
            }
        }
        for (id, text) in texts {
            let value = Changed::Text(text);
            self.outgoing.add(Event::Change { id, value }.into());
        }
    }

    // What the host has to hear.

    /// The next thing that can go out, with a number for [`Self::answered`].
    pub fn next_event(&mut self) -> Option<(u64, PanelEvent)> {
        let (number, sending) = self.outgoing.take()?;
        let event = PanelEvent {
            id: Uuid::new_v4(),
            channel: self.channel.clone(),
            event: sending.event,
            confirmed: sending.confirmed,
        };
        Some((number, event))
    }

    /// Whether it takes long by now.
    pub fn is_slow(&mut self, number: u64) -> bool {
        let Some(event) = self.outgoing.going(number).cloned() else {
            return false;
        };
        self.outgoing.is_slow(number);
        self.slow.insert(number, event);
        self.slow_changed();
        true
    }

    fn slow_changed(&mut self) {
        let clicks = self.slow.values().filter_map(|event| match event {
            Event::Click { id } => Some(id.clone()),
            _ => None,
        });
        self.hands.busy = clicks.collect::<HashSet<_>>();
        self.news.note();
    }

    /// Whatever has changed because of it is here already.
    pub fn answered(&mut self, number: u64, answer: Result<(), Failure>) {
        let Some(event) = self.outgoing.arrived(number) else {
            return;
        };
        if self.slow.remove(&number).is_some() {
            self.slow_changed();
        }
        match answer {
            Ok(()) => match &event {
                Event::Submit { id, value } => self.submitted(id, value),
                Event::Change { id, .. } => {
                    self.judged(id, number, false);
                    self.forget_failure();
                }
                _ => {}
            },
            // The host was restarted. The extension can hear the same text twice.
            Err(Failure::Unclear) if matches!(event, Event::Change { .. }) => {
                self.outgoing.again(number, event);
            }
            Err(problem) => match confirmation(&problem) {
                Some(confirmation) => {
                    self.questions.insert(number, (event, confirmation));
                }
                None => self.could_not(&event, number, &problem),
            },
        }
        self.sync();
        self.news.note();
    }

    fn could_not(&mut self, event: &Event, number: u64, problem: &Failure) {
        let (field, had_more) = match event {
            Event::Change { id, .. } => {
                self.judged(id, number, true);
                let Some(had_more) = self.outgoing.was_refused(id, number) else {
                    return;
                };
                (Some(id.clone()), had_more)
            }
            _ => (None, false),
        };
        self.failed = Some(Failed {
            why: safe::text(&problem.to_string()).into_owned(),
            had_more,
            field,
        });
    }

    /// The extension could take what the user has written there, or it couldn't.
    fn judged(&mut self, id: &str, number: u64, is_refused: bool) {
        let is_newest = self.outgoing.is_newest(id, number);
        let given = match self.control(id) {
            Some(Part::Input { value, .. }) => value.clone(),
            _ => None,
        };
        if let Some(field) = self.fields.get_mut(id) {
            field.given.judged(is_refused, is_newest, given.as_deref());
        }
    }

    /// The extension has got the text of a field that it doesn't listen to.
    fn submitted(&mut self, id: &str, text: &str) {
        let Some(Part::Input { value, listens, .. }) = self.control(id) else {
            return;
        };
        let (has_value, listens) = (value.is_some(), *listens);
        if let Some(field) = self.fields.get_mut(id)
            && !listens
            // Otherwise, the user has written something else in the meantime.
            && field.text == text
        {
            field.given.sent(text);
            if !has_value {
                field.version += 1;
                field.is_selected = true;
            }
        }
    }

    /// The rows that the host should send, if some are missing where the user is. Only once everything
    /// has gone out that they've done before. Otherwise, a tap could reach a row that isn't there any
    /// more. If it goes round in circles, more and more time has to pass before that.
    pub fn take_rows(&mut self) -> Option<(Duration, ShowRows)> {
        let sheet = self.sheet.as_ref().filter(|sheet| !sheet.is_complete())?;
        let has_more = self.outgoing.has_waiting() || !self.early.is_empty();
        if self.is_asking || self.visible.is_empty() || has_more {
            return None;
        }
        let Range { start, end } = self.visible;
        let around = |more: usize| start.saturating_sub(more)..end + more;
        if sheet.missing(&around(NEAR)).is_empty() {
            return None;
        }
        let rows = sheet.listed(&around(AHEAD));
        if rows == self.wanted {
            // They're on their way.
            return None;
        }
        self.wanted.clone_from(&rows);
        self.is_asking = true;
        self.asked += 1;
        let pause = match self.asked.saturating_sub(3) {
            0 => Duration::ZERO,
            more => Duration::from_millis(100) * 2_u32.pow(more.min(6)),
        };
        let rows = ShowRows {
            channel: self.channel.clone(),
            rows,
        };
        Some((pause, rows))
    }

    pub fn has_asked(&mut self, is_fine: bool) {
        self.is_asking = false;
        if !is_fine {
            self.wanted.clear();
        }
    }

    // What the user sees, and what has to be saved.

    /// What the user has written and that's nowhere else.
    pub fn written(&self) -> Vec<Written> {
        let here = self
            .fields
            .iter()
            .filter(|(id, field)| field.given.is_only_here(&field.text, self.listens(id)));
        let here = here.map(|(id, field)| (id, &field.text));
        let all: BTreeMap<_, _> = self.texts.iter().chain(here).collect();
        let written = all.into_iter().map(|(field, text)| Written {
            channel: self.channel.clone(),
            field: field.clone(),
            text: text.clone(),
        });
        written.collect()
    }

    /// A picture in it, by what Kotlin calls it.
    pub fn picture(&self, id: &str) -> Option<Arc<Picture>> {
        let rows = self.sheet.iter().flat_map(|sheet| sheet.rows());
        let mut pictures = rows.flat_map(|row| match &*row.content {
            document::Content::View(view) => parts::pictures(view),
            _ => Vec::new(),
        });
        pictures
            .find(|(it, _)| it == id)
            .map(|(_, picture)| picture)
    }

    /// Everything about it, if Kotlin doesn't know it yet.
    pub fn take_news(&mut self) -> Option<message::Panel> {
        let panel = self.look();
        if self.told.as_ref() == Some(&panel) {
            return None;
        }
        self.told = Some(panel.clone());
        Some(panel)
    }

    fn look(&mut self) -> message::Panel {
        let rows = self.sheet.clone().map(|sheet| {
            let mut pieces = Vec::new();
            for row in sheet.rows() {
                self.add_row(&mut pieces, &row);
            }
            pieces
        });
        let problem = self.trouble.clone().or_else(|| self.shown.problem.clone());
        let failed = self.failed.as_ref().map(|failed| {
            let more = " What you did after that wasn't done either.";
            format!("{}{}", failed.why, if failed.had_more { more } else { "" })
        });
        let question = self.questions.first_key_value();
        let question = question.map(|(number, (_, confirmation))| message::Question {
            number: *number,
            text: quoted(&safe::text(&confirmation.question)),
        });
        let fields = self.fields.iter().map(|(id, field)| {
            let field = message::Field {
                text: field.text.clone(),
                version: field.version,
                seen: field.seen,
                is_selected: field.is_selected,
            };
            (id.clone(), field)
        });
        message::Panel {
            title: safe::line(&self.shown.title),
            is_old: self.sheet.is_some() && problem.is_some(),
            problem: problem.map(|problem| safe::text(&problem).into_owned()),
            is_late: self.is_late && self.sheet.is_none(),
            rows,
            failed,
            question,
            is_refreshing: self.slow.values().any(|event| *event == Event::Refresh),
            hears_keys: self.sheet.is_some() && self.shown.keys,
            fields: fields.collect(),
        }
    }

    fn add_row(&mut self, pieces: &mut Vec<Piece>, row: &document::Row) {
        let view = match &*row.content {
            document::Content::View(view) => Some(view),
            _ => None,
        };
        if view.is_some_and(|view| view.root == Node::Missing) {
            match pieces.last_mut() {
                Some(Piece::Missing { count }) => *count += 1,
                _ => pieces.push(Piece::Missing { count: 1 }),
            }
            return;
        }
        let mut made = rows::row(row, self.names.number(row.key), &self.key.session.host);
        if let Some(view) = view {
            made.content = rows::Content::View {
                root: parts::node(view, &self.hands),
            };
        }
        match pieces.last_mut() {
            Some(Piece::Rows { rows }) => rows.push(made),
            _ => pieces.push(Piece::Rows { rows: vec![made] }),
        }
    }

    /// When there's something new to show.
    pub fn due(&self, now: Instant) -> Option<Instant> {
        self.news.due(now).filter(|_| self.is_open)
    }
}
