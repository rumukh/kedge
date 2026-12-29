//! A panel of an extension in a session: what it shows, and what the user does in it.
//!
//! What it shows arrives ready to be drawn. What the user does goes out, and the answer comes
//! whenever it comes. So nothing in here waits for an extension.

use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use ahp_types::common::Uri;
use futures_util::{
    FutureExt as _,
    future::{Either, Shared, select},
};
use gpui_kit::{
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    prelude::*,
    *,
};
use sepulkit_link::{
    client::Failure,
    extensions::{
        Changed, Confirmation, Event as Did, PANEL_EVENT, PanelEvent, Place as Cell, SHOW_ROWS,
        ShowRows, confirmation, parts::Part,
    },
};
use sepulkit_transcript::{
    document::Row,
    link::Target,
    parts::{Entry, Sheet},
    safe,
    view::{
        Scrolled, Transcript,
        icon::Icon,
        parts::{Control, Controls, Meaning},
    },
    want::Want,
};
use serde::de::IgnoredAny;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::{
    ask::ask,
    door::Door,
    field::{Field, Heard},
    held::Held,
    look::Look as _,
    menu::Menu,
    outgoing::{Outgoing, Sending},
    reader::Shown,
};

mod board;
mod controls;
#[cfg(test)]
mod tests;

/// What the user does looks as if it takes a while after this time, and what they do then doesn't
/// wait for it any longer.
const PATIENCE: Duration = Duration::from_millis(300);

/// The same for a panel that has nothing to show yet.
const LATE: Duration = Duration::from_secs(1);

/// If one of so many rows around the visible ones is missing, the host gets asked for more.
const NEAR: usize = 25;
const AHEAD: usize = 100;

/// Fields keep what the user has written while their row isn't here. Nobody writes in this many.
const MOST_FIELDS: usize = 200;

pub enum Event {
    /// The user wants to go there.
    Open(Target),
    /// The title or the problems are different now.
    Changed,
    /// What the user has written here is different now, or somebody else has it as well.
    Written,
}

pub struct Panel {
    /// See [`sepulkit_link::extensions::Panel`].
    channel: Uri,
    /// The name of its extension.
    extension: String,
    door: Door,
    /// As long as somebody looks at it, the extension keeps it up to date.
    following: Option<Task<()>>,
    /// The host has answered whether it's open now. Before that, it takes no events for it.
    opened: Option<Opened>,
    /// Nobody looks at it any more, but the extension doesn't have everything yet that the user has
    /// done here. It can only take that while the panel is open.
    is_leaving: bool,
    shown: Arc<Shown>,
    sheet: Option<Arc<Sheet>>,
    rows: Entity<Transcript>,
    fields: HashMap<String, Field>,
    /// What the user has written in an earlier window, until its field is here. A row in a long list
    /// only comes when somebody scrolls there.
    texts: BTreeMap<String, String>,
    /// What the user has chosen, until the extension knows it.
    chosen: HashMap<String, Changed>,
    /// Where the cursors of boards are, as far as the extension doesn't say it.
    cursors: HashMap<String, Cell>,
    /// The board that the user has touched last.
    active: Option<String>,
    menu: Option<Menu>,
    outgoing: Outgoing,
    /// What takes long, by the numbers from [`Outgoing`].
    slow: HashMap<u64, Did>,
    /// The rows of lists that the host knows somebody wants to see.
    wanted: BTreeMap<String, Vec<u32>>,
    asking: Option<Task<()>>,
    pace: Pace,
    /// Why the host doesn't say anything about it.
    trouble: Option<SharedString>,
    failed: Option<Failed>,
    /// The field in which the user has pressed Enter.
    enter: Held<String>,
    is_late: bool,
    _heard: [Subscription; 2],
}

type Opened = Shared<oneshot::Receiver<()>>;

/// Why the last thing that the user wanted didn't work.
struct Failed {
    why: SharedString,
    /// They have done more after that, and nothing has come of it.
    had_more: bool,
    /// The field with the text that the extension couldn't take. As long as it's still there, so is
    /// this.
    field: Option<String>,
}

/// Somebody who scrolls gets the rows at once. If that isn't the reason, more and more time passes
/// between two requests, so that nothing goes round in circles.
#[derive(Default)]
struct Pace {
    moves: usize,
    count: u32,
}

impl Pace {
    fn pause(&mut self, moves: usize) -> Duration {
        if self.moves != moves {
            *self = Self { moves, count: 0 };
        }
        self.count += 1;
        match self.count.saturating_sub(3) {
            0 => Duration::ZERO,
            more => Duration::from_millis(100) * 2_u32.pow(more.min(6)),
        }
    }
}

impl EventEmitter<Event> for Panel {}

impl Focusable for Panel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.rows.focus_handle(cx)
    }
}

impl Panel {
    /// `texts` is what the user has written there in an earlier window, by the IDs of the fields.
    pub fn new(
        channel: Uri,
        extension: &str,
        texts: BTreeMap<String, String>,
        door: Door,
        cx: &mut Context<Self>,
    ) -> Self {
        let controls = Rc::new(Hands(cx.weak_entity()));
        let rows = cx.new(|cx| Transcript::of_rows(controls, cx));
        let heard = [
            cx.subscribe(&rows, |_, _, want: &Want, cx| {
                if let Want::Open(target) = want {
                    cx.emit(Event::Open(target.clone()));
                }
            }),
            cx.subscribe(&rows, |this, _, _: &Scrolled, cx| this.look_for_rows(cx)),
        ];
        cx.on_release(|this, _| this.unsubscribe()).detach();
        Self {
            channel,
            extension: extension.to_owned(),
            door,
            following: None,
            opened: None,
            is_leaving: false,
            shown: Arc::default(),
            sheet: None,
            rows,
            fields: HashMap::new(),
            texts,
            chosen: HashMap::new(),
            cursors: HashMap::new(),
            active: None,
            menu: None,
            outgoing: Outgoing::default(),
            slow: HashMap::new(),
            wanted: BTreeMap::new(),
            asking: None,
            pace: Pace::default(),
            trouble: None,
            failed: None,
            enter: Held::default(),
            is_late: false,
            _heard: heard,
        }
    }

    pub fn channel(&self) -> &str {
        &self.channel
    }

    /// What the user sees of it.
    pub fn rows(&self) -> Vec<Row> {
        self.sheet
            .as_ref()
            .map_or_else(Vec::new, |sheet| sheet.rows())
    }

    /// How high all of it is.
    pub fn height(&self, cx: &App) -> Pixels {
        self.rows.read(cx).height()
    }

    /// Where a text is on the screen, for tests.
    pub fn place_of(&self, text: &str, cx: &App) -> Option<Point<Pixels>> {
        self.rows.read(cx).place_of(text)
    }

    /// The same for the cell of a board.
    pub fn place_of_cell(&self, board: &str, cell: Cell, cx: &App) -> Option<Point<Pixels>> {
        self.rows.read(cx).place_of_cell(board, cell)
    }

    /// The numbers of the ones on the screen.
    pub fn visible(&self, cx: &App) -> Range<usize> {
        self.rows.read(cx).visible()
    }

    /// Why the last thing that the user wanted didn't work.
    pub fn failed(&self) -> Option<&str> {
        Some(&self.failed.as_ref()?.why)
    }

    pub fn extension(&self) -> &str {
        &self.extension
    }

    /// Whether the user has done something here that has no answer yet.
    pub fn is_waiting(&self) -> bool {
        !self.outgoing.is_empty()
    }

    /// Whether the user would lose something without it.
    pub fn is_needed(&self, cx: &App) -> bool {
        self.is_waiting() || !self.texts(cx).is_empty()
    }

    fn listens(&self, id: &str) -> bool {
        matches!(self.control(id), Some(Part::Input { listens: true, .. }))
    }

    /// What the user has written and that's nowhere else, by the IDs of the fields.
    pub fn texts(&self, cx: &App) -> BTreeMap<String, String> {
        let written = self.fields.iter().filter_map(|(id, field)| {
            let text = field.text(cx);
            let is_only_here = field.given.is_only_here(&text, self.listens(id));
            is_only_here.then(|| (id.clone(), text))
        });
        self.texts.clone().into_iter().chain(written).collect()
    }

    /// Goes on with the texts from an earlier window. What isn't in there, the user has sent or
    /// removed.
    pub fn restore(
        &mut self,
        mut texts: BTreeMap<String, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old = self.texts(cx);
        self.texts.clear();
        for (id, field) in &self.fields {
            match (texts.remove(id), old.get(id)) {
                (Some(text), old) if old != Some(&text) => {
                    self.texts.insert(id.clone(), text);
                }
                (None, Some(_)) => field.go_on_with(field.given.last(), window, cx),
                _ => {}
            }
        }
        let here: Vec<String> = self.texts.keys().cloned().collect();
        self.texts.extend(texts);
        for id in here {
            self.put_back(&id, window, cx);
        }
    }

    /// Puts the text from an earlier window into its field.
    fn put_back(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let listens = self.listens(id);
        let (Some(field), Some(text)) = (self.fields.get(id), self.texts.remove(id)) else {
            return;
        };
        field.go_on_with(text, window, cx);
        if listens {
            // The field may just be drawn for the first time.
            let (id, text) = (id.to_owned(), field.text(cx));
            cx.defer_in(window, move |this, window, cx| {
                let value = Changed::Text(text);
                this.act(Did::Change { id, value }.into(), window, cx);
            });
        }
    }

    pub fn shown(&self) -> &Shown {
        &self.shown
    }

    /// Whether the user has asked for new data and it isn't here yet.
    pub fn is_refreshing(&self) -> bool {
        self.slow.values().any(|event| *event == Did::Refresh)
    }

    /// Somebody looks at it from now on.
    pub fn follow(&mut self, cx: &mut Context<Self>) {
        self.is_leaving = false;
        if self.following.is_some() {
            return;
        }
        let answer = self.door.subscribe(self.channel.clone());
        let (open, opened) = oneshot::channel::<()>();
        self.opened = Some(opened.shared());
        self.following = Some(cx.spawn(async move |this, cx| {
            let answer = answer.await;
            drop(open);
            let told = this.update(cx, |this, cx| {
                this.set_trouble(answer.err().map(|problem| problem.to_string()), cx);
            });
            if told.is_err() {
                return;
            }
            cx.background_executor().timer(LATE).await;
            let _ = this.update(cx, |this, cx| {
                this.is_late = true;
                cx.notify();
            });
        }));
    }

    /// Nobody looks at it any more. It stays as it is until somebody comes back.
    pub fn leave(&mut self) {
        self.is_leaving = true;
        self.close_if_done();
    }

    /// Only the answers say that everything has arrived.
    fn close_if_done(&mut self) {
        if self.is_leaving && self.outgoing.is_empty() {
            self.unsubscribe();
        }
    }

    fn unsubscribe(&mut self) {
        if self.following.take().is_some() {
            self.door.unsubscribe(&self.channel);
        }
    }

    pub fn set_trouble(&mut self, trouble: Option<String>, cx: &mut Context<Self>) {
        self.trouble = trouble.map(SharedString::from);
        cx.emit(Event::Changed);
        cx.notify();
    }

    /// The extension wants the panel to look like this. For `is_start`, see
    /// [`Update::Panel`](crate::reader::Update::Panel).
    pub fn show(
        &mut self,
        shown: Arc<Shown>,
        is_start: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_start {
            self.wanted.clear();
        }
        self.trouble = None;
        if let Some(sheet) = shown.sheet.clone() {
            let is_same = |old: &Arc<Sheet>| Arc::ptr_eq(old, &sheet);
            if !self.sheet.as_ref().is_some_and(is_same) {
                let rows = sheet.rows();
                self.rows.update(cx, |it, cx| it.show(rows, cx));
            }
            if sheet.is_complete() || self.fields.len() > MOST_FIELDS {
                self.fields.retain(|id, _| sheet.control(id).is_some());
            }
            if self
                .menu
                .as_ref()
                .is_some_and(|menu| sheet.control(&menu.id).is_none())
            {
                self.menu = None;
            }
            self.sheet = Some(sheet);
        }
        self.shown = shown;
        self.sync(window, cx);
        cx.emit(Event::Changed);
        cx.notify();
    }

    fn control(&self, id: &str) -> Option<&Part> {
        Some(self.sheet.as_ref()?.control(id)?.1)
    }

    /// Something that belongs to the panel itself has changed in this control.
    fn draw_again(&self, id: &str, cx: &mut Context<Self>) {
        let row = self.sheet.as_ref().and_then(|sheet| sheet.control(id));
        if let Some((row, _)) = row {
            self.rows.update(cx, |rows, cx| rows.draw_again(row, cx));
        }
    }

    // --- Rows of long lists

    /// The rows that the host should send, if some are missing where the user is.
    fn missing_rows(&self, cx: &App) -> Option<BTreeMap<String, Vec<u32>>> {
        let sheet = self.sheet.as_ref().filter(|sheet| !sheet.is_complete())?;
        let visible = self.rows.read(cx).visible();
        // Before the next layout, nobody knows where the user is.
        if visible.is_empty() {
            return None;
        }
        let around = |more: usize| visible.start.saturating_sub(more)..visible.end + more;
        if sheet.missing(&around(NEAR)).is_empty() {
            return None;
        }
        let rows = sheet.listed(&around(AHEAD));
        // Otherwise, they're on their way.
        (rows != self.wanted).then_some(rows)
    }

    /// Only once everything has gone out that the user has done before. Otherwise, a click could reach
    /// a row that isn't there any more.
    fn look_for_rows(&mut self, cx: &mut Context<Self>) {
        let is_busy = self.asking.is_some() || self.outgoing.has_waiting();
        if is_busy || self.missing_rows(cx).is_none() {
            return;
        }
        let pause = self.pace.pause(self.rows.read(cx).moves());
        self.asking = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(pause).await;
            let asked = this.update(cx, |this, cx| {
                let rows = this.missing_rows(cx);
                let rows = rows.filter(|_| !this.outgoing.has_waiting())?;
                this.wanted.clone_from(&rows);
                let request = ShowRows {
                    channel: this.channel.clone(),
                    rows,
                };
                Some(this.door.ask::<IgnoredAny>(SHOW_ROWS, &request))
            });
            let answer = match asked {
                Ok(Some(answer)) => Some(answer.await),
                Ok(None) => None,
                Err(_) => return,
            };
            let _ = this.update(cx, |this, cx| {
                this.asking = None;
                if let Some(Err(problem)) = answer {
                    tracing::warn!("no rows for a panel: {problem}");
                    this.wanted.clear();
                    return;
                }
                // The user may have gone on.
                this.look_for_rows(cx);
            });
        }));
    }

    // --- What the user does

    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.outgoing.has(&Did::Refresh) {
            self.act(Did::Refresh.into(), window, cx);
        }
    }

    fn act(&mut self, sending: Sending, window: &mut Window, cx: &mut Context<Self>) {
        self.forget_failure(cx);
        if !matches!(sending.event, Did::Change { .. } | Did::Refresh) {
            self.tell_refused_texts(cx);
        }
        self.outgoing.add(sending);
        self.send(window, cx);
    }

    /// Unless it's about a text that's still there.
    fn forget_failure(&mut self, cx: &mut Context<Self>) {
        let fields = &self.fields;
        let is_over = |failed: &mut Failed| {
            let field = failed.field.as_ref().and_then(|id| fields.get(id));
            !field.is_some_and(|field| field.given.is_refused())
        };
        if self.failed.take_if(is_over).is_some() {
            cx.notify();
        }
    }

    /// Whatever the user does now is about what they see. So the extension has to know that, although
    /// it couldn't take it before. If it still can't, the user sees that nothing has come of it, and
    /// the next time, it happens all the same.
    fn tell_refused_texts(&mut self, cx: &App) {
        let sheet = self.sheet.as_ref();
        let mut texts = BTreeMap::new();
        for (id, field) in &mut self.fields {
            let is_there = sheet.is_some_and(|sheet| sheet.control(id).is_some());
            if is_there && self.outgoing.is_settled(id) && field.given.tell_again() {
                texts.insert(id.clone(), field.text(cx));
            }
        }
        for (id, text) in texts {
            let value = Changed::Text(text);
            self.outgoing.add(Did::Change { id, value }.into());
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.following.is_none() && self.outgoing.has_waiting() {
            // Somebody has said yes to something after they had left.
            self.follow(cx);
            self.is_leaving = true;
        }
        while let Some((number, sending)) = self.outgoing.next() {
            let request = PanelEvent {
                id: Uuid::new_v4(),
                channel: self.channel.clone(),
                event: sending.event,
                confirmed: sending.confirmed,
            };
            let answer = self.door.ask::<IgnoredAny>(PANEL_EVENT, &request);
            let opened = self.opened.clone();
            let answer = Box::pin(async move {
                if let Some(opened) = opened {
                    let _ = opened.await;
                }
                answer.await
            });
            let event = request.event;
            cx.spawn_in(window, async move |this, cx| {
                let pause = cx.background_executor().timer(PATIENCE);
                let answer = match select(answer, pause).await {
                    Either::Left((answer, _)) => answer,
                    Either::Right(((), answer)) => {
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.is_slow(number, event, window, cx);
                        });
                        answer.await
                    }
                };
                let _ = this.update_in(cx, |this, window, cx| {
                    this.answered(number, answer.map(|_| ()), window, cx);
                });
            })
            .detach();
        }
        self.close_if_done();
        self.look_for_rows(cx);
    }

    fn is_slow(&mut self, number: u64, event: Did, window: &mut Window, cx: &mut Context<Self>) {
        self.outgoing.is_slow(number);
        self.slow_changed(&event, cx);
        self.slow.insert(number, event);
        self.send(window, cx);
    }

    fn slow_changed(&self, event: &Did, cx: &mut Context<Self>) {
        match event {
            Did::Click { id } => self.draw_again(id, cx),
            Did::Refresh => cx.emit(Event::Changed),
            _ => {}
        }
    }

    /// Whatever has changed because of it is here already.
    fn answered(
        &mut self,
        number: u64,
        answer: Result<(), Failure>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(event) = self.outgoing.arrived(number) else {
            return;
        };
        if self.slow.remove(&number).is_some() {
            self.slow_changed(&event, cx);
        }
        match answer {
            Ok(()) => match &event {
                Did::Submit { id, value } => self.submitted(id, value, window, cx),
                Did::Change { id, .. } => {
                    self.judged(id, number, false);
                    self.forget_failure(cx);
                }
                _ => {}
            },
            // The host was restarted. The extension can hear the same text twice.
            Err(Failure::Unclear) if matches!(event, Did::Change { .. }) => {
                self.outgoing.again(number, event);
            }
            Err(problem) => match confirmation(&problem) {
                Some(confirmation) => self.ask(event, confirmation, window, cx),
                None => self.could_not(&event, number, &problem),
            },
        }
        self.sync(window, cx);
        self.send(window, cx);
        cx.emit(Event::Written);
        cx.notify();
    }

    fn could_not(&mut self, event: &Did, number: u64, problem: &Failure) {
        let (field, had_more) = match event {
            Did::Change { id, .. } => {
                self.judged(id, number, true);
                let Some(had_more) = self.outgoing.was_refused(id, number) else {
                    return;
                };
                (Some(id.clone()), had_more)
            }
            _ => (None, false),
        };
        self.failed = Some(Failed {
            why: problem.to_string().into(),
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
            let given = given.map(|given| field.fitting(given));
            field.given.judged(is_refused, is_newest, given.as_deref());
        }
    }

    /// Something needs a yes first.
    fn ask(
        &self,
        event: Did,
        confirmation: Confirmation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let question = confirmation.question.clone();
        let sending = Sending {
            event,
            confirmed: Some(confirmation),
        };
        let answered = move |is_yes: bool, window: &mut Window, cx: &mut App| {
            if is_yes {
                let _ = this.update(cx, |this, cx| this.act(sending, window, cx));
            }
        };
        ask(&self.extension, &question, answered, window, cx);
    }

    fn click(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let event = Did::Click { id: id.to_owned() };
        // Whoever clicks twice wants it once.
        if !self.outgoing.has(&event) {
            self.act(event.into(), window, cx);
        }
    }

    /// The user has chosen another value, and sees it at once.
    fn choose(&mut self, id: &str, value: Changed, window: &mut Window, cx: &mut Context<Self>) {
        self.chosen.insert(id.to_owned(), value.clone());
        let id = id.to_owned();
        self.draw_again(&id, cx);
        self.act(Did::Change { id, value }.into(), window, cx);
    }

    fn choose_entry(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let event = Did::Select {
            id: entry.list.to_string(),
            key: entry.key.clone(),
        };
        if !self.outgoing.has(&event) {
            self.act(event.into(), window, cx);
        }
    }

    fn open_menu(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Part::Select { value, choices, .. }) = self.control(id) else {
            return;
        };
        let current = match self.chosen.get(id) {
            Some(Changed::Text(chosen)) => chosen,
            _ => value,
        };
        let choices = choices.iter().map(|choice| {
            let is_current = choice.value == *current;
            (choice.clone(), is_current)
        });
        let choices = choices.collect();
        let this = cx.weak_entity();
        let id: Rc<str> = id.into();
        let chosen = {
            let (this, id) = (this.clone(), id.clone());
            move |value: &str, window: &mut Window, cx: &mut App| {
                let value = Changed::Text(value.to_owned());
                let _ = this.update(cx, |this, cx| this.choose(&id, value, window, cx));
            }
        };
        let closed = {
            let id = id.clone();
            move |cx: &mut App| {
                let _ = this.update(cx, |this, cx| {
                    this.menu = None;
                    this.draw_again(&id, cx);
                });
            }
        };
        self.menu = Some(Menu::open(&id, choices, chosen, closed, window, cx));
        self.draw_again(&id, cx);
    }

    // --- Fields

    /// The field with this ID. It's made when it's needed for the first time.
    fn field(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<&mut Field> {
        let Some(Part::Input {
            value, multiline, ..
        }) = self.control(id)
        else {
            return None;
        };
        let (value, multiline) = (value.clone(), *multiline);
        let is_fitting = |field: &Field| field.has_lines() == multiline;
        if !self.fields.get(id).is_some_and(is_fitting) {
            // Another version can want more lines, or only one.
            let old = self.fields.remove(id);
            let this = cx.weak_entity();
            let heard = {
                let (this, id) = (this.clone(), id.to_owned());
                move |heard: Heard, window: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |this, cx| this.heard(&id, heard, window, cx));
                }
            };
            let mut field = Field::new(value, multiline, heard, window, cx);
            if let Some(old) = old {
                field.take_over(old, window, cx);
            }
            self.fields.insert(id.to_owned(), field);
            self.put_back(id, window, cx);
        }
        self.fields.get_mut(id)
    }

    fn heard(&mut self, id: &str, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Part::Input { listens, .. }) = self.control(id) else {
            return;
        };
        let listens = *listens;
        let id = id.to_owned();
        match heard {
            Heard::Looks => self.draw_again(&id, cx),
            Heard::Written(text) if listens => {
                let value = Changed::Text(text);
                self.act(Did::Change { id, value }.into(), window, cx);
            }
            Heard::Written(_) => cx.emit(Event::Written),
            Heard::Sent(value) => {
                if self.enter.is_pressed(id.clone(), Instant::now()) {
                    self.act(Did::Submit { id, value }.into(), window, cx);
                }
            }
            Heard::Focus => {
                // Whoever is fast may be somewhere else by now.
                let field = self.fields.get(&id);
                let is_there = field.is_some_and(|field| field.has_focus(window, cx));
                let row = self.sheet.as_ref().and_then(|sheet| sheet.control(&id));
                if let Some((row, _)) = row.filter(|_| is_there) {
                    self.rows.update(cx, |rows, cx| rows.reached(row, &id, cx));
                }
            }
        }
    }

    /// The extension has got the text of a field that it doesn't listen to.
    fn submitted(&mut self, id: &str, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Part::Input { value, listens, .. }) = self.control(id) else {
            return;
        };
        let (has_value, listens) = (value.is_some(), *listens);
        let Some(field) = self.fields.get_mut(id) else {
            return;
        };
        // Otherwise, the user has written something else in the meantime.
        if !listens && field.text(cx) == text {
            field.given.sent(text);
            if !has_value {
                field.select_all(window, cx);
            }
        }
    }

    /// Shows what the extension wants, wherever it knows what the user has done.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = self.sheet.clone() else {
            return;
        };
        for (id, field) in &mut self.fields {
            let Some((_, Part::Input { value, listens, .. })) = sheet.control(id) else {
                continue;
            };
            let is_settled = self.outgoing.is_settled(id) && !field.is_composing(cx);
            let text = field.text(cx);
            let value = value.clone().map(|value| field.fitting(value));
            let given = &mut field.given;
            if let Some(text) = given.arrive(value.as_deref(), &text, *listens, is_settled) {
                field.set(&text, window, cx);
            }
        }
        let outgoing = &self.outgoing;
        let known = self.chosen.extract_if(|id, _| outgoing.is_settled(id));
        let known: Vec<String> = known.map(|(id, _)| id).collect();
        for id in known {
            self.draw_again(&id, cx);
        }
    }

    // --- How it looks

    /// What's wrong with it, in the words of Sepulkit or in those of the extension.
    fn notes(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let shown = self.shown.problem.clone().map(SharedString::from);
        let is_old = self.sheet.is_some() && (self.trouble.is_some() || shown.is_some());
        let old = is_old.then_some("What you see here is from before that.");
        let first = self.trouble.clone().or(shown);
        let first = first.map(|text| self.note("problem", text, old, None, cx));
        let close = cx.listener(|this, _, _, cx| {
            this.failed = None;
            cx.notify();
        });
        let close = Button::new("close-problem")
            .ghost()
            .xsmall()
            .tab_stop(false)
            .icon(Icon::Cross.in_button())
            .on_click(close);
        let failed = self.failed.as_ref().map(|failed| {
            let more = "What you did after that wasn't done either.";
            let more = failed.had_more.then_some(more);
            self.note("failed", failed.why.clone(), more, Some(close), cx)
        });
        first.into_iter().chain(failed).collect()
    }

    fn note(
        &self,
        id: &'static str,
        text: SharedString,
        more: Option<&'static str>,
        close: Option<Button>,
        cx: &App,
    ) -> Div {
        let theme = cx.theme();
        let text: SharedString = safe::text(&text).into_owned().into();
        div().flex_none().child(
            div()
                .id(id)
                .max_h(cx.space(10.0))
                .overflow_y_scroll()
                .px(cx.space(0.9))
                .py(cx.space(0.5))
                .bg(theme.warning.opacity(0.09))
                .border_b_1()
                .border_color(theme.border)
                .text_size(cx.small())
                .flex()
                .items_start()
                .gap(cx.space(0.5))
                .child(Icon::Warning.show(cx.space(1.1), theme.warning))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(text)
                        .children(more.map(|more| div().text_color(cx.quiet()).child(more))),
                )
                .children(close),
        )
    }
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_problem = self.trouble.is_some() || self.shown.problem.is_some();
        let instead = match &self.sheet {
            Some(sheet) if sheet.is_empty() => Some("There's nothing in here at the moment."),
            None if self.is_late && !has_problem => Some("Waiting for the extension …"),
            _ => None,
        };
        let instead = instead.map(|text| {
            div()
                .p(cx.space(0.9))
                .text_size(cx.small())
                .text_color(cx.quiet())
                .child(text)
        });
        let rows = instead.is_none().then(|| self.rows.clone());
        div()
            .on_key_up(cx.listener(|this, _, _, _| this.enter.release()))
            .size_full()
            .flex()
            .flex_col()
            .children(self.notes(cx))
            .child(div().flex_1().min_h_0().children(instead).children(rows))
    }
}

/// What the rows of a panel use to reach it.
struct Hands(WeakEntity<Panel>);

impl Controls for Hands {
    fn show(&self, control: Control, window: &mut Window, cx: &mut App) -> AnyElement {
        let shown = self
            .0
            .update(cx, |panel, cx| panel.show_control(&control, window, cx));
        shown.unwrap_or_else(|_| div().into_any_element())
    }

    fn reach(&self, control: &Part, window: &mut Window, cx: &mut App) {
        if let Part::Input { id, .. } = control {
            let _ = self.0.update(cx, |panel, cx| {
                if let Some(field) = panel.field(id, window, cx) {
                    field.focus(window, cx);
                }
            });
        }
    }

    fn press(&self, control: &Part, window: &mut Window, cx: &mut App) {
        let _ = self
            .0
            .update(cx, |panel, cx| panel.press(control, window, cx));
    }

    fn choose(&self, entry: &Entry, window: &mut Window, cx: &mut App) {
        let _ = self
            .0
            .update(cx, |panel, cx| panel.choose_entry(entry, window, cx));
    }

    fn cursor(&self, board: &str, cx: &App) -> Option<Cell> {
        self.0.upgrade()?.read(cx).cursor(board)
    }

    fn leads(&self, board: &str, cx: &App) -> bool {
        let panel = self.0.upgrade();
        panel.is_some_and(|panel| panel.read(cx).leads(board))
    }

    fn go_to(&self, board: &str, cell: Cell, window: &mut Window, cx: &mut App) {
        let _ = self.0.update(cx, |panel, cx| {
            if panel.leads(board) {
                panel.go_to(board, cell, window, cx);
            }
        });
    }

    fn click(&self, board: &str, cell: Cell, is_right: bool, window: &mut Window, cx: &mut App) {
        let _ = self.0.update(cx, |panel, cx| {
            panel.click_cell(board, cell, is_right, window, cx);
        });
    }

    fn hears_keys(&self, cx: &App) -> bool {
        let panel = self.0.upgrade();
        panel.is_some_and(|panel| panel.read(cx).hears_keys())
    }

    fn meaning(&self, key: &Keystroke, board: Option<&str>, cx: &App) -> Meaning {
        let panel = self.0.upgrade();
        panel.map_or(Meaning::Nothing, |panel| panel.read(cx).meaning(key, board))
    }

    fn key(&self, key: &KeyDownEvent, board: Option<&str>, window: &mut Window, cx: &mut App) {
        let _ = self
            .0
            .update(cx, |panel, cx| panel.press_key(key, board, window, cx));
    }
}
