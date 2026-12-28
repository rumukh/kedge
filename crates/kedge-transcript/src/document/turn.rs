//! A turn as rows: what started it, what the agent did, and what it took.

use std::{ops::Range, slice, sync::Arc};

use ahp_types::state::{
    ActiveTurn, Message, MessageAttachment, MessageKind, ResponsePart, Turn as EndedTurn,
    TurnState, UsageInfo,
};
use jiff::Timestamp;
use kedge_link::extension::{self, MessageExtra, UsageExtra};

use super::{
    Around, Models, Sent, Wish,
    item::{self, About, Context, Item, Kind},
    row::{Content, End, Footer, Frame, Gap, Key, Line, Place, Prompt, Row, Time, What, Working},
};
use crate::{
    call::{Status, Tool},
    drawings::Subject,
    markdown::prompt,
    rich::Rich,
    safe, words,
};

/// From this many lines on, what the agent did becomes a group.
const LEAST_IN_GROUP: usize = 3;

/// How many failures of a closed group are shown. The others are only counted.
const MOST_PROBLEMS: usize = 3;

/// A prompt with more lines than this is folded, and then so many are left.
const LONG_PROMPT: usize = 24;
const START_OF_PROMPT: usize = 16;

/// How much is shown of the name of who has written a prompt, in characters. The prompt itself
/// needs the space.
const LONGEST_NAME: usize = 40;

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
    message: Message,
    since: Option<Timestamp>,
    usage: Option<UsageInfo>,
    /// The user wants to stop it.
    stop: Option<Sent>,
    failures: usize,
    pub items: Vec<Item>,
    next_part: u32,
    /// The parts before this one are at the same place as in the last layout.
    moved: usize,
    // What was made in the last layout.
    prompt: Vec<Row>,
    chunks: Vec<Chunk>,
    /// The footer, or what it does at the moment.
    end: Option<Row>,
}

/// Rows that were made together: those of one part, or of several steps in a row.
struct Chunk {
    items: Range<usize>,
    /// It's at the end of a turn that isn't over.
    is_last: bool,
    count: usize,
    last: Option<Row>,
    /// The line of a group.
    head: Option<Row>,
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
            message: view.message.clone(),
            since: view.started_at.and_then(|at| at.parse().ok()),
            usage: None,
            stop: None,
            failures: 0,
            items: Vec::new(),
            next_part: 0,
            moved: 0,
            prompt: Vec::new(),
            chunks: Vec::new(),
            end: None,
        }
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
                self.forget_failures();
            }
            return has_moved;
        }
        let is_live = view.end.is_none();
        let mut has_changed = has_moved || seen != self.seen;
        if has_changed {
            self.forget_failures();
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
        has_changed || items.has_changed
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

    /// How it can go on after a failure depends on the turn.
    fn forget_failures(&mut self) {
        let failures = self.items.iter_mut().filter(|item| item.is_failure());
        failures.for_each(Item::forget);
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
        self.find_newest(around.drawings.is_off);
        let id = self.id.clone();
        let context = &mut Context {
            turn: self.number,
            turn_id: &id,
            open: &around.open,
            closed: &around.closed,
            contents: &mut around.contents,
            drawings: &around.drawings,
            failure: self.failure().map(|item| item.part),
            device: around.device.as_deref(),
            is_view_only: around.is_view_only,
        };
        let moved = std::mem::replace(&mut self.moved, usize::MAX);
        let old = std::mem::take(&mut self.chunks);
        let mut rows = Rows::default();
        // Whether everything so far is the same as the last time.
        let mut is_same = !self.prompt.is_empty();
        if is_same {
            rows.keep(self.prompt.len(), self.prompt.last());
        } else {
            self.prompt = self.prompt_rows(context);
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
                    let old = old.iter().filter_map(|chunk| chunk.head.as_ref());
                    let is_open = context.open.contains(&key);
                    let line = Content::Line(Line {
                        is_open: Some(is_open),
                        ..line
                    });
                    other(key, line, old)
                });
                self.lay_out_steps(at..end, head.as_ref(), is_last, context, &mut rows);
            } else {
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

    /// The rows of several steps in a row. `head` is the line of their group, if they are one.
    fn lay_out_steps(
        &mut self,
        items: Range<usize>,
        head: Option<&Row>,
        is_last: bool,
        context: &mut Context,
        rows: &mut Rows,
    ) {
        rows.add(head.map_or(&[], slice::from_ref), 0);
        let is_open = head.is_none_or(|head| context.open.contains(&head.key));
        let level = head.is_some().into();
        let visible = match is_open {
            true => vec![true; items.len()],
            false => outstanding(&self.items[items.clone()], self.number, context, is_last),
        };
        for (item, is_visible) in self.items[items].iter_mut().zip(visible) {
            if is_visible && !item.is_invisible() {
                rows.add(item.rows(context).0, level);
            } else {
                item.hide();
            }
        }
    }

    fn prompt_rows(&self, context: &Context) -> Vec<Row> {
        let text = safe::text(self.message.text.trim_end());
        let count = text.split('\n').count();
        let key = |number| Key {
            turn: self.number,
            part: 0,
            place: Place::Prompt(number),
        };
        let is_long = count > LONG_PROMPT;
        let is_open = context.open.contains(&key(0));
        let mut shown = &*text;
        if is_long && !is_open {
            let mut ends = text.match_indices('\n').map(|(end, _)| end);
            shown = &text[..ends.nth(START_OF_PROMPT - 1).unwrap_or(text.len())];
        }
        let author = author(&self.message);
        let attachments = self.message.attachments.iter().flatten();
        let mut attachments: Vec<String> = attachments.map(label).collect();
        let pieces = prompt::pieces(shown);
        let last = pieces.len() - 1;
        let pieces = pieces.into_iter().enumerate().map(|(index, piece)| {
            let is_last = index == last;
            let prompt = Prompt {
                text: piece.text,
                author: author.clone(),
                at: self.since,
                is_first: index == 0,
                is_last,
                continues: piece.continues,
                code: piece.code,
                attachments: match is_last {
                    true => std::mem::take(&mut attachments),
                    false => Vec::new(),
                },
                fold: (is_last && is_long).then(|| match is_open {
                    true => "Show less".into(),
                    false => format!("Show all {}", words::count(count, "line", "lines")),
                }),
            };
            Row {
                key: key(index as u32),
                gap: if index == 0 { Gap::Turn } else { Gap::None },
                level: 0,
                frame: Frame::None,
                subject: None,
                is_wanted: false,
                content: Arc::new(Content::Prompt(prompt)),
            }
        });
        pieces.collect()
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
        let last_note = self.items.last().and_then(|item| match &item.kind {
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
            (Some(extra), _) => parts.push(words::cost(&extra.cost)),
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
        (Content::Line(_), Content::Line(_)) => Gap::Tiny,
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
    let note = notes.collect::<Vec<_>>().join(", ");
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
        note,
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

/// Who has written a prompt, if it wasn't the user.
fn author(message: &Message) -> Option<String> {
    let (who, extension) = match &message.origin.kind {
        MessageKind::User => return None,
        MessageKind::Agent => ("Another agent", None),
        MessageKind::Tool => ("A tool", Some("The extension")),
        MessageKind::Automation => ("An automation", None),
        MessageKind::SystemNotification => ("Kedge", None),
        MessageKind::Unknown(_) => ("Somebody else", None),
    };
    let extra: Option<MessageExtra> = extension::from_meta(message.meta.as_ref());
    let name = extra.map_or(String::new(), |extra| {
        safe::joined(&extra.sender, LONGEST_NAME)
    });
    Some(match extension {
        _ if name.is_empty() => who.to_owned(),
        Some(extension) => format!("{extension} {name}"),
        None => format!("{who}, “{name}”"),
    })
}

fn label(attachment: &MessageAttachment) -> String {
    let label = match attachment {
        MessageAttachment::Simple(it) => &it.label,
        MessageAttachment::EmbeddedResource(it) => &it.label,
        MessageAttachment::Resource(it) => &it.label,
        MessageAttachment::Annotations(it) => &it.label,
        MessageAttachment::Chat(it) => &it.label,
        MessageAttachment::Unknown(_) => "Something that this version of Kedge doesn't know",
    };
    safe::line(label)
}
