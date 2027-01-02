//! A turn as rows: what started it, what the agent did, and what it took.

use std::{ops::Range, slice, sync::Arc};

use ahp_types::state::{
    ActiveTurn, Message, MessageKind, ResponsePart, Turn as EndedTurn, TurnState, UsageInfo,
};
use jiff::Timestamp;
use sepulkit_link::extension::{self, UsageExtra};

use super::{
    Around, Models, Sent, Wish,
    copy::{Copy, Piece},
    item::{self, About, Context, Group, Item, Kind, Opened},
    outcome::{self, Outcome},
    prompt,
    row::{Content, End, Footer, Frame, Gap, Key, Line, Place, Row, Time, What, Working},
};
use crate::{
    call::{Status, Tool},
    drawings::Subject,
    gallery::{self, Gallery, Image},
    recording::Recording,
    rich::Rich,
    safe, words,
};

/// From this many lines on, what the agent did becomes a group.
const LEAST_IN_GROUP: usize = 3;

/// How many failures of a closed group are shown. The others are only counted.
const MOST_PROBLEMS: usize = 3;

/// The same for recordings.
const MOST_RECORDINGS: usize = 3;

/// A turn, whether it's over or not.
pub struct View<'a> {
    pub id: &'a str,
    pub started_at: Option<&'a str>,
    pub message: &'a Message,
    pub parts: &'a [ResponsePart],
    pub usage: Option<&'a UsageInfo>,
    /// Missing while the agent works.
    pub end: Option<TurnState>,
    pub took: Option<i64>,
}

impl<'a> View<'a> {
    pub fn ended(turn: &'a EndedTurn) -> Self {
        Self {
            id: &turn.id,
            started_at: turn.started_at.as_deref(),
            message: &turn.message,
            parts: &turn.response_parts,
            usage: turn.usage.as_ref(),
            end: Some(turn.state),
            took: turn.duration,
        }
    }

    pub fn active(turn: &'a ActiveTurn) -> Self {
        Self {
            id: &turn.id,
            started_at: Some(&turn.started_at),
            message: &turn.message,
            parts: &turn.response_parts,
            usage: turn.usage.as_ref(),
            end: None,
            took: None,
        }
    }
}

/// How a turn was when it had ended. If that's the same, nothing in it can be different.
#[derive(Clone, Debug, PartialEq)]
struct Seen {
    parts: usize,
    end: TurnState,
    took: Option<i64>,
}

pub struct Turn {
    /// Its number in keys.
    pub number: u32,
    pub id: String,
    /// How many rows it has in the list.
    pub count: usize,
    pub is_by_user: bool,
    is_last: bool,
    seen: Option<Seen>,
    message: Arc<Message>,
    since: Option<Timestamp>,
    usage: Option<UsageInfo>,
    /// The user wants to stop it.
    stop: Option<Sent>,
    failures: usize,
    /// Which item says what has come of it.
    outcome: Option<usize>,
    pub items: Vec<Item>,
    next_part: u32,
    /// The parts before this one are at the same place as in the last layout.
    moved: usize,
    // What was made in the last layout.
    prompt: Vec<Row>,
    chunks: Vec<Chunk>,
    /// The footer, or what it does at the moment.
    end: Option<Row>,
    /// Nothing has changed since a search got a [`Copy`] of it.
    pub is_copied: bool,
    /// It has to be laid out again.
    pub is_stale: bool,
}

/// Rows that were made together: those of one part, or of several steps in a row.
struct Chunk {
    items: Range<usize>,
    /// It's at the end of a turn that isn't over.
    is_last: bool,
    count: usize,
    last: Option<Row>,
    head: Option<Head>,
}

/// What stands for several steps, whether they're visible or not.
#[derive(Clone)]
struct Head {
    line: Row,
    /// The images that the agent has looked at.
    images: Option<Row>,
    /// The recordings that it has heard, if the group is closed.
    recordings: Option<Row>,
}

impl Turn {
    pub fn new(number: u32, view: &View) -> Self {
        Self {
            number,
            id: view.id.to_owned(),
            count: 0,
            is_by_user: view.message.origin.kind == MessageKind::User,
            is_last: false,
            seen: None,
            message: Arc::new(view.message.clone()),
            since: view.started_at.and_then(|at| at.parse().ok()),
            usage: None,
            stop: None,
            failures: 0,
            outcome: None,
            items: Vec::new(),
            next_part: 0,
            moved: 0,
            prompt: Vec::new(),
            chunks: Vec::new(),
            end: None,
            is_copied: false,
            is_stale: true,
        }
    }

    /// What a search has to know about it.
    pub fn copy(&mut self) -> Copy {
        self.is_copied = true;
        Copy::new(self.number, self.message.clone(), &self.items)
    }

    /// The part that AHP calls that, or else the prompt.
    pub fn piece(&self, part: Option<&str>) -> Piece {
        let item = part.and_then(|part| self.items.iter().find(|item| item.is_called(part)));
        match item {
            Some(item) => Piece::of_item(self.number, item),
            None => Piece::of_prompt(self.number, self.message.clone()),
        }
    }

    /// Where it begins.
    pub fn start(&self) -> Key {
        prompt::key(self.number, 0)
    }

    /// The line that stands for this item and its neighbours, if they are a group.
    pub fn group_of(&self, item: usize) -> Option<Key> {
        let chunk = self.chunks.iter().find(|it| it.items.contains(&item))?;
        chunk.head.as_ref().map(|head| head.line.key)
    }

    pub fn is_live(&self) -> bool {
        self.seen.is_none()
    }

    /// Returns whether anything is different.
    pub fn update(&mut self, view: &View, is_last: bool) -> bool {
        let seen = view.end.map(|end| Seen {
            parts: view.parts.len(),
            end,
            took: view.took,
        });
        let was_last = std::mem::replace(&mut self.is_last, is_last);
        let has_moved = was_last != is_last;
        if seen.is_some() && seen == self.seen {
            if has_moved {
                self.forget_ends();
            }
            return self.look_again(view) || has_moved;
        }
        let is_live = view.end.is_none();
        let mut has_changed = has_moved || seen != self.seen;
        if has_changed {
            self.forget_ends();
        }
        self.seen = seen;
        if view.usage != self.usage.as_ref() {
            self.usage = view.usage.cloned();
            has_changed = true;
        }
        let items = item::update(&mut self.items, &mut self.next_part, view.parts, is_live);
        self.moved = self.moved.min(items.moved);
        let failures = self.items.iter().filter(|item| item.is_failure()).count();
        if !is_live || failures != self.failures {
            // It's over, or it was over and goes on.
            self.stop = None;
        }
        self.failures = failures;
        // If it has gone on after a failure, it can have several. Then only the last one counts.
        self.outcome = self.items.iter().rposition(|item| item.outcome().is_some());
        for item in &mut self.items[..self.outcome.unwrap_or_default()] {
            has_changed |= item.set_outdated(true);
        }
        has_changed || items.has_changed
    }

    /// Whoever comes back later gets to know what Sepulkit was still looking for when the turn was over, and what
    /// somebody has taken back since then. Returns whether something is different.
    fn look_again(&mut self, view: &View) -> bool {
        let index = self.outcome.filter(|index| {
            let outcome = self.items[*index].outcome();
            outcome.is_some_and(|outcome| {
                let list = outcome::list_of(&view.parts[*index]);
                outcome.summary.is_looking || list != Some(&outcome.summary.list)
            })
        });
        index.is_some_and(|index| self.items[index].update(&view.parts[index], false))
    }

    /// Whether somebody has taken something back in it since the last time.
    pub fn take_new_list(&mut self) -> bool {
        let item = self.outcome.and_then(|index| self.items.get_mut(index));
        item.is_some_and(|item| std::mem::take(&mut item.has_new_list))
    }

    /// Lists that are open have to be made again. Returns whether there are any.
    pub fn forget_lists(&mut self) -> bool {
        self.forget_items(|item| item.outcome().is_some() && !item.used().is_empty())
    }

    /// What the user can decide has to be made again. Returns whether there can be anything.
    pub fn forget_decisions(&mut self) -> bool {
        // In all other turns, everything is decided.
        if self.is_last {
            let items = self.items.iter_mut();
            let open = items.filter(|item| item.needs_decision());
            open.for_each(Item::forget);
        }
        self.is_last
    }

    /// How it can go on after a failure depends on the turn, and so do the words for what has come of it.
    fn forget_ends(&mut self) {
        let is_end = |item: &&mut Item| item.is_failure() || item.outcome().is_some();
        self.items.iter_mut().filter(is_end).for_each(Item::forget);
    }

    /// The rows that say what has come of it have to be made again. Returns whether there are any.
    pub fn forget_outcome(&mut self) -> bool {
        self.forget_items(|item| item.outcome().is_some())
    }

    /// What has come of it, if it says that.
    pub fn outcome(&self) -> Option<&Outcome> {
        self.items.get(self.outcome?)?.outcome()
    }

    /// Whether a later turn says what has come of this one, too.
    pub fn set_outdated(&mut self, is_outdated: bool) {
        if let Some(outcome) = self.outcome {
            self.is_stale |= self.items[outcome].set_outdated(is_outdated);
        }
    }

    /// The first call that waits for an answer.
    pub fn question(&self) -> Option<Key> {
        let asks = |item: &&Item| matches!(&item.kind, Kind::Call(call) if call.asks());
        let item = self.items.iter().find(asks)?;
        Some(item.key(self.number, Place::Choice))
    }

    /// The failure that has ended it, if nothing has come after that.
    fn failure(&mut self) -> Option<&mut Item> {
        let seen = self.seen.as_ref();
        let has_failed = seen.is_some_and(|seen| seen.end == TurnState::Error);
        let mut failures = self.items.iter_mut().filter(|item| item.is_failure());
        failures.next_back().filter(|_| self.is_last && has_failed)
    }

    /// The user has decided something. `id` is the one of a call or of the turn, and `problem` is
    /// why it didn't get to the host. Returns whether anything is different now.
    pub fn sent(&mut self, id: &str, wish: Wish, problem: Option<String>) -> bool {
        let item = match wish {
            _ if !self.is_last => None,
            Wish::Approve | Wish::Deny => self.items.iter_mut().find(|item| item.asks_about(id)),
            _ if self.id != id => None,
            Wish::Resume => self.failure(),
            Wish::Stop => {
                return self.is_live() && Sent::replace(&mut self.stop, wish, problem);
            }
        };
        item.is_some_and(|item| item.sent(wish, problem))
    }

    /// The rows that are made of this content have to be made again. Returns whether there are
    /// any.
    pub fn forget_content(&mut self, content: &str) -> bool {
        let mut has_any = false;
        for item in self.items.iter_mut().filter(|item| item.uses(content)) {
            item.forget();
            has_any = true;
        }
        has_any
    }

    /// The same for rows with something that an extension has drawn or could draw.
    pub fn forget_subjects(&mut self, subjects: &[Arc<Subject>]) -> bool {
        let is_it = |subject: &Arc<Subject>| subjects.contains(subject);
        self.forget_items(|item| item.subjects().iter().any(is_it))
    }

    /// The same for what the user sees of tools, and for code in these languages.
    pub fn forget_drawings(&mut self, has_views: bool, languages: &[String]) -> bool {
        self.forget_items(|item| item.has_drawings(has_views, languages))
    }

    fn forget_items(&mut self, is_it: impl Fn(&Item) -> bool) -> bool {
        let mut has_any = false;
        for item in self.items.iter_mut().filter(|item| is_it(item)) {
            item.forget();
            has_any = true;
        }
        has_any
    }

    /// Finds the last call of each tool that has something for the user.
    fn find_newest(&mut self, is_off: bool) {
        let mut tools: Vec<String> = Vec::new();
        for item in self.items.iter_mut().rev() {
            let Kind::Call(call) = &item.kind else {
                continue;
            };
            let view = call.view.as_ref().filter(|_| !is_off);
            let is_newest = view.is_some_and(|view| !tools.contains(&view.tool));
            if is_newest {
                tools.extend(view.map(|view| view.tool.clone()));
            }
            item.set_newest(is_newest);
        }
    }

    /// The rows of the part with this key have to be made again.
    pub fn forget(&mut self, key: Key) {
        if let Place::Prompt(_) = key.place {
            self.prompt.clear();
        } else if let Some(item) = self.items.iter_mut().find(|item| item.part == key.part) {
            item.forget();
        }
    }

    /// Makes all rows, but skips those at the start that are the same as the last time. Returns
    /// how many these are, and all others.
    pub fn lay_out(&mut self, around: &mut Around) -> (usize, Vec<Row>) {
        self.is_copied = false;
        self.find_newest(around.drawings.is_off);
        let id = self.id.clone();
        let context = &mut Context {
            turn: self.number,
            turn_id: &id,
            open: Opened::These(&around.open),
            closed: &around.closed,
            contents: &mut around.contents,
            drawings: &around.drawings,
            failure: self.failure().map(|item| item.part),
            is_last: self.is_last,
            device: around.device.as_deref(),
            is_view_only: around.is_view_only,
            offers_all: around.offers_all,
            undos: &around.undos,
            version: around.version.as_deref(),
        };
        let moved = std::mem::replace(&mut self.moved, usize::MAX);
        let old = std::mem::take(&mut self.chunks);
        let mut rows = Rows::default();
        // Whether everything so far is the same as the last time.
        let mut is_same = !self.prompt.is_empty();
        if is_same {
            rows.keep(self.prompt.len(), self.prompt.last());
        } else {
            let is_open = context.open.contains(&prompt::key(self.number, 0));
            self.prompt = prompt::rows(self.number, &self.message, self.since, is_open);
            rows.add(&self.prompt, 0);
        }

        let mut at = 0;
        while at < self.items.len() {
            let steps = self.items[at..].iter();
            let count = steps
                .take_while(|item| item.is_step() || item.is_invisible())
                .count();
            let end = at + count.max(1);
            let is_last = count > 0 && self.is_live() && end == self.items.len();
            let before = old.get(self.chunks.len());
            let before = before.filter(|chunk| is_same && chunk.items == (at..end) && end <= moved);
            is_same = before.is_some_and(|chunk| {
                let mut items = self.items[at..end].iter();
                chunk.is_last == is_last && !items.any(|item| item.has_changed)
            });
            let start = rows.count();
            let mut head = None;
            if let Some(chunk) = before.filter(|_| is_same) {
                rows.keep(chunk.count, chunk.last.as_ref());
                head = chunk.head.clone();
            } else if count > 0 {
                let line = group(&self.items[at..end], is_last);
                head = line.map(|line| {
                    let key = self.items[at].key(self.number, Place::Group);
                    let is_open = context.open.contains(&key);
                    let line = Content::Line(Line {
                        is_open: Some(is_open),
                        ..line
                    });
                    let old = || old.iter().filter_map(|chunk| chunk.head.as_ref());
                    let images = self.strip(at..end).map(|images| {
                        let key = self.items[at].key(self.number, Place::Strip);
                        other(key, images, old().filter_map(|head| head.images.as_ref()))
                    });
                    let recordings = self.heard(at..end).filter(|_| !is_open);
                    let recordings = recordings.map(|heard| {
                        let key = self.items[at].key(self.number, Place::AllRecordings);
                        let old = old().filter_map(|head| head.recordings.as_ref());
                        other(key, heard, old)
                    });
                    Head {
                        line: other(key, line, old().map(|head| &head.line)),
                        images,
                        recordings,
                    }
                });
                self.lay_out_steps(at..end, head.as_ref(), is_last, context, &mut rows);
            } else {
                // It may have been a step until it returned something for the user.
                self.items[at].set_group(Group::None);
                let (made, same) = self.items[at].rows(context);
                match before {
                    Some(_) if same > 0 => {
                        rows.keep(same, made[..same].last());
                        rows.go_on(&made[same..]);
                    }
                    _ => rows.add(made, 0),
                }
            }
            let count = rows.count() - start;
            self.chunks.push(Chunk {
                items: at..end,
                is_last,
                count,
                last: rows.last().filter(|_| count > 0).cloned(),
                head,
            });
            at = end;
        }

        let (place, content) = match &self.seen {
            None => (Place::Working, self.working(around)),
            Some(seen) => (Place::Footer, self.footer(seen, &around.models)),
        };
        let key = Key {
            turn: self.number,
            part: 0,
            place,
        };
        self.end = content.map(|content| other(key, content, self.end.iter()));
        rows.add(self.end.as_slice(), 0);
        (rows.kept, rows.rows)
    }

    /// All images that the agent has looked at in these steps.
    fn strip(&self, items: Range<usize>) -> Option<Content> {
        let images = self.items[items].iter().flat_map(Item::images);
        let images: Vec<Image> = images.cloned().collect();
        let kind = gallery::Kind::Strip;
        (!images.is_empty()).then_some(Content::Images(Gallery { kind, images }))
    }

    /// The same for the recordings that it has heard. There can be a hundred, so these are only the newest ones.
    fn heard(&self, items: Range<usize>) -> Option<Content> {
        let all: Vec<&Recording> = self.items[items]
            .iter()
            .flat_map(Item::recordings)
            .collect();
        let hidden = all.len().saturating_sub(MOST_RECORDINGS);
        (!all.is_empty()).then(|| Content::Recordings {
            recordings: all[hidden..].iter().map(|it| (*it).clone()).collect(),
            hidden,
        })
    }

    /// The rows of several steps in a row, below what stands for their group, if they are one.
    fn lay_out_steps(
        &mut self,
        items: Range<usize>,
        head: Option<&Head>,
        is_last: bool,
        context: &mut Context,
        rows: &mut Rows,
    ) {
        if let Some(head) = head {
            rows.add(slice::from_ref(&head.line), 0);
            rows.add(head.images.as_slice(), 1);
            rows.add(head.recordings.as_slice(), 1);
        }
        let is_open = head.is_none_or(|head| context.open.contains(&head.line.key));
        let level = head.is_some().into();
        let group = match head {
            None => Group::None,
            Some(_) if is_open => Group::Open,
            Some(_) => Group::Closed,
        };
        let visible = match is_open {
            true => vec![true; items.len()],
            false => outstanding(&self.items[items.clone()], self.number, context, is_last),
        };
        for (item, is_visible) in self.items[items].iter_mut().zip(visible) {
            item.set_group(group);
            if is_visible && !item.is_invisible() {
                rows.add(item.rows(context).0, level);
            } else {
                item.hide();
            }
        }
    }

    fn working(&self, around: &Around) -> Option<Content> {
        let (is_stopping, problem) = Sent::progress(&self.stop, Wish::Stop);
        Some(Content::Working(Working {
            turn: self.id.clone(),
            activity: around.activity.as_deref().map(safe::title),
            since: self.since,
            asks: self.question().is_some(),
            is_view_only: around.is_view_only,
            is_stopping,
            has_stop: !around.hides_stop && !around.is_view_only,
            problem,
        }))
    }

    fn footer(&self, seen: &Seen, models: &Models) -> Option<Content> {
        let last = self.items.iter().rfind(|item| item.outcome().is_none());
        let last_note = last.and_then(|item| match &item.kind {
            Kind::Note(_, about) => Some(*about),
            _ => None,
        });
        let end = match seen.end {
            TurnState::Complete if last_note == Some(About::Steering) => End::Steered,
            TurnState::Cancelled if last_note == Some(About::Unfinished) => End::Unfinished,
            TurnState::Complete => End::Done,
            TurnState::Cancelled => End::Stopped,
            TurnState::Error => End::Failed,
        };
        let usage = self.usage.as_ref();
        let model = usage.and_then(|usage| usage.model.as_ref());
        let model = model.or(self.message.model.as_ref().map(|model| &model.id));
        let mut parts: Vec<String> = Vec::new();
        parts.extend(model.map(|id| safe::title(models.get(id).unwrap_or(id))));
        parts.extend(seen.took.map(words::duration));
        let extra: Option<UsageExtra> =
            usage.and_then(|usage| extension::from_meta(usage.meta.as_ref()));
        match (extra, usage) {
            (Some(extra), _) => parts.push(extra.cost.words()),
            (None, Some(usage)) => {
                let tokens = [usage.input_tokens, usage.output_tokens];
                let tokens: i64 = tokens.iter().flatten().sum();
                let tokens = usize::try_from(tokens).ok().filter(|tokens| *tokens > 0);
                parts.extend(tokens.map(|tokens| words::count(tokens, "token", "tokens")));
            }
            (None, None) => {}
        }
        let is_worth_it = end != End::Done || !parts.is_empty();
        is_worth_it.then_some(Content::Footer(Footer { end, parts }))
    }
}

/// A row that belongs to no single part. If it says the same as an old one, so does its content.
fn other<'a>(key: Key, content: Content, mut old: impl Iterator<Item = &'a Row>) -> Row {
    let same = old.find(|row| row.key == key && *row.content == content);
    Row {
        key,
        gap: Gap::Medium,
        level: 0,
        frame: Frame::None,
        subject: None,
        is_wanted: false,
        content: same.map_or_else(|| Arc::new(content), |row| row.content.clone()),
    }
}

/// Puts rows below each other, and finds the right space between them.
#[derive(Default)]
struct Rows {
    /// So many are the same as the last time. This is the last one of them.
    kept: usize,
    before: Option<Row>,
    rows: Vec<Row>,
}

impl Rows {
    fn count(&self) -> usize {
        self.kept + self.rows.len()
    }

    fn last(&self) -> Option<&Row> {
        self.rows.last().or(self.before.as_ref())
    }

    /// Leaves out rows that are the same. Nothing may have been added before.
    fn keep(&mut self, count: usize, last: Option<&Row>) {
        debug_assert!(self.rows.is_empty());
        self.kept += count;
        self.before = last.or(self.before.as_ref()).cloned();
    }

    fn add(&mut self, rows: &[Row], level: u8) {
        for (index, row) in rows.iter().enumerate() {
            let mut row = row.clone();
            row.level += level;
            if index == 0
                && let Some(before) = self.last()
            {
                row.gap = gap(before, &row);
            }
            self.rows.push(row);
        }
    }

    /// Adds the rest of a part.
    fn go_on(&mut self, rows: &[Row]) {
        self.rows.extend_from_slice(rows);
    }
}

/// The space between two parts of a turn.
fn gap(before: &Row, row: &Row) -> Gap {
    match (&*before.content, &*row.content) {
        // What has come of all steps isn't one more of them.
        (Content::Line(_), Content::Line(line)) if row.level == 0 && line.is_outcome() => {
            Gap::Medium
        }
        (Content::Line(_), Content::Line(_)) => Gap::Tiny,
        // They're about the line above them.
        (Content::Line(_), Content::Images(_) | Content::Recordings { .. }) => Gap::Small,
        (Content::Images(_), Content::Recordings { .. }) => Gap::Small,
        (Content::Recordings { .. }, Content::Line(_)) => Gap::Small,
        (Content::Images(gallery), Content::Line(_)) if gallery.kind == gallery::Kind::Strip => {
            Gap::Small
        }
        (Content::Prompt(_), _) => Gap::Large,
        (_, Content::Block { .. }) if row.gap == Gap::Large => Gap::Large,
        _ => Gap::Medium,
    }
}

/// The line that stands for several steps, if there are enough of them.
fn group(items: &[Item], is_last: bool) -> Option<Line> {
    let visible = items.iter().filter(|item| !item.is_invisible());
    let calls = visible.clone().filter_map(|item| match &item.kind {
        Kind::Call(call) => Some(call),
        _ => None,
    });
    if visible.count() < LEAST_IN_GROUP || calls.clone().count() < 2 {
        return None;
    }
    let count = |tool| calls.clone().filter(|call| call.tool == tool).count();
    let kinds = [
        (count(Tool::Command), "command", "commands"),
        (count(Tool::Edit), "edit", "edits"),
        (count(Tool::Read), "read", "reads"),
        (count(Tool::Other), "other call", "other calls"),
    ];
    let kinds = kinds.iter().filter(|(count, ..)| *count > 0);
    let kinds = kinds.map(|(count, one, many)| words::count(*count, one, many));
    let title = kinds.collect::<Vec<_>>().join(", ");

    let states = [
        (Status::Failed, "failed"),
        (Status::Lost, "lost"),
        (Status::NeedsSignIn, "waiting for a sign-in"),
        (Status::NotRun, "not run"),
        (Status::Denied, "not allowed"),
        (Status::Cancelled, "cancelled"),
        (Status::Unfinished, "unfinished"),
    ];
    let notes = states.iter().filter_map(|(status, name)| {
        let count = calls.clone().filter(|call| call.status == *status).count();
        (count > 0).then(|| format!("{count} {name}"))
    });
    let saved = calls.clone().map(|call| call.thrown_away.saved).sum();
    let saved = (saved > 0).then(|| format!("{} saved", words::count(saved, "file", "files")));
    let mut all = calls.clone();
    let is_lost = all.any(|call| call.thrown_away.not_saved.is_some());
    let lost = is_lost.then(|| "not all files saved".to_owned());
    let note = notes
        .chain(saved)
        .chain(lost)
        .collect::<Vec<_>>()
        .join(", ");
    let is_over = calls.clone().all(|call| call.status.is_over());
    let thoughts = items.iter().filter_map(|item| match &item.kind {
        Kind::Thought(thought) => thought.took,
        _ => None,
    });
    let took: i64 = calls
        .clone()
        .filter_map(|call| call.took)
        .chain(thoughts)
        .sum();
    let is_live = is_last || !is_over;
    Some(Line {
        what: What::Group {
            is_live,
            has_problem: calls.clone().any(|call| call.status.is_problem()),
        },
        tool: Tool::Other,
        title: Rich::title(&title),
        code: None,
        keeps_end: false,
        note,
        keeps_words: false,
        time: (!is_live && took > 0).then_some(Time::Took(took)),
        is_open: Some(false),
    })
}

/// Which steps of a closed group are shown anyway.
fn outstanding(items: &[Item], turn: u32, context: &Context, is_last: bool) -> Vec<bool> {
    let mut problems = 0;
    let mut has_running = false;
    let mut visible = vec![false; items.len()];
    for (index, item) in items.iter().enumerate().rev() {
        // What the user is looking at doesn't disappear.
        let is_open = context.open.contains(&item.key(turn, Place::Line));
        visible[index] = is_open
            || match &item.kind {
                Kind::Call(call) if call.status.is_problem() => {
                    problems += 1;
                    problems <= MOST_PROBLEMS
                }
                Kind::Call(call) if matches!(call.status, Status::Running(_)) => {
                    has_running = true;
                    true
                }
                _ => false,
            };
    }
    // Between two calls, the last one stays. Otherwise, a line would come and go all the time.
    if is_last && !has_running {
        let last = items.iter().rposition(|item| !item.is_invisible());
        if let Some(last) = last {
            visible[last] = true;
        }
    }
    visible
}
